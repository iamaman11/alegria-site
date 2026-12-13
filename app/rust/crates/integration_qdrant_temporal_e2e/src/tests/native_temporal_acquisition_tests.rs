// Exact-source physical proof for independently selectable Acquisition
// pure operations. This opt-in CI-only suite uses a disposable native Temporal
// server, the real generic V2 parent, root-installed V3 structural catalog,
// independent Acquisition ValidateOnly and owner Child workflows, and SDK
// replay of captured server History. No crawler/SQL/provider effects.

#[cfg(feature = "e2e")]
fn acquisition_native_v2_case(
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
        tenant_id: "ci-native-acquisition-owner".to_owned(),
        run_id: Uuid::new_v4().to_string(),
    };
    assert_eq!(contract.inputs.len(), 1);
    assert_eq!(contract.outputs.len(), 1);
    let (input_port, input_schema) = contract.inputs.iter().next().unwrap();
    let input_port = input_port.clone();
    let input_schema = input_schema.clone();
    let output_port = contract.outputs.keys().next().unwrap().clone();
    let mut contracts = ContractCatalog::default();
    contracts.register_contract(contract.clone()).unwrap();
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope: scope.clone(),
        allowed_effects: BTreeSet::new(),
        external_artifacts: BTreeMap::from([(
            "source".into(),
            ExternalArtifact {
                schema: input_schema.clone(),
                scope: scope.clone(),
                provenance: "ci-unattested-external-source".into(),
            },
        )]),
        pinned_contracts: Vec::new(),
        nodes: vec![OperationNode {
            instance: "one_step".into(),
            operation: contract.reference.clone(),
            inputs: BTreeMap::from([(
                input_port,
                ArtifactBinding::External {
                    artifact: "source".into(),
                },
            )]),
            outputs: BTreeMap::from([(output_port, "result".into())]),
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
                task_queue: "alegria-acquisition-pure-owner-v1".into(),
                build_id: build_id.into(),
            },
        )
        .unwrap();
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        admitted: BTreeMap::from([(
            "source".into(),
            AdmittedArtifactV1 {
                schema: input_schema,
                scope,
                provenance: "ci-unattested-external-source".into(),
                payload,
            },
        )]),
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
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../acquisition/tests/fixtures/source_comparison_sample.rs"
));

#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn acquisition_native_v2_both_independent_one_step_operations_and_replay() {
    use acquisition::operation_owner_schema_json::acquisition_owner_schemas;
    use acquisition::operations::{
        ClassifySourcePage, ClassifySourcePageInput, DomBlockRelevanceInput, EvaluateDomBlocks,
        DocumentSectionsV1, HtmlSnapshotV1, ParsePdf, PrepareEntitySpanInput, SectionHtml, SectionText, StrictDomBlockInput, TextSnapshotV1,
    };
    use acquisition::source_relevance::{
        BlockRole, DomBlockRelevanceOutput, PageUtilityClassifierOutput,
    };
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, Operation, OperationDagReceiptV1,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    };

    let build_id = env::var("GITHUB_SHA").expect("real worker binary must pin exact CI SHA");
    assert_eq!(build_id.len(), 40);
    let schemas = acquisition_owner_schemas().unwrap();
    assert!(schemas.contains_key(&PrepareEntitySpanInput::contract().reference));
    use acquisition::source_version_comparison::{
        CompareSourceVersions, DeclaredDigestComparisonV1, SourceVersionComparisonResultV1,
    };
    let cases = [
        acquisition_native_v2_case(
            ClassifySourcePage::contract(),
            serde_json::to_vec(&ClassifySourcePageInput {
                url: "https://example.test/directory".into(),
                title: "Public directory".into(),
                raw_text: "All countries".into(),
            })
            .unwrap(),
            &build_id,
        ),
        acquisition_native_v2_case(
            EvaluateDomBlocks::contract(),
            serde_json::to_vec(&DomBlockRelevanceInput {
                blocks: vec![StrictDomBlockInput {
                    dom_block_id: "main".into(),
                    block_role: BlockRole::ContentMain,
                    text: "Fee requirements, documents and appointments".into(),
                }],
            })
            .unwrap(),
            &build_id,
        ),
        acquisition_native_v2_case(
            SectionHtml::contract(),
            serde_json::to_vec(&HtmlSnapshotV1 {
                url: "https://example.test/fees".into(),
                html: "<h1>Fees</h1><p>EUR 25</p>".into(),
            }).unwrap(),
            &build_id,
        ),
        acquisition_native_v2_case(
            ParsePdf::contract(),
            serde_json::to_vec(&acquisition::pdf_parser::pdf_snapshot_v1(
                include_bytes!("../../../acquisition/tests/fixtures/two_text_pages.pdf").to_vec(),
            )).unwrap(),
            &build_id,
        ),
        acquisition_native_v2_case(
            CompareSourceVersions::contract(),
            serde_json::to_vec(&source_comparison_sample()).unwrap(),
            &build_id,
        ),
        acquisition_native_v2_case(
            SectionText::contract(),
            serde_json::to_vec(&TextSnapshotV1 {
                text: "  Customer question\r\nExact answer  ".into(),
            })
            .unwrap(),
            &build_id,
        ),
    ];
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
        .expect("real disposable Temporal server for Acquisition owner");
    let parent_bin = binary("INTEGRATION_EFFECT_DAG_WORKER_BIN");
    let acquisition_bin = binary("INTEGRATION_ACQUISITION_PURE_OWNER_BIN");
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
        Command::new(&acquisition_bin)
            .env("ALEGRIA_ENABLE_ACQUISITION_PURE_OWNER_V1", "true")
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("independent native Acquisition ValidateOnly/Child worker"),
    ));
    let client = connect_client(
        &temporal.temporal_url,
        format!("ci-acquisition-native-v2-{}", Uuid::new_v4()),
        &temporal.namespace,
    )
    .await
    .unwrap();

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
        .expect("Acquisition owner Child did not complete")
        .expect("Acquisition owner Child failed");
        let result: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(result.order, vec!["one_step".into()]);
        assert_eq!(result.owner_results.len(), 1);
        assert_eq!(result.artifacts[&"result".into()].scope, run.plan.scope);
        assert_eq!(result.produced_evidence.len(), 1);
        let payload = &result.artifacts[&"result".into()].payload;
        if index == 0 {
            let classification: PageUtilityClassifierOutput =
                serde_json::from_slice(payload).unwrap();
            assert!(!classification.allow_structural_extraction);
        } else if index == 1 {
            let blocks: DomBlockRelevanceOutput = serde_json::from_slice(payload).unwrap();
            assert_eq!(blocks.blocks.len(), 1);
            // Raw positive block scoring is not a page-level extraction grant.
            assert!(blocks.blocks[0].allow_extraction);
        } else if index == 4 {
            let report: SourceVersionComparisonResultV1 = serde_json::from_slice(payload).unwrap();
            assert!(matches!(report, SourceVersionComparisonResultV1::Compared {
                declared_digest:DeclaredDigestComparisonV1::Different,
                section_comparison_complete:true,differences,..
            } if differences.len()==1));
        } else if index == 5 {
            let sections: DocumentSectionsV1 = serde_json::from_slice(payload).unwrap();
            assert_eq!(sections.sections.len(), 1);
            assert_eq!(sections.sections[0].content_md, "  Customer question\r\nExact answer  ");
        } else {
            let sections: DocumentSectionsV1 = serde_json::from_slice(payload).unwrap();
            if index == 2 {
                assert_eq!(sections.sections.len(), 1);
            } else {
                assert_eq!(sections.sections.len(), 2);
                assert!(sections.sections[1].content_md.contains("15 days"));
            }
            assert!(sections.sections[0].content_md.contains("EUR 25"));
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
        let owner_result = &result.owner_results[&"one_step".into()];
        let output_port = run.plan.nodes[0].outputs.keys().next().unwrap();
        let proof = &result.produced_evidence[&"result".into()];
        assert_eq!(result.plan_hash, run.plan.hash);
        assert_eq!(owner_result.outputs[output_port], result.artifacts[&"result".into()]);
        assert_eq!(proof.child_workflow_id, operations[0].1);
        assert_eq!(proof.result_hash, operation_protocol::canonical_owner_result_hash(owner_result).unwrap());
        assert_eq!(proof.receipt_hash, operation_protocol::owner_content_hash(&owner_result.receipt_bytes));
        assert_eq!(proof.payload_hash, operation_protocol::owner_content_hash(payload));
        for (_, child_id) in [validations[0], operations[0]] {
            let child = client.get_workflow_handle::<UntypedWorkflow>(child_id.to_owned());
            let server_history = child
                .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .to_json()
                .await
                .expect("server-issued Acquisition Child History for native SDK replay");
            assert!(server_history.len() > 100);
            let replay_file = secret("acquisition-owner-server-history", "{}");
            fs::write(&replay_file, server_history).unwrap();
            let replay = Command::new(&acquisition_bin)
                .arg("--replay-history")
                .arg(&replay_file)
                .env("WORKER_BUILD_ID", &build_id)
                .env_remove("DATABASE_URL")
                .output()
                .expect("run exact owner binary SDK History replay");
            fs::remove_file(&replay_file).unwrap();
            assert!(replay.status.success(), "{}", String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout)
                .contains("CI_TEMPORAL_ACQUISITION_PURE_OWNER_REPLAY=PASS"));
        }
        gate_a_pure_child_readback(
            &client, &run.plan.nodes[0].operation, operations[0].1, owner_result,
        ).await;
    }

    eprintln!("CI_TEMPORAL_ACQUISITION_PDF_PARSE_AND_REPLAY=PASS");

    // Negative owner proof: an unknown top-level DTO field is rejected by
    // the real ValidateOnly Child before the first executable owner Child.
    for (contract, payload) in [
        (ClassifySourcePage::contract(), br#"{"url":"https://example.test","title":"Content","raw_text":"ok","owner_override":true}"#.as_slice()),
        (EvaluateDomBlocks::contract(), br#"{"blocks":true}"#.as_slice()),
        (SectionHtml::contract(), br#"{"url":"https://example.test/fees","html":true}"#.as_slice()),
        (ParsePdf::contract(), b"null".as_slice()),
        (CompareSourceVersions::contract(), br#"{"previous":{},"previous":{}}"#.as_slice()),
        (SectionText::contract(), br#"{"text":"x","text":"y"}"#.as_slice()),
    ] {
        let (invalid, _) = acquisition_native_v2_case(contract, payload.to_vec(), &build_id);
        let invalid_id = operation_dag_parent_workflow_id_v2(&invalid.plan.scope.run_id);
        let denied = client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&invalid, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, invalid_id).build(),
        ).await.expect("start invalid native Acquisition DTO on disposable Temporal");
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

/// An operator-only Start needs TWO authorities absent from the direct
/// Temporal Worker E2E above: the already existing independently issued
/// business root and a separately persisted source-issuer record. Neither
/// the private intent nor a user-authored provenance string can mint one.
///
/// The independently credentialed native source issuer loads a real,
/// tenant-attributed `raw.pages` HTML snapshot, derives exact strict ACQ-01
/// bytes, and inserts the attestation. This does not claim a deployed user
/// session, published siteArchitect Start API, or acceptance of all 52 steps.
#[cfg(feature = "e2e")]
#[tokio::test]
#[serial]
async fn acquisition_native_v2_operator_refuses_unattested_and_starts_with_source_issuer() {
    use acquisition::operation_owner_schema_json::acquisition_owner_schemas;
    use acquisition::operations::{
        ClassifySourcePage, ClassifySourcePageInput, DomBlockRelevanceInput, EvaluateDomBlocks,
        DocumentSectionsV1, HtmlSnapshotV1, SectionHtml,
    };
    use acquisition::source_relevance::{DomBlockRelevanceOutput, PageUtilityClassifierOutput};
    use acquisition::trusted_source_transform_v1::{
        classify_source_page_payload_from_pinned_html_v1,
        dom_block_relevance_payload_from_pinned_html_v1,
        html_section_payload_from_pinned_html_v1, CapturedHtmlPageV1,
    };
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, owner_content_hash, Operation,
        OperationDagReceiptV1, PlanHash, SiteArchitectExpectedStartV1,
        SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
        OPERATION_DAG_PARENT_QUEUE_V2,
    };

    #[derive(serde::Serialize)]
    struct ExactSourceStartIntent<'a> {
        schema_revision: u16,
        run: &'a operation_protocol::OperationDagRunV6,
        context_key: &'a str,
        expected: &'a SiteArchitectExpectedStartV1,
        expires_at_unix_seconds: u64,
    }
    #[derive(serde::Serialize)]
    struct ExactSourceIssueRequest<'a> {
        schema_revision: u16,
        run: &'a operation_protocol::OperationDagRunV6,
        context_key: &'a str,
        source_page_id: i64,
        expires_at_unix_seconds: i64,
    }
    fn expected_for(run: &operation_protocol::OperationDagRunV6) -> SiteArchitectExpectedStartV1 {
        SiteArchitectExpectedStartV1 {
            schema_revision: SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
            plan_hash: run.plan.hash.clone(),
            command_hashes: run
                .owner_commands
                .iter()
                .map(|(id, wire)| (id.clone(), owner_content_hash(&wire.command_bytes)))
                .collect(),
            source_payload_hashes: run
                .admitted
                .iter()
                .map(|(id, source)| (id.clone(), owner_content_hash(&source.payload)))
                .collect(),
        }
    }

    let build_id = env::var("GITHUB_SHA").expect("exact binary SHA for native source Start");
    assert_eq!(build_id.len(), 40);
    let tenant = "ci-native-acquisition-owner";
    let context = format!("acq-{}", Uuid::new_v4().simple());
    let record_id = Uuid::new_v4();
    let provenance = format!("source-record-v1:{record_id}");

    // A genuine raw.pages snapshot is the only source for the typed input.
    // A caller-supplied JSON payload cannot assert HTML fidelity by itself.
    let pg = PostgresHarness::start()
        .await
        .expect("disposable PostgreSQL source and business issuers");
    mixed_v2_install_native_admissions(&pg.pool).await;
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql"
    ))
    .execute(&pg.pool)
    .await
    .expect("install independent source attestation migration on disposable PG");

    let source_url = "https://ci-native-source.example.test/directory";
    let raw_html = "<html><head><title>Captured directory page</title></head><body><main><p>All countries</p></main></body></html>";
    let raw_hash = owner_content_hash(raw_html.as_bytes());
    sqlx::query(
        "INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
         VALUES ($1,'ES','tourist','BY')",
    )
    .bind(&context)
    .execute(&pg.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)",
    )
    .bind(&context)
    .bind(tenant)
    .execute(&pg.pool)
    .await
    .unwrap();
    let source_page_id: i64 = sqlx::query_scalar(
        "INSERT INTO raw.pages
            (url,final_url,domain,dtype,tenant_id,status_code,content_type,
             raw_html,raw_html_bytes,content_hash)
         VALUES ($1,$1,'ci-native-source.example.test','government',$2,200,'text/html',
                 $3,$4,$5)
         RETURNING id",
    )
    .bind(source_url)
    .bind(tenant)
    .bind(raw_html)
    .bind(i32::try_from(raw_html.len()).unwrap())
    .bind(&raw_hash)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    let snapshot = CapturedHtmlPageV1 {
        page_id: source_page_id,
        url: source_url.into(),
        final_url: Some(source_url.into()),
        content_type: Some("text/html".into()),
        status_code: Some(200),
        raw_html: Some(raw_html.into()),
        raw_html_bytes: Some(i32::try_from(raw_html.len()).unwrap()),
        content_hash: Some(raw_hash.clone()),
    };
    let transformed = classify_source_page_payload_from_pinned_html_v1(&snapshot)
    .expect("derive strict typed Acquisition payload from captured HTML bytes");
    assert_eq!(transformed.raw_content_hash, raw_hash);
    assert_eq!(transformed.payload_hash, owner_content_hash(&transformed.payload));
    let payload = transformed.payload;
    let strict_payload: ClassifySourcePageInput = serde_json::from_slice(&payload).unwrap();
    assert_eq!(strict_payload.url, source_url);
    assert_eq!(strict_payload.title, "Captured directory page");
    assert_eq!(strict_payload.raw_text, "All countries");
    // Two independent digests: immutable captured HTML and strict JSON DTO.
    assert_ne!(owner_content_hash(&payload), raw_hash);
    let (mut run, routes) =
        acquisition_native_v2_case(ClassifySourcePage::contract(), payload.clone(), &build_id);
    run.plan
        .external_artifacts
        .get_mut(&"source".into())
        .unwrap()
        .provenance = provenance.clone();
    run.admitted.get_mut(&"source".into()).unwrap().provenance = provenance;
    run.plan.hash = PlanHash(String::new());
    run.plan = run.plan.clone().seal(routes.catalog()).unwrap();
    routes.validate_run_routes(&run).unwrap();
    assert_eq!(run.plan.scope.tenant_id, tenant);

    // ACQ-02 now has the same independent raw-HTML source proof as ACQ-01.
    // It is still a separate one-node run and cannot override the ACQ-01
    // page-level extraction gate merely by scoring a content block highly.
    let dom_derived = dom_block_relevance_payload_from_pinned_html_v1(&snapshot).unwrap();
    let dom_input: DomBlockRelevanceInput =
        serde_json::from_slice(&dom_derived.payload).unwrap();
    assert_eq!(dom_input.blocks.len(), 1);
    assert_eq!(dom_derived.raw_content_hash, raw_hash);
    let dom_payload = dom_derived.payload;
    let dom_record_id = Uuid::new_v4();
    let dom_provenance = format!("source-record-v1:{dom_record_id}");
    let (mut dom_run, dom_routes) =
        acquisition_native_v2_case(EvaluateDomBlocks::contract(), dom_payload.clone(), &build_id);
    dom_run
        .plan
        .external_artifacts
        .get_mut(&"source".into())
        .unwrap()
        .provenance = dom_provenance.clone();
    dom_run.admitted.get_mut(&"source".into()).unwrap().provenance = dom_provenance;
    dom_run.plan.hash = PlanHash(String::new());
    dom_run.plan = dom_run.plan.clone().seal(dom_routes.catalog()).unwrap();
    dom_routes.validate_run_routes(&dom_run).unwrap();

    // ACQ-04b uses the owner's *named* `source` input port and the full
    // immutable captured HTML, unlike the classifier's derived visible text.
    let section_derived = html_section_payload_from_pinned_html_v1(&snapshot).unwrap();
    assert_eq!(section_derived.raw_content_hash, raw_hash);
    let section_input: HtmlSnapshotV1 =
        serde_json::from_slice(&section_derived.payload).unwrap();
    assert_eq!(section_input.html, raw_html);
    let section_payload = section_derived.payload;
    let section_record_id = Uuid::new_v4();
    let section_provenance = format!("source-record-v1:{section_record_id}");
    let (mut section_run, section_routes) =
        acquisition_native_v2_case(SectionHtml::contract(), section_payload.clone(), &build_id);
    section_run
        .plan.external_artifacts.get_mut(&"source".into()).unwrap()
        .provenance = section_provenance.clone();
    section_run.admitted.get_mut(&"source".into()).unwrap().provenance = section_provenance;
    section_run.plan.hash = PlanHash(String::new());
    section_run.plan = section_run.plan.clone().seal(section_routes.catalog()).unwrap();
    section_routes.validate_run_routes(&section_run).unwrap();

    // Exact root-owned structural catalog: no user-supplied schema or Task
    // Queue may acquire source-issuer/owner authority.
    let contract = routes
        .catalog()
        .contract(&run.pinned_routes[0].operation)
        .unwrap();
    let schemas = acquisition_owner_schemas().unwrap();
    let owner_pin = &schemas[&contract.reference];
    owner_pin.validate(contract).unwrap();
    let dom_contract = dom_routes
        .catalog()
        .contract(&dom_run.pinned_routes[0].operation)
        .unwrap();
    let dom_owner_pin = &schemas[&dom_contract.reference];
    dom_owner_pin.validate(dom_contract).unwrap();
    let section_contract = section_routes
        .catalog().contract(&section_run.pinned_routes[0].operation).unwrap();
    let section_owner_pin = &schemas[&section_contract.reference];
    section_owner_pin.validate(section_contract).unwrap();
    let catalog = SiteArchitectV2CiRootCatalog::new();
    catalog.install(&serde_json::json!({
        "schema_revision":3,
        "entries":[{
            "contract":contract,
            "route":run.pinned_routes[0],
            "parameter_schema":{"type":"object","additionalProperties":false},
            "owner_schema":owner_pin
        },{
            "contract":dom_contract,
            "route":dom_run.pinned_routes[0],
            "parameter_schema":{"type":"object","additionalProperties":false},
            "owner_schema":dom_owner_pin
        },{
            "contract":section_contract,
            "route":section_run.pinned_routes[0],
            "parameter_schema":{"type":"object","additionalProperties":false},
            "owner_schema":section_owner_pin
        }]
    }));
    let installed = trusted_owner_catalog::load_trusted_owner_bundle(&catalog.0).unwrap();
    installed
        .verify_caller_schema(&contract.reference, owner_pin)
        .unwrap();
    // The generic Temporal parent uses the root-owned V3 structural bundle.
    // The separately privileged Start operator intentionally has a different,
    // canonical private catalog wire shape: {contracts, routes}.
    let operator_catalog = mixed_v6_governance_issuer_catalog(&run, &routes);
    operation_protocol::preflight_unadmitted_single_operation_v2_start(
        &run,
        &installed.routes,
        &expected_for(&run),
    )
    .expect("full typed Acquisition preflight before native operator Start");

    let nonce = Uuid::new_v4().simple().to_string();
    let business_role = format!("acq_business_{nonce}");
    let source_role = format!("acq_source_{nonce}");
    let reader_role = format!("acq_start_reader_{nonce}");
    const PASSWORD: &str = "disposable_acquisition_source_only";
    // These identifiers are exact ASCII prefixes + generated hex and only
    // reach the container owned by this CI test. Role powers are disjoint.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {business_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {source_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         CREATE ROLE {reader_role} LOGIN NOINHERIT PASSWORD '{PASSWORD}';
         GRANT CONNECT ON DATABASE alegria TO {business_role},{source_role},{reader_role};
         GRANT USAGE ON SCHEMA pipeline TO {business_role},{source_role},{reader_role};
         GRANT USAGE ON SCHEMA raw TO {source_role};
         GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO {business_role};
         GRANT INSERT,UPDATE(revoked_at)
             ON pipeline.operation_dag_external_source_attestations_v1 TO {source_role};
         GRANT SELECT ON raw.pages TO {source_role};
         GRANT SELECT ON pipeline.operation_dag_business_runs_v1,
             pipeline.operation_dag_external_source_attestations_v1 TO {reader_role};"
    )))
    .execute(&pg.pool)
    .await
    .expect("provision independently credentialed business/source/reader roles");
    for role in [&business_role, &source_role, &reader_role] {
        sqlx::query(
            "INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)",
        )
        .bind(role)
        .bind(tenant)
        .execute(&pg.pool)
        .await
        .unwrap();
    }
    let restricted_url = |role: &str| {
        let prefix = "postgres://postgres:postgres_password@";
        assert!(pg.database_url.starts_with(prefix));
        pg.database_url
            .replacen(prefix, &format!("postgres://{role}:{PASSWORD}@"), 1)
    };
    let business_pool = sqlx::PgPool::connect(&restricted_url(&business_role))
        .await
        .unwrap();
    let source_pool = sqlx::PgPool::connect(&restricted_url(&source_role))
        .await
        .unwrap();
    let reader_pool = sqlx::PgPool::connect(&restricted_url(&reader_role))
        .await
        .unwrap();

    let temporal = TemporalHarness::start()
        .await
        .expect("disposable native Temporal for authorized Acquisition Start");
    let parent_bin = binary("INTEGRATION_EFFECT_DAG_WORKER_BIN");
    let acquisition_bin = binary("INTEGRATION_ACQUISITION_PURE_OWNER_BIN");
    let source_issuer_bin = binary("INTEGRATION_ACQUISITION_SOURCE_ISSUER_BIN");
    let pg_operator_bin = binary("INTEGRATION_PG_EFFECT_WORKER_BIN");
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
            .expect("native V2 generic parent"),
    ));
    let _owner = ChildGuard(Some(
        Command::new(&acquisition_bin)
            .env("ALEGRIA_ENABLE_ACQUISITION_PURE_OWNER_V1", "true")
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("native pure Acquisition owner"),
    ));
    let client = connect_client(
        &temporal.temporal_url,
        format!("ci-acquisition-trusted-source-{}", Uuid::new_v4()),
        &temporal.namespace,
    )
    .await
    .unwrap();

    let private = MixedV2PrivateLocatorFiles::new();
    let reader_dsn = private.request("acq-start-reader-dsn", &restricted_url(&reader_role));
    let source_issuer_dsn = private.request("acq-source-issuer-dsn", &restricted_url(&source_role));
    let deadline = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 300;
    let make_intent = |candidate: &operation_protocol::OperationDagRunV6, label: &str| {
        let expected = expected_for(candidate);
        private.request(
            label,
            &serde_json::to_string(&ExactSourceStartIntent {
                schema_revision: 1,
                run: candidate,
                context_key: &context,
                expected: &expected,
                expires_at_unix_seconds: deadline,
            })
            .unwrap(),
        )
    };
    let invoke = |request: &std::path::Path, installed_catalog: &std::path::Path| {
        Command::new(&pg_operator_bin)
            .arg("--operator-start-single-v2")
            .arg(request)
            .env("ALEGRIA_ENABLE_SITE_ARCHITECT_SINGLE_V2_START", "true")
            .env("SITE_ARCHITECT_SINGLE_V2_TENANT_ID", tenant)
            .env("SITE_ARCHITECT_SINGLE_V2_DATABASE_URL_FILE", &reader_dsn)
            .env("SITE_ARCHITECT_SINGLE_V2_TEMPORAL_URL", &temporal.temporal_url)
            .env("SITE_ARCHITECT_SINGLE_V2_TEMPORAL_NAMESPACE", &temporal.namespace)
            .env("SITE_ARCHITECT_SINGLE_V2_TRUSTED_CATALOG_FILE", installed_catalog)
            .env_remove("DATABASE_URL")
            .output()
            .expect("native exact-source single-step operator Start")
    };
    let issue_source = |candidate: &operation_protocol::OperationDagRunV6, label: &str| {
        let request = private.request(
            label,
            &serde_json::to_string(&ExactSourceIssueRequest {
                schema_revision: 1,
                run: candidate,
                context_key: &context,
                source_page_id,
                expires_at_unix_seconds: deadline as i64,
            })
            .unwrap(),
        );
        Command::new(&source_issuer_bin)
            .arg("--issue-source-v1")
            .arg(&request)
            .env("ALEGRIA_ENABLE_ACQUISITION_SOURCE_ISSUER_V1", "true")
            .env("ACQUISITION_SOURCE_ISSUER_DATABASE_URL_FILE", &source_issuer_dsn)
            .env_remove("DATABASE_URL")
            .output()
            .expect("independent raw HTML -> typed payload source issuer executable")
    };
    let parent_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
    let intent_file = make_intent(&run, "acquisition-source-authorized-intent");
    let without_business = invoke(&intent_file, &operator_catalog);
    assert!(!without_business.status.success());
    assert!(client
        .get_workflow_handle::<UntypedWorkflow>(parent_id.clone())
        .describe(WorkflowDescribeOptions::builder().build())
        .await
        .is_err());

    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
           (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '1 hour')",
    )
    .bind(Uuid::parse_str(&run.plan.scope.run_id).unwrap())
    .bind(tenant)
    .bind(&context)
    .bind(run.plan.hash.as_str())
    .bind(&parent_id)
    .execute(&business_pool)
    .await
    .expect("independent tenant business issuer");
    let without_source = invoke(&intent_file, &operator_catalog);
    assert!(!without_source.status.success());
    let without_source_json: serde_json::Value =
        serde_json::from_slice(&without_source.stdout).unwrap();
    assert_eq!(
        without_source_json["code"],
        "independent_external_source_attestation_unavailable"
    );
    assert!(client
        .get_workflow_handle::<UntypedWorkflow>(parent_id.clone())
        .describe(WorkflowDescribeOptions::builder().build())
        .await
        .is_err());

    // A matching UUID/hash in caller JSON is insufficient: the independent
    // issuer must re-read the immutable raw HTML and calculate the exact
    // typed DTO bytes itself before signing a source attestation.
    let mut issuer_forged = run.clone();
    issuer_forged
        .admitted
        .get_mut(&"source".into())
        .unwrap()
        .payload
        .push(b' ');
    let refused_issuer = issue_source(&issuer_forged, "acquisition-source-issuer-forged-dto");
    assert!(
        !refused_issuer.status.success(),
        "issuer must not attest caller-mutated JSON instead of raw HTML"
    );
    let refused_issuer_diagnostic: serde_json::Value =
        serde_json::from_slice(&refused_issuer.stdout).unwrap();
    assert_eq!(
        refused_issuer_diagnostic["status"],
        "refused_or_outcome_unknown"
    );
    assert_eq!(refused_issuer_diagnostic["execution"], "not_started");
    let unattested: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.operation_dag_external_source_attestations_v1
         WHERE run_id = $1",
    )
    .bind(Uuid::parse_str(&run.plan.scope.run_id).unwrap())
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(unattested, 0);
    let issued = issue_source(&run, "acquisition-source-issuer-authentic-html");
    assert!(
        issued.status.success(),
        "native raw HTML source issuer failed: stdout={} stderr={}",
        String::from_utf8_lossy(&issued.stdout),
        String::from_utf8_lossy(&issued.stderr),
    );
    let issuer_receipt: serde_json::Value = serde_json::from_slice(&issued.stdout).unwrap();
    assert_eq!(issuer_receipt["status"], "source_issued_from_pinned_raw_html");
    assert_eq!(issuer_receipt["execution"], "not_started");
    assert_eq!(issuer_receipt["record_id"], record_id.to_string());
    assert_eq!(issuer_receipt["payload_hash"], owner_content_hash(&payload));
    let attestations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.operation_dag_external_source_attestations_v1
         WHERE run_id = $1 AND source_page_id = $2",
    )
    .bind(Uuid::parse_str(&run.plan.scope.run_id).unwrap())
    .bind(source_page_id)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(attestations, 1);
    let cannot_mint_business: bool = sqlx::query_scalar(
        "SELECT has_table_privilege(current_user,
            'pipeline.operation_dag_business_runs_v1','INSERT')",
    )
    .fetch_one(&source_pool)
    .await
    .unwrap();
    assert!(!cannot_mint_business);
    let cannot_mint_source: bool = sqlx::query_scalar(
        "SELECT has_table_privilege(current_user,
            'pipeline.operation_dag_external_source_attestations_v1','INSERT')",
    )
    .fetch_one(&reader_pool)
    .await
    .unwrap();
    assert!(!cannot_mint_source);

    // An attacker may know the exact record UUID and create an internally
    // consistent *new expected hash*. The independently persisted source
    // digest must still reject the modified payload before Temporal Start.
    let mut forged = run.clone();
    forged
        .admitted
        .get_mut(&"source".into())
        .unwrap()
        .payload
        .push(b' ');
    let forged_response = invoke(
        &make_intent(&forged, "acquisition-source-forged-payload"),
        &operator_catalog,
    );
    assert!(!forged_response.status.success());
    let forged_json: serde_json::Value =
        serde_json::from_slice(&forged_response.stdout).unwrap();
    assert_eq!(
        forged_json["code"],
        "independent_external_source_attestation_unavailable"
    );
    assert!(client
        .get_workflow_handle::<UntypedWorkflow>(parent_id.clone())
        .describe(WorkflowDescribeOptions::builder().build())
        .await
        .is_err());

    let successful = invoke(&intent_file, &operator_catalog);
    assert!(
        successful.status.success(),
        "trusted source operator Start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&successful.stdout),
        String::from_utf8_lossy(&successful.stderr)
    );
    let started: serde_json::Value = serde_json::from_slice(&successful.stdout).unwrap();
    assert_eq!(started["status"], "started_business_root_verified_owner_unadmitted");
    assert_eq!(
        started["source_authentication"],
        "source_record_independently_issued_hash_verified_at_start"
    );
    assert_eq!(started["parent_workflow_id"], parent_id);
    assert_eq!(started["owner_admission"], "not_issued_by_start");
    assert!(
        !invoke(&intent_file, &operator_catalog).status.success(),
        "duplicate Start must fail"
    );

    let parent = client.get_workflow_handle::<UntypedWorkflow>(parent_id);
    let done = timeout(
        Duration::from_secs(90),
        parent.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .expect("native source-verified Acquisition result timed out")
    .expect("native source-verified Acquisition failed");
    let receipt: OperationDagReceiptV1 = done.to_value(&PayloadConverter::serde_json());
    assert_eq!(receipt.order, vec!["one_step".into()]);
    let classified: PageUtilityClassifierOutput =
        serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
    assert!(!classified.allow_structural_extraction);
    let history = parent
        .fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events()
        .await
        .unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|e| matches!(
                &e.attributes,
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                    if a.workflow_id.starts_with("alegria-owner-validate-v1-")
            ))
            .count(),
        1
    );
    assert_eq!(
        history
            .iter()
            .filter(|e| matches!(
                &e.attributes,
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                    if a.workflow_id.starts_with("alegria-owner-operation-v2-")
            ))
            .count(),
        1
    );

    // A second independent operation consumes a *different* typed DTO,
    // record UUID, business root and Temporal History. The same restricted
    // issuer proves its bytes come from the pinned raw HTML; ACQ-01's source
    // record must not authorize ACQ-02 or an unapproved tenant.
    let dom_operator_catalog = mixed_v6_governance_issuer_catalog(&dom_run, &dom_routes);
    let dom_parent_id = operation_dag_parent_workflow_id_v2(&dom_run.plan.scope.run_id);
    let dom_intent = make_intent(&dom_run, "acquisition-blocks-source-intent");
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
           (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '1 hour')",
    )
    .bind(Uuid::parse_str(&dom_run.plan.scope.run_id).unwrap())
    .bind(tenant)
    .bind(&context)
    .bind(dom_run.plan.hash.as_str())
    .bind(&dom_parent_id)
    .execute(&business_pool)
    .await
    .unwrap();
    let missing_dom_source = invoke(&dom_intent, &dom_operator_catalog);
    assert!(!missing_dom_source.status.success());
    let missing_dom_json: serde_json::Value =
        serde_json::from_slice(&missing_dom_source.stdout).unwrap();
    assert_eq!(
        missing_dom_json["code"],
        "independent_external_source_attestation_unavailable"
    );

    let mut foreign_tenant = dom_run.clone();
    foreign_tenant.plan.scope.tenant_id = "foreign-tenant".into();
    foreign_tenant
        .plan
        .external_artifacts
        .get_mut(&"source".into())
        .unwrap()
        .scope.tenant_id = "foreign-tenant".into();
    foreign_tenant
        .admitted
        .get_mut(&"source".into())
        .unwrap()
        .scope.tenant_id = "foreign-tenant".into();
    foreign_tenant.plan.hash = PlanHash(String::new());
    foreign_tenant.plan = foreign_tenant.plan.clone().seal(dom_routes.catalog()).unwrap();
    assert!(dom_routes.validate_run_routes(&foreign_tenant).is_ok());
    assert!(
        !issue_source(&foreign_tenant, "acquisition-blocks-foreign-tenant")
            .status
            .success()
    );

    let mut forged_dom = dom_run.clone();
    forged_dom
        .admitted
        .get_mut(&"source".into())
        .unwrap()
        .payload
        .push(b' ');
    assert!(
        !issue_source(&forged_dom, "acquisition-blocks-forged-dto")
            .status
            .success()
    );
    let no_dom_record: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline.operation_dag_external_source_attestations_v1
         WHERE run_id=$1",
    )
    .bind(Uuid::parse_str(&dom_run.plan.scope.run_id).unwrap())
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(no_dom_record, 0);

    let issued_dom = issue_source(&dom_run, "acquisition-blocks-authentic-html");
    assert!(
        issued_dom.status.success(),
        "independent ACQ-02 source issuance failed: stdout={} stderr={}",
        String::from_utf8_lossy(&issued_dom.stdout),
        String::from_utf8_lossy(&issued_dom.stderr),
    );
    let dom_source_receipt: serde_json::Value =
        serde_json::from_slice(&issued_dom.stdout).unwrap();
    assert_eq!(dom_source_receipt["record_id"], dom_record_id.to_string());
    assert_eq!(
        dom_source_receipt["payload_hash"],
        owner_content_hash(&dom_payload)
    );
    let started_dom = invoke(&dom_intent, &dom_operator_catalog);
    assert!(
        started_dom.status.success(),
        "independent ACQ-02 Start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&started_dom.stdout),
        String::from_utf8_lossy(&started_dom.stderr),
    );
    let dom_parent = client.get_workflow_handle::<UntypedWorkflow>(dom_parent_id);
    let dom_done = timeout(
        Duration::from_secs(90),
        dom_parent.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .expect("native source-verified ACQ-02 timed out")
    .expect("native source-verified ACQ-02 failed");
    let dom_receipt: OperationDagReceiptV1 = dom_done.to_value(&PayloadConverter::serde_json());
    assert_eq!(dom_receipt.order, vec!["one_step".into()]);
    let dom_decisions: DomBlockRelevanceOutput =
        serde_json::from_slice(&dom_receipt.artifacts[&"result".into()].payload).unwrap();
    assert_eq!(dom_decisions.blocks.len(), 1);
    assert!(dom_decisions.blocks[0].allow_extraction);
    assert!(!classified.allow_structural_extraction);
    let dom_history = dom_parent
        .fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events()
        .await
        .unwrap();
    for child_prefix in ["alegria-owner-validate-v1-", "alegria-owner-operation-v2-"] {
        assert_eq!(
            dom_history
                .iter()
                .filter(|event| matches!(
                    &event.attributes,
                    Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(child))
                        if child.workflow_id.starts_with(child_prefix)
                ))
                .count(),
            1,
            "ACQ-02 must have one real server History for each owner Child"
        );
    }
    assert!(
        !invoke(&dom_intent, &dom_operator_catalog).status.success(),
        "independent ACQ-02 duplicate Start must fail"
    );

    // Third independent authorized start: ACQ-04b accepts a named `source`
    // port and only bytes certified against the stored raw HTML. This is not
    // an unverified author-created HTML snapshot or a hidden fetch operation.
    let section_catalog = mixed_v6_governance_issuer_catalog(&section_run, &section_routes);
    let section_parent_id = operation_dag_parent_workflow_id_v2(&section_run.plan.scope.run_id);
    let section_intent = make_intent(&section_run, "acquisition-section-source-intent");
    sqlx::query(
        "INSERT INTO pipeline.operation_dag_business_runs_v1
           (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+interval '1 hour')",
    )
    .bind(Uuid::parse_str(&section_run.plan.scope.run_id).unwrap())
    .bind(tenant)
    .bind(&context)
    .bind(section_run.plan.hash.as_str())
    .bind(&section_parent_id)
    .execute(&business_pool)
    .await
    .unwrap();
    let denied_before_source = invoke(&section_intent, &section_catalog);
    assert!(!denied_before_source.status.success());
    let denied_json: serde_json::Value =
        serde_json::from_slice(&denied_before_source.stdout).unwrap();
    assert_eq!(denied_json["code"], "independent_external_source_attestation_unavailable");

    let mut forged_section = section_run.clone();
    forged_section
        .admitted.get_mut(&"source".into()).unwrap().payload.push(b' ');
    assert!(
        !issue_source(&forged_section, "acquisition-section-forged-html")
            .status.success(),
        "source issuer must compare the exact HTML-derived typed bytes"
    );
    let section_issued = issue_source(&section_run, "acquisition-section-authentic-html");
    assert!(
        section_issued.status.success(),
        "ACQ-04b source issuance failed: stdout={} stderr={}",
        String::from_utf8_lossy(&section_issued.stdout),
        String::from_utf8_lossy(&section_issued.stderr),
    );
    let section_issue_receipt: serde_json::Value =
        serde_json::from_slice(&section_issued.stdout).unwrap();
    assert_eq!(section_issue_receipt["record_id"], section_record_id.to_string());
    assert_eq!(section_issue_receipt["payload_hash"], owner_content_hash(&section_payload));

    let started_section = invoke(&section_intent, &section_catalog);
    assert!(
        started_section.status.success(),
        "authorized ACQ-04b Start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&started_section.stdout),
        String::from_utf8_lossy(&started_section.stderr),
    );
    assert!(
        !invoke(&section_intent, &section_catalog).status.success(),
        "ACQ-04b one-use grant must reject duplicate Start"
    );
    let section_parent = client.get_workflow_handle::<UntypedWorkflow>(section_parent_id);
    let section_done = timeout(
        Duration::from_secs(90),
        section_parent.get_result(WorkflowGetResultOptions::default()),
    )
    .await
    .expect("native source-verified ACQ-04b timed out")
    .expect("native source-verified ACQ-04b failed");
    let section_receipt: OperationDagReceiptV1 =
        section_done.to_value(&PayloadConverter::serde_json());
    assert_eq!(section_receipt.order, vec!["one_step".into()]);
    assert_eq!(section_receipt.owner_results.len(), 1);
    assert_eq!(section_receipt.produced_evidence.len(), 1);
    assert_eq!(section_receipt.artifacts[&"result".into()].scope, section_run.plan.scope);
    let sections: DocumentSectionsV1 =
        serde_json::from_slice(&section_receipt.artifacts[&"result".into()].payload).unwrap();
    assert_eq!(sections.sections.len(), 1);
    assert!(sections.sections[0].content_md.contains("All countries"));
    let section_history = section_parent
        .fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    for child_prefix in ["alegria-owner-validate-v1-", "alegria-owner-operation-v2-"] {
        assert_eq!(
            section_history.iter().filter(|event| matches!(
                &event.attributes,
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(child))
                    if child.workflow_id.starts_with(child_prefix)
            )).count(),
            1,
            "ACQ-04b must use separate ValidateOnly and owner Child History"
        );
    }
    let section_child_workflow_id = section_history.iter().find_map(|event| match &event.attributes {
        Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(child))
            if child.workflow_id.starts_with("alegria-owner-operation-v2-") =>
        {
            Some(child.workflow_id.clone())
        }
        _ => None,
    }).expect("ACQ-04b owner Child ID must appear in server Parent History");
    let section_owner_history = client
        .get_workflow_handle::<UntypedWorkflow>(section_child_workflow_id)
        .fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .to_json().await.expect("ACQ-04b immutable server owner History");
    let section_replay_file = secret("acquisition-section-source-history", "{}");
    fs::write(&section_replay_file, section_owner_history).unwrap();
    let section_replay = Command::new(&acquisition_bin)
        .arg("--replay-history")
        .arg(&section_replay_file)
        .env("WORKER_BUILD_ID", &build_id)
        .env_remove("DATABASE_URL")
        .output()
        .expect("replay exact ACQ-04b owner binary on server History");
    fs::remove_file(&section_replay_file).unwrap();
    assert!(
        section_replay.status.success(),
        "ACQ-04b replay failed: {}",
        String::from_utf8_lossy(&section_replay.stderr),
    );
    business_pool.close().await;
    source_pool.close().await;
    reader_pool.close().await;
}
