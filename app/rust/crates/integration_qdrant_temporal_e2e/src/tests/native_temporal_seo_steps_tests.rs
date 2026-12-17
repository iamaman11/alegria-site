// Exact-source, opt-in physical Temporal proof for independently
// selectable pure SEO actions: independent ValidateOnly, owner Child,
// immutable typed receipts, captured server History replay, and denial of a
// malformed input before the executable Child. No SQL, HTTP or provider IO.

#[cfg(feature = "e2e")]
fn seo_steps_native_v2_case(
    contract: operation_protocol::OperationContract,
    payload: Vec<u8>,
    build_id: &str,
) -> (
    operation_protocol::OperationDagRunV6,
    operation_protocol::TrustedRouteCatalog,
) {
    seo_steps_native_v2_ports_case(
        contract,
        std::collections::BTreeMap::from([("input".into(), payload)]),
        build_id,
    )
}

#[cfg(feature = "e2e")]
fn seo_steps_native_v2_ports_case(
    contract: operation_protocol::OperationContract,
    inputs: std::collections::BTreeMap<operation_protocol::PortId, Vec<u8>>,
    build_id: &str,
) -> (
    operation_protocol::OperationDagRunV6,
    operation_protocol::TrustedRouteCatalog,
) {
    use operation_protocol::{
        AdmittedArtifactV1, ArtifactBinding, ArtifactId, ContractCatalog, ExecutionPlan, ExternalArtifact,
        OperationDagRunV6, OperationNode, OwnerCommandWireV1, PinnedOwnerRouteV1, PlanHash,
        RunScope, TrustedRouteCatalog, OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        OWNER_OPERATION_CHILD_TYPE_V1, PLAN_SCHEMA_REVISION,
    };
    use std::collections::{BTreeMap, BTreeSet};

    let scope = RunScope {
        tenant_id: "ci-native-seo-steps-owner".to_owned(),
        run_id: Uuid::new_v4().to_string(),
    };
    let output_port = contract.outputs.keys().next().unwrap().clone();
    let mut contracts = ContractCatalog::default();
    contracts.register_contract(contract.clone()).unwrap();
    let plan = ExecutionPlan {
        schema_revision: PLAN_SCHEMA_REVISION,
        scope: scope.clone(),
        allowed_effects: BTreeSet::new(),
        external_artifacts: inputs.keys().map(|port| (
            ArtifactId::from(port.as_str()),
            ExternalArtifact {
                schema: contract.inputs[port].clone(),
                scope: scope.clone(),
                provenance: "ci-unattested-external-seo-source".into(),
            },
        )).collect(),
        pinned_contracts: Vec::new(),
        nodes: vec![OperationNode {
            instance: "one_step".into(),
            operation: contract.reference.clone(),
            inputs: inputs.keys().map(|port| (
                port.clone(),
                ArtifactBinding::External {
                    artifact: ArtifactId::from(port.as_str()),
                },
            )).collect(),
            outputs: BTreeMap::from([(output_port, "result".into())]),
            after: BTreeSet::new(),
            permitted_effects: BTreeSet::new(),
        }],
        hash: PlanHash(String::new()),
    }
    .seal(&contracts)
    .unwrap();
    let mut routes = TrustedRouteCatalog::default();
    routes.register(
        contract.clone(),
        PinnedOwnerRouteV1 {
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
            task_queue: "alegria-seo-steps-pure-owner-v1".into(),
            build_id: build_id.into(),
        },
    ).unwrap();
    let run = OperationDagRunV6 {
        schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
        admitted: inputs.into_iter().map(|(port, payload)| (
            ArtifactId::from(port.as_str()),
            AdmittedArtifactV1 {
                schema: contract.inputs[&port].clone(),
                scope: scope.clone(),
                provenance: "ci-unattested-external-seo-source".into(),
                payload,
            },
        )).collect(),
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
async fn seo_steps_native_v2_three_independent_one_step_operations_and_replay() {
    use operation_protocol::{
        canonical_owner_result_hash, compile_inline_pure_recipe, operation_dag_parent_workflow_id_v2,
        owner_content_hash, InlinePureRecipe, InlinePureRecipeStep, InlinePureSource, Operation,
        OperationDagReceiptV1,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    };
    use seo_steps::operation_owner_schema_json::seo_steps_owner_schemas;
    use seo_steps::owner_pure_operations::{
        BuildInformationArchitecture, BuildSeoOpportunities, ExtractProceduralRules, NormalizeSerpQueries,
        IaBuildInputV1, IaBuildOutputV1, LinkPlanInputV1, LinkPlanOutputV1,
        OwnerPureOperation, RecommendInternalLinks, RedactEditorialPii, EditorialPiiOutputV1,
        EditorialPiiCoverageV1, AssessEditorialContentContract, EditorialContractAssessmentV1,
        EditorialContractStatusV1, EditorialContractEvidenceV1, AssessEditorialDraftQuality,
        EditorialQualityAssessmentV1, EditorialQualityStatusV1, AssessEditorialPageAdmissibility,
        EditorialPageAdmissibilityOutputV1, EditorialPageAdmissibilityStatusV1,
        AssembleEditorialDraft, EditorialAssemblyOutputV1, EditorialAssemblyStatusV1,
        NormalizeEditorialDraft, EditorialNormalizedRevisionV1,
        OpportunityBuildInputV1, OpportunityBuildOutputV1, PrepareOpportunityInput,
        ProceduralRulesOutputV1, SerpQueryNormalizeOutputV1,
        CheckCmsReviewDecision, CmsCheckedDecisionV1,
    };

    let build_id = env::var("GITHUB_SHA").expect("real worker binary must pin exact CI SHA");
    assert_eq!(build_id.len(), 40);
    let schemas = seo_steps_owner_schemas().unwrap();
    use seo_steps::site_plan_author::{AuthorSitePlan,SitePlanEditsV1,PageEditV1,AuthoredPageKindV1,AuthoredIntentV1};
    assert_eq!(schemas.len(), 29);
    for contract in [
        seo_steps::graph_impact::DetectPublishingRebuildImpactV2::contract(),
        seo_steps::owner_pure_operations::graph_links::RecommendInternalLinksV2::contract(),
    ] {
        schemas[&contract.reference].validate(&contract).unwrap();
    }
    let ia_input = br#"{"scope":{"market":"alegria-site","locale":"ru-RU","country_code":"ES","visa_type":"tourist","applicant_profile":"standard"},"keyword_clusters":[]}"#;
    use seo_steps::site_reconcile_operation::{ReconcileSite, SiteChangesV1, SiteReconcileInputV1, SiteSnapshotV1};
    let ia_request: IaBuildInputV1 = serde_json::from_slice(ia_input).unwrap();
    let tree = BuildInformationArchitecture::evaluate(&ia_request).unwrap();
    let reconcile_input = SiteReconcileInputV1 {
        tree: tree.clone(),
        links: LinkPlanOutputV1 { links: Vec::new() },
        current: SiteSnapshotV1 {
            scope: ia_request.scope,
            tree: IaBuildOutputV1 {
                keyword_clusters: Vec::new(),
                page_nodes: Vec::new(), page_blueprints: Vec::new(), cannibalization_conflicts: Vec::new(),
            },
            links: LinkPlanOutputV1 { links: Vec::new() },
            published_page_keys: Default::default(),
        },
    };
    let reconcile_ports = |input: &SiteReconcileInputV1| std::collections::BTreeMap::from([
        ("tree".into(), serde_json::to_vec(&input.tree).unwrap()),
        ("links".into(), serde_json::to_vec(&input.links).unwrap()),
        ("current".into(), serde_json::to_vec(&input.current).unwrap()),
    ]);
    let link_input = serde_json::to_vec(&LinkPlanInputV1 {
        tree,
        max_optional_per_page: 2,
        topics_by_cluster: Default::default(),
    }).unwrap();
    let candidate = serde_json::json!({
        "page_node_key":"page", "revision_id":"revision-2",
        "draft_key":"draft-2", "revision_hash":"a".repeat(64)
    });
    let cms_request = serde_json::json!({"request_key":"request","candidate":candidate});
    let cms_decision = serde_json::json!({
        "request_key":"request","candidate":candidate,"actor_role":"editor",
        "decision":"approved","reason":"checked","source":"cms"
    });
    let cms_ports = |decision: &serde_json::Value| std::collections::BTreeMap::from([
        ("request".into(), serde_json::to_vec(&cms_request).unwrap()),
        ("decision".into(), serde_json::to_vec(decision).unwrap()),
    ]);
    use seo_steps::publishing_operations::{
        publishing_candidate_hash, CmsRevisionIdentityV1, DetectPublishingRebuildImpact,
        PreviewAssessmentV1, PreviewStatusV1, PublishedPageLineageV1, PublishingArtifactLineageV1,
        PublishingRebuildImpactV1, PublishingSourceChangeV1, ReleaseArtifactV1,
        ReleasePreviewPageV1, RenderedCandidateV1, RenderedReleaseFileV1,
        ValidatePublishingPreview,
    };
    let html = r#"<!doctype html><html lang="en"><head><title>Guide</title><meta name="description" content="Guide"><link rel="canonical" href="https://example.test/guide"><script type="application/ld+json">{}</script></head><body><nav class="breadcrumbs"></nav><h1>Guide</h1><a href="/target">Target</a></body></html>"#;
    let candidate = RenderedCandidateV1 {
        revision: CmsRevisionIdentityV1 {
            page_node_key: "page".into(), revision_id: "revision".into(),
            draft_key: "draft".into(), revision_hash: "a".repeat(64),
        },
        decision_key: "decision".into(), scope_signature: "scope".into(),
        builder_version: "alegria_static_site_builder@5".into(), base_url: "https://example.test".into(),
        files: vec![RenderedReleaseFileV1 {
            relative_path: "guide/index.html".into(), content: html.into(),
            content_hash: owner_content_hash(html.as_bytes()),
        }],
        pages: vec![ReleasePreviewPageV1 {
            page_node_key: "page".into(), revision_id: "revision".into(),
            canonical_url_path: "/guide".into(), relative_path: "guide/index.html".into(),
            required_link_paths: vec!["/target".into()],
        }],
    };
    let publication = ReleaseArtifactV1 {
        candidate_hash: publishing_candidate_hash(&candidate).unwrap(),
        materialization_key: "fixture-not-authority".into(),
        candidate,
    };
    let preview_ports = |artifact: &ReleaseArtifactV1| std::collections::BTreeMap::from([
        ("artifact".into(), serde_json::to_vec(artifact).unwrap()),
    ]);
    let change = PublishingSourceChangeV1 {
        changed_dependency_keys: vec!["template:timing".into()],
    };
    let lineage = PublishingArtifactLineageV1 {
        pages: vec![
            PublishedPageLineageV1 {page_node_key:"page".into(), revision_id:"revision".into(), dependency_keys:vec!["template:timing".into()]},
            PublishedPageLineageV1 {page_node_key:"other".into(), revision_id:"r2".into(), dependency_keys:vec!["truth:other".into()]},
        ],
    };
    let rebuild_ports = |lineage: &PublishingArtifactLineageV1| std::collections::BTreeMap::from([
        ("change".into(), serde_json::to_vec(&change).unwrap()),
        ("lineage".into(), serde_json::to_vec(lineage).unwrap()),
    ]);
    use seo_steps::design_spec::{DesignSpecAssessmentV2, ValidateDesignSiteSpec};
    let component=serde_json::json!({"typography":"body","padding":"space","gap":"space",
        "radius":"none","width":"full","alignment":"start"});
    let components=["heading","text","list","table","media","cards","faq","quote","chart","call_to_action"]
        .into_iter().map(|kind|(kind.to_string(),component.clone())).collect::<serde_json::Map<_,_>>();
    let design=serde_json::json!({
        "colors":{"ink":{"red":0,"green":0,"blue":0},"paper":{"red":255,"green":255,"blue":255}},
        "fonts":{"body":{"kind":"system","family":"sans_serif"}},
        "spacing_px":{"space":16},"radius_px":{"none":0},
        "typography":{"body":{"font":"body","size_px":16,"weight":400,"line_height_percent":150,
            "foreground":"ink","background":"paper"}},
        "grid":[{"key":"base","min_width_px":0,"columns":1,"max_content_width_px":720,"gutter":"space","gap":"space"}],
        "components":components,"templates":{"default":{"body_typography":"body","header":true,
            "navigation":true,"footer":true,"components":{}}},"default_template":"default"
    });
    use seo_steps::quality_audit::{AuditBrowserQuality, AuditTechnicalQuality, BrowserAssessmentV1, BrowserIssueV1, TechnicalAssessmentV2, TechnicalAuditInputV1, TechnicalIssueV1};
    let html = r#"<html lang="en"><head><title>Example</title><meta name="description" content="Guide"><link rel="canonical" href="/guide"><meta name="viewport" content="width=device-width"><link rel="alternate" hreflang="en" href="https://example.test/guide"><link rel="alternate" hreflang="pl" href="/pl/"></head><body><h1>Guide</h1><img src="logo.png"></body></html>"#;
    let technical = TechnicalAuditInputV1 { url: "https://example.test/guide".into(), html: html.into(), content_hash: owner_content_hash(html.as_bytes()), http_status: None, x_robots_tag: None };
    use seo_steps::monitoring_series::{CompareMonitoringPages, CompareMonitoringSeries, MonitoringPageAssessmentV1, MonitoringSeriesAssessmentV1};
    let monitoring_page=|start:i64,end:i64,time:i64,value:f64| serde_json::to_vec(&serde_json::json!({
        "request":{"scope":{"tenant_id":"ci-native-seo-steps-owner","context_key":"site"},
            "identity":{"subject":"https://example.test/","segment":"https_probe","metric":"http_probe_latency_ms"},
            "start_utc_seconds":start,"end_utc_seconds":end,"page":{"after_utc_seconds":null,"limit":10}},
        "observed_at_utc_seconds":400,"next_after_utc_seconds":null,
        "observations":[{"measurement":{"sample":{"observed_at_utc_seconds":time,"value":value},
            "declared_source_reference":null},"evidence_basis":"caller_supplied",
            "stored_at_utc_seconds":350,"first_dispatch_key":"a".repeat(64)}]
    })).unwrap();
    let monitoring_ports=std::collections::BTreeMap::from([
        ("baseline".into(),monitoring_page(100,200,110,100.0)),
        ("current".into(),monitoring_page(200,300,210,150.0)),
    ]);
    let authored_edits=SitePlanEditsV1 {
        pages:vec![PageEditV1::Create {key:"contact".into(),url_path:"/contact/".into(),
            parent:None,kind:AuthoredPageKindV1::Contact,intent:AuthoredIntentV1::Navigational,
            menu_group:"main".into()}],
        links:Vec::new(),
    };
    let author_ports=std::collections::BTreeMap::from([
        ("current".into(),serde_json::to_vec(&reconcile_input.current).unwrap()),
        ("edits".into(),serde_json::to_vec(&authored_edits).unwrap()),
    ]);
    let cases = [
        seo_steps_native_v2_case(
            ExtractProceduralRules::contract(),
            br#"{"section_id":"section-1","raw_text":"Mandatory visa fee is 80 EUR.","mentions":[{"raw_text":"80 EUR","entity_type":"fee","has_numeric":true,"is_central":true,"confidence":0.9}]}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            NormalizeSerpQueries::contract(),
            br#"{"run_id":"seo-run","queries":["spain visa fee"]}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            BuildSeoOpportunities::contract(),
            br#"{"serp_patterns":[{"serp_pattern_key":"p1","query_batch_key":"q1","scope_signature":"fixture","query":"spain visa fee","pattern_type":"query_intent","dominant_intent":"informational","reliability_score":0.75,"evidence_ref":"q1","status":"active"}]}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            PrepareOpportunityInput::contract(),
            br#"{"scope_signature":"fixture","normalized_query_count":0,"serp_patterns":[]}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(BuildInformationArchitecture::contract(), ia_input.to_vec(), &build_id),
        seo_steps_native_v2_case(RecommendInternalLinks::contract(), link_input, &build_id),
        seo_steps_native_v2_case(
            RedactEditorialPii::contract(),
            br#"{"text":"Kitchen warranty: 5 years. Email demo@example.test"}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            AssessEditorialContentContract::contract(),
            br#"{"required_roles":["warranty"],"content":{"blocks":[{"role":"warranty","block_type":"prose","heading":"Kitchen warranty","markdown":"Five years","required":false,"support_refs":[]}],"claims":[],"traceability":[],"links":[],"publish_links":null}}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            AssessEditorialDraftQuality::contract(),
            br#"{"policy":"existing_typed_editorial","draft":{"body_markdown":"","locale":"en","truth_snapshot_ref":"","schema_markup_json":"","sections":[],"expected_required_sections":["warranty"],"blocks":[],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            AssessEditorialPageAdmissibility::contract(),
            br#"{"page_node_key":"kitchen","revision_id":"revision-1","lifecycle":"planned","canonical_slug":"kitchen","canonical_url_path":"/kitchen/","required_roles":["overview"],"support":[],"gaps":[],"contract_assessment":{"status":"structurally_consistent","evidence_basis":"caller_supplied","missing_required_roles":[],"violations":[]},"quality_assessment":{"policy":"existing_typed_editorial","status":"conditionally_consistent","evidence_basis":"caller_supplied","supported_claims":1,"unsupported_claims":0,"diagnostics":[]}}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            AssembleEditorialDraft::contract(),
            br#"{"policy":"existing_typed_editorial","brief":{"page_node_key":"kitchen","title":"Kitchen warranty","locale":"en","target_audience":"Homeowners","expertise_goal":"Explain warranty coverage","sections":[{"role":"overview","heading":"Coverage","required":true}],"required_link_targets":[]},"support":[]}"#.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_case(
            NormalizeEditorialDraft::contract(),
            br###"{"page_node_key":"kitchen","draft_key":"draft-1","title":"Kitchen warranty","meta_description":"Warranty terms","draft":{"body_markdown":"# Kitchen warranty\r\n\r\n## Coverage\r\n\r\nFive years\r\n","locale":"en","truth_snapshot_ref":"snapshot-1","schema_markup_json":"","sections":[{"role":"overview","heading":"Coverage","body_markdown":"Five years","support_refs":["source-1"],"required":true}],"expected_required_sections":["overview"],"blocks":[{"role":"overview","block_type":"incorrect","heading":"Coverage","markdown":"Five years","support_refs":["source-1"],"required":true}],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"###.to_vec(),
            &build_id,
        ),
        seo_steps_native_v2_ports_case(
            ReconcileSite::contract(), reconcile_ports(&reconcile_input), &build_id,
        ),
        seo_steps_native_v2_ports_case(
            CheckCmsReviewDecision::contract(), cms_ports(&cms_decision), &build_id,
        ),
        seo_steps_native_v2_ports_case(
            ValidatePublishingPreview::contract(), preview_ports(&publication), &build_id,
        ),
        seo_steps_native_v2_ports_case(
            DetectPublishingRebuildImpact::contract(), rebuild_ports(&lineage), &build_id,
        ),
        seo_steps_native_v2_case(
            ValidateDesignSiteSpec::contract(),
            serde_json::to_vec(&design).unwrap(),
            &build_id,
        ),
        seo_steps_native_v2_case(AuditTechnicalQuality::contract(), serde_json::to_vec(&technical).unwrap(), &build_id),
        seo_steps_native_v2_case(AuditBrowserQuality::contract(), br#"{"observation":{"source":{"kind":"caller_supplied"},"url":"https://example.test/","viewport_width_css_px":360,"viewport_height_css_px":800,"document_scroll_width_css_px":400,"document_client_width_css_px":360,"http_status":200,"dom_content_loaded_ms":100,"load_event_ms":200,"largest_contentful_paint_ms":null,"cumulative_layout_shift_millionths":null,"console_error_count":0,"request_failure_count":2,"images_missing_alt":null}}"#.to_vec(), &build_id),
        seo_steps_native_v2_case(CompareMonitoringSeries::contract(), br#"{"baseline":{"identity":{"subject":"https://example.test/","segment":"all","metric":"http_probe_latency_ms"},"start_utc_seconds":100,"end_utc_seconds":200,"samples":[{"observed_at_utc_seconds":110,"value":100.0},{"observed_at_utc_seconds":120,"value":200.0}]},"current":{"identity":{"subject":"https://example.test/","segment":"all","metric":"http_probe_latency_ms"},"start_utc_seconds":200,"end_utc_seconds":300,"samples":[{"observed_at_utc_seconds":210,"value":300.0}]}}"#.to_vec(), &build_id),
        seo_steps_native_v2_ports_case(AuthorSitePlan::contract(), author_ports, &build_id),
        seo_steps_native_v2_ports_case(CompareMonitoringPages::contract(), monitoring_ports, &build_id),
    ];
    let mut entries = cases.iter()
        .flat_map(|(run, routes)| run.pinned_routes.iter().map(move |route| (route, routes)))
        .map(|(route, routes)| {
            let contract = routes.catalog().contract(&route.operation).unwrap();
            let pinned = &schemas[&route.operation];
            pinned.validate(contract).unwrap();
            serde_json::json!({
                "contract": contract,
                "route": route,
                "parameter_schema": {"type":"object","additionalProperties":false},
                "owner_schema": pinned,
            })
        }).collect::<Vec<_>>();
    // Produced-only projection is installed but cannot run as an external one-step case.
    for projection in [
        seo_steps::monitoring_projection::ProjectHttpProbe::contract(),
        seo_steps::monitoring_projection::ProjectPageSpeed::contract(),
        seo_steps::monitoring_projection::ProjectCrux::contract(),
        seo_steps::monitoring_projection::ProjectSearchConsole::contract(),
        seo_steps::monitoring_projection::ProjectAnalytics::contract(),
    ] {
    let route=operation_protocol::PinnedOwnerRouteV1 {
        operation:projection.reference.clone(),owner:projection.owner.clone(),
        contract_hash:projection.fingerprint().unwrap(),
        workflow_type:operation_protocol::OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue:"alegria-seo-steps-pure-owner-v1".into(),build_id:build_id.clone(),
    };
    entries.push(serde_json::json!({"contract":projection,"route":route,
        "parameter_schema":{"type":"object","additionalProperties":false},
        "owner_schema":schemas[&route.operation]}));
    }
    let catalog = SiteArchitectV2CiRootCatalog::new();
    catalog.install(&serde_json::json!({"schema_revision":3,"entries":entries}));
    let installed = trusted_owner_catalog::load_trusted_owner_bundle(&catalog.0).unwrap();
    assert_eq!(installed.routes.catalog().contracts().count(), cases.len()+5);

    let temporal = TemporalHarness::start().await.expect("disposable native Temporal server");
    let parent_bin = binary("INTEGRATION_EFFECT_DAG_WORKER_BIN");
    let seo_bin = binary("INTEGRATION_SEO_STEPS_PURE_OWNER_BIN");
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
            .expect("provider-free generic Temporal parent"),
    ));
    let _owner = ChildGuard(Some(
        Command::new(&seo_bin)
            .env("ALEGRIA_ENABLE_SEO_STEPS_PURE_OWNER_V1", "true")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env_remove("DATABASE_URL")
            .spawn()
            .expect("native SEO steps pure owner"),
    ));
    let client = connect_client(
        &temporal.temporal_url,
        format!("ci-seo-steps-native-v2-{}", Uuid::new_v4()),
        &temporal.namespace,
    ).await.unwrap();

    for (index, (run, _)) in cases.iter().enumerate() {
        let parent_id = operation_dag_parent_workflow_id_v2(&run.plan.scope.run_id);
        let parent = client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(run, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, parent_id).build(),
        ).await.expect("native single-operation Temporal Start");
        let completed = timeout(
            Duration::from_secs(90),
            parent.get_result(WorkflowGetResultOptions::default()),
        ).await.expect("SEO owner Child timeout").expect("SEO owner Child failed");
        let result: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(result.order, vec!["one_step".into()]);
        assert_eq!(result.plan_hash, run.plan.hash);
        assert_eq!(result.owner_results.len(), 1);
        assert_eq!(result.produced_evidence.len(), 1);
        assert_eq!(result.artifacts[&"result".into()].scope, run.plan.scope);
        let owner_result = &result.owner_results[&"one_step".into()];
        let output_port = run.plan.nodes[0].outputs.keys().next().unwrap();
        assert_eq!(
            owner_result.outputs[output_port],
            result.artifacts[&"result".into()]
        );
        let proof = &result.produced_evidence[&"result".into()];
        assert_eq!(proof.producer, "one_step".into());
        assert_eq!(&proof.port, output_port);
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
        match index {
            0 => assert_eq!(
                serde_json::from_slice::<ProceduralRulesOutputV1>(payload).unwrap().rules.len(),
                1,
            ),
            1 => assert_eq!(
                serde_json::from_slice::<SerpQueryNormalizeOutputV1>(payload).unwrap()
                    .normalized_query_count,
                1,
            ),
            2 => assert_eq!(
                serde_json::from_slice::<OpportunityBuildOutputV1>(payload).unwrap()
                    .keyword_clusters.len(),
                1,
            ),
            3 => assert!(serde_json::from_slice::<OpportunityBuildInputV1>(payload).unwrap().serp_patterns.is_empty()),
            4 => assert_eq!(serde_json::from_slice::<IaBuildOutputV1>(payload).unwrap().page_nodes.len(), 2),
            5 => {
                let links: LinkPlanOutputV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(links.links.len(), 2);
                assert!(links.links.iter().all(|l| l.required && l.status == "candidate"));
            },
            6 => {
                let output: EditorialPiiOutputV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.text, "Kitchen warranty: 5 years. Email [redacted:email]");
                assert!(output.changed);
                assert_eq!(output.coverage, EditorialPiiCoverageV1::EmailPhoneAndLabeledPassportPatterns);
            },
            7 => {
                let output: EditorialContractAssessmentV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.status, EditorialContractStatusV1::NeedsRevision);
                assert_eq!(output.evidence_basis, EditorialContractEvidenceV1::CallerSupplied);
                assert!(output.missing_required_roles.is_empty());
                assert!(output.violations.iter().any(|v| v.code == "unsupported_factual_content_block"));
            },
            8 => {
                let output: EditorialQualityAssessmentV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.status, EditorialQualityStatusV1::NeedsRevision);
                assert_eq!(output.evidence_basis, EditorialContractEvidenceV1::CallerSupplied);
                assert!(output.diagnostics.iter().any(|v| v.code == "missing_required_sections"));
                assert!(output.diagnostics.iter().any(|v| v.code == "missing_claim_ledger"));
            },
            9 => {
                let output: EditorialPageAdmissibilityOutputV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.status, EditorialPageAdmissibilityStatusV1::Blocked);
                assert_eq!(output.revision_id, "revision-1");
                assert_eq!(output.evidence_basis, EditorialContractEvidenceV1::CallerSupplied);
                assert!(!output.issues.is_empty());
            },
            10 => {
                let output: EditorialAssemblyOutputV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.status, EditorialAssemblyStatusV1::MissingRequiredSupport);
                assert_eq!(output.blocks.len(), 1);
                assert_eq!(output.missing_required_roles, vec!["overview"]);
                assert_eq!(output.evidence_basis, EditorialContractEvidenceV1::CallerSupplied);
            },
            11 => {
                let output: EditorialNormalizedRevisionV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.normalized.draft_key, "draft-1");
                assert_eq!(output.normalized.draft.blocks[0].block_type, "prose");
                assert_eq!(output.normalized.draft.body_markdown, "# Kitchen warranty\n\n## Coverage\n\nFive years\n");
                assert_eq!(output.body_blake3.len(), 64);
                assert_eq!(output.evidence_basis, EditorialContractEvidenceV1::CallerSupplied);
            },
            12 => {
                let output: SiteChangesV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.tree.page_nodes.len(), 2);
                assert_eq!(output.links.links.len(), 2);
                assert!(output.links.links.iter().all(|link| link.required));
                assert!(output.retired_page_keys.is_empty());
                assert_eq!(payload, &serde_json::to_vec(&ReconcileSite::evaluate(&reconcile_input).unwrap()).unwrap());
                eprintln!("CI_TEMPORAL_SITE_RECONCILE_INDEPENDENT=PASS");
            },
            13 => {
                let output: CmsCheckedDecisionV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(serde_json::to_value(&output.request).unwrap(), cms_request);
                assert_eq!(serde_json::to_value(&output.decision).unwrap(), cms_decision);
                eprintln!("CI_TEMPORAL_CMS_DECISION_CHECK_INDEPENDENT=PASS");
            },
            14 => {
                let output: PreviewAssessmentV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.status, PreviewStatusV1::ConditionallyReady);
                assert_eq!(output.candidate_hash, publication.candidate_hash);
                assert_eq!(output.evidence_basis, EditorialContractEvidenceV1::CallerSupplied);
                eprintln!("CI_TEMPORAL_PUBLISHING_PREVIEW_INDEPENDENT=PASS");
            },
            15 => {
                let output: PublishingRebuildImpactV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.impacts.len(), 1);
                assert_eq!(output.impacts[0].page_node_key, "page");
                assert_eq!(output.impacts[0].matched_dependencies, ["template:timing"]);
                assert_eq!(output.impacts[0].priority, 1);
                assert_eq!(output.evidence_basis, EditorialContractEvidenceV1::CallerSupplied);
                eprintln!("CI_TEMPORAL_PUBLISHING_REBUILD_IMPACT_INDEPENDENT=PASS");
            },
            16 => {
                let output: DesignSpecAssessmentV2 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output, DesignSpecAssessmentV2::Consistent);
            },
            17 => {
                let output: TechnicalAssessmentV2 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.images_missing_alt, 1);
                assert!(output.issues.contains(&TechnicalIssueV1::HttpStatusUnverified));
                assert_eq!(output.canonical_url.as_deref(), Some("https://example.test/guide"));
                assert_eq!(output.hreflang_declarations.len(),2);
                assert_eq!(output.hreflang_declarations[1].resolved_url.as_deref(),Some("https://example.test/pl/"));
                assert!(output.issues.contains(&TechnicalIssueV1::RelativeHreflangTarget));
                assert!(!output.issues.contains(&TechnicalIssueV1::MissingHreflangSelfReference));
                eprintln!("CI_TEMPORAL_QUALITY_MULTILINGUAL_DECLARATIONS=PASS exact_html local_diagnostics no_remote_claim");
            },
            18 => {
                let output: BrowserAssessmentV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.horizontal_overflow_css_px, Some(40));
                assert!(output.issues.contains(&BrowserIssueV1::RequestFailures));
            },
            19 => {
                let output: MonitoringSeriesAssessmentV1 = serde_json::from_slice(payload).unwrap();
                assert_eq!(output.baseline.sample_count, 2);
                assert_eq!(output.current.sample_count, 1);
                assert_eq!(output.absolute_change, 150.0);
                assert_eq!(output.relative_change_ratio, Some(1.0));
            },
            20 => {
                let output: SiteChangesV1=serde_json::from_slice(payload).unwrap();
                assert_eq!(output.tree.page_nodes.len(),1);
                assert_eq!(output.tree.page_nodes[0].canonical_url_path,"/contact/");
                assert!(output.tree.keyword_clusters.is_empty());
                eprintln!("CI_TEMPORAL_SITE_AUTHOR_INDEPENDENT=PASS");
            },
            21 => {
                let output:MonitoringPageAssessmentV1=serde_json::from_slice(payload).unwrap();
                assert_eq!(output.assessment.absolute_change,50.0);
                assert_eq!(output.assessment.relative_change_ratio,Some(0.5));
                assert_eq!(serde_json::to_value(output.row_basis).unwrap(),"caller_supplied");
                eprintln!("CI_TEMPORAL_MONITORING_PAGE_COMPARE_INDEPENDENT=PASS");
            },
            _ => unreachable!(),
        }
        let history = parent.fetch_history(
            WorkflowFetchHistoryOptions::builder().build()
        ).into_events().await.expect("actual parent History");
        let validations = history.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id.starts_with("alegria-owner-validate-v1-") =>
                    Some((event.event_id, a.workflow_id.as_str())),
            _ => None,
        }).collect::<Vec<_>>();
        let operations = history.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id.starts_with("alegria-owner-operation-v2-") =>
                    Some((event.event_id, a.workflow_id.as_str())),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(validations.len(), 1);
        assert_eq!(operations.len(), 1);
        assert!(validations[0].0 < operations[0].0);
        // Both the independently executed ValidateOnly and the operation
        // must replay against their actual server-issued Child histories.
        // Replaying only the happy-path executable Child leaves the preflight
        // decision unverified after changes to its owner DTO or policy.
        for (kind, workflow_id) in [
            ("validate", validations[0].1),
            ("execute", operations[0].1),
        ] {
            let child = client.get_workflow_handle::<UntypedWorkflow>(workflow_id.to_owned());
            let server_history = child.fetch_history(
                WorkflowFetchHistoryOptions::builder().build()
            ).to_json().await.expect("server-issued SEO Child History");
            assert!(server_history.len() > 100);
            let replay_file = secret(&format!("seo-steps-{kind}-server-history"), "{}");
            fs::write(&replay_file, server_history).unwrap();
            let replay = Command::new(&seo_bin)
                .arg("--replay-history")
                .arg(&replay_file)
                .env("WORKER_BUILD_ID", &build_id)
                .env_remove("DATABASE_URL")
                .output()
                .expect("run exact SEO worker replay");
            fs::remove_file(&replay_file).unwrap();
            assert!(replay.status.success(), "{}", String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout)
                .contains("CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS"));
        }
        assert_eq!(proof.child_workflow_id, operations[0].1);
        gate_a_pure_child_readback(
            &client, &run.plan.nodes[0].operation, operations[0].1, owner_result,
        ).await;
    }

    // A real native recipe uses the same contracts and owner binary. The
    // bridge has two different schemas, no forged structural equivalence.
    let recipe = InlinePureRecipe {
        steps: vec![
            InlinePureRecipeStep {
                id: "normalize".into(),
                operation: NormalizeSerpQueries::contract().reference,
                inputs: std::collections::BTreeMap::from([(
                    "input".into(),
                    InlinePureSource::Literal {
                        payload: br#"{"run_id":"seo-chain","queries":["spain visa fee","visa"]}"#.to_vec(),
                    },
                )]),
                after: Default::default(),
            },
            InlinePureRecipeStep {
                id: "prepare".into(),
                operation: PrepareOpportunityInput::contract().reference,
                inputs: std::collections::BTreeMap::from([(
                    "input".into(),
                    InlinePureSource::Produced { step: "normalize".into(), port: "output".into() },
                )]),
                after: Default::default(),
            },
            InlinePureRecipeStep {
                id: "opportunities".into(),
                operation: BuildSeoOpportunities::contract().reference,
                inputs: std::collections::BTreeMap::from([(
                    "input".into(),
                    InlinePureSource::Produced { step: "prepare".into(), port: "output".into() },
                )]),
                after: Default::default(),
            },
        ],
    };
    let run_id = Uuid::new_v4().to_string();
    let (run, _) = compile_inline_pure_recipe(
        &installed.routes, "ci-native-seo-steps-owner", &run_id, &recipe,
    ).expect("three compatible exact owner DTO nodes");
    let parent = client.start_workflow(
        UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
        RawValue::from_value(&run, &PayloadConverter::serde_json()),
        WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
            operation_dag_parent_workflow_id_v2(&run_id)).build(),
    ).await.expect("native SEO three-step recipe");
    let completed = timeout(Duration::from_secs(90),
        parent.get_result(WorkflowGetResultOptions::default()))
        .await.expect("SEO Produced recipe timed out")
        .expect("SEO Produced receipt must be independently attested");
    let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
    assert_eq!(receipt.order, vec!["normalize".into(), "prepare".into(), "opportunities".into()]);
    let normalized: SerpQueryNormalizeOutputV1 = serde_json::from_slice(
        &receipt.owner_results[&"normalize".into()].outputs[&"output".into()].payload,
    ).unwrap();
    let prepared: OpportunityBuildInputV1 = serde_json::from_slice(
        &receipt.owner_results[&"prepare".into()].outputs[&"output".into()].payload,
    ).unwrap();
    let opportunities: OpportunityBuildOutputV1 = serde_json::from_slice(
        &receipt.owner_results[&"opportunities".into()].outputs[&"output".into()].payload,
    ).unwrap();
    assert_eq!(prepared.serp_patterns, normalized.serp_patterns);
    assert!(prepared.graph_context.is_none());
    assert_eq!(opportunities.keyword_clusters.len(), 2);
    assert!(opportunities.keyword_clusters.iter().all(|cluster|
        cluster.scope_signature == normalized.scope_signature));
    let parent_history = parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.expect("exact parent History for SEO recipe");
    for step in ["prepare", "opportunities"] {
        let artifact_id = operation_protocol::ArtifactId::from(
            format!("produced:{step}:output").as_str(),
        );
        let proof = &receipt.produced_evidence[&artifact_id];
        let starts: Vec<_> = parent_history.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))
                if a.workflow_execution.as_ref().is_some_and(|id|
                    id.workflow_id == proof.child_workflow_id) => a.workflow_execution.as_ref(),
            _ => None,
        }).collect();
        assert_eq!(starts.len(), 1, "unique server Child start for {step}");
        let execution = starts[0];
        assert!(!execution.run_id.is_empty());
        let child = temporalio_client::WorkflowExecutionInfo::builder()
            .namespace(temporal.namespace.clone())
            .workflow_id(execution.workflow_id.clone())
            .run_id(execution.run_id.clone())
            .build().bind_untyped(client.clone());
        let history = child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events().await.expect("actual Produced consumer History");
        let scheduled: Vec<_> = history.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::ActivityTaskScheduledEventAttributes(a)) =>
                Some((event.event_id, a.activity_type.as_ref().map(|ty| ty.name.as_str()))),
            _ => None,
        }).collect();
        assert_eq!(scheduled.len(), 1, "expected one History Activity for {step}: {scheduled:?}");
        assert_eq!(scheduled[0].1, Some("attest_seo_steps_owner_history_v1"),
            "unexpected Activity type for {step}: {scheduled:?}");
        let scheduled_id = scheduled[0].0;
        let completed: Vec<_> = history.iter().filter_map(|event| match &event.attributes {
            Some(Attributes::ActivityTaskCompletedEventAttributes(a))
                if a.scheduled_event_id == scheduled_id => Some((event.event_id, a)),
            _ => None,
        }).collect();
        assert_eq!(completed.len(), 1, "exact attestation Activity must complete for {step}");
        assert!(completed[0].0 > scheduled_id);
        assert!(history.iter().any(|event|
            event.event_id == completed[0].1.started_event_id
                && event.event_id > scheduled_id && event.event_id < completed[0].0
                && matches!(&event.attributes,
                    Some(Attributes::ActivityTaskStartedEventAttributes(a))
                        if a.scheduled_event_id == scheduled_id)));
        assert!(history.iter().any(|event| event.event_id > completed[0].0
            && matches!(&event.attributes,
                Some(Attributes::WorkflowExecutionCompletedEventAttributes(_)))));
        let replay_file = secret(&format!("seo-produced-{step}-history"), "{}");
        fs::write(&replay_file, child.fetch_history(
            WorkflowFetchHistoryOptions::builder().build(),
        ).to_json().await.unwrap()).unwrap();
        let replay = Command::new(&seo_bin).arg("--replay-history").arg(&replay_file)
            .env("WORKER_BUILD_ID", &build_id)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &catalog.0)
            .env_remove("DATABASE_URL").output().expect("replay produced SEO child");
        fs::remove_file(&replay_file).unwrap();
        assert!(replay.status.success(), "{}", String::from_utf8_lossy(&replay.stderr));
    }

    // Every independently selectable SEO operation must be denied by its
    // *own* ValidateOnly Child on malformed nested DTO or semantic failure.
    // None may launch an executable Child after preflight refusal.
    let mut invalid_cases = [
        (
            ExtractProceduralRules::contract(),
            br#"{"section_id":"s","raw_text":"fee","mentions":[{"raw_text":"80 EUR","entity_type":"fee","has_numeric":true,"is_central":true,"confidence":0.9,"injected":true}]}"#.as_slice(),
        ),
        (
            NormalizeSerpQueries::contract(),
            br#"{"run_id":"   ","queries":[]}"#.as_slice(),
        ),
        (
            BuildSeoOpportunities::contract(),
            br#"{"serp_patterns":[],"untrusted_provider_command":true}"#.as_slice(),
        ),
        (
            PrepareOpportunityInput::contract(),
            br#"{"scope_signature":"fixture","normalized_query_count":1,"serp_patterns":[]}"#.as_slice(),
        ),
        (BuildInformationArchitecture::contract(), b"null".as_slice()),
        (RecommendInternalLinks::contract(), b"null".as_slice()),
        (RedactEditorialPii::contract(), b"null".as_slice()),
        (AssessEditorialContentContract::contract(), b"null".as_slice()),
        (AssessEditorialDraftQuality::contract(), b"null".as_slice()),
        (AssessEditorialPageAdmissibility::contract(), b"null".as_slice()),
        (AssembleEditorialDraft::contract(), b"null".as_slice()),
        (NormalizeEditorialDraft::contract(), b"null".as_slice()),
        (ValidateDesignSiteSpec::contract(), b"null".as_slice()),
        (AuditTechnicalQuality::contract(), b"null".as_slice()),
        (AuditBrowserQuality::contract(), b"null".as_slice()),
        (CompareMonitoringSeries::contract(), b"null".as_slice()),
    ].into_iter().map(|(contract,payload)| seo_steps_native_v2_case(contract,payload.to_vec(),&build_id))
        .collect::<Vec<_>>();
    // Both pages are well-formed on their own, but foreign context data
    // must not be compared even when metric, subject and windows match.
    let mut foreign_page: serde_json::Value =
        serde_json::from_slice(&monitoring_page(200,300,210,150.0)).unwrap();
    foreign_page["request"]["scope"]["context_key"] = serde_json::json!("foreign");
    invalid_cases.push(seo_steps_native_v2_ports_case(
        CompareMonitoringPages::contract(),std::collections::BTreeMap::from([
            ("baseline".into(),monitoring_page(100,200,110,100.0)),
            ("current".into(),serde_json::to_vec(&foreign_page).unwrap()),
        ]),&build_id,
    ));
    let mut invalid_reconcile = reconcile_input.clone();
    invalid_reconcile.tree.page_nodes[0].scope_signature = "foreign".into();
    invalid_cases.push(seo_steps_native_v2_ports_case(
        ReconcileSite::contract(), reconcile_ports(&invalid_reconcile), &build_id,
    ));
    let mut invalid_cms = cms_decision.clone();
    invalid_cms["candidate"]["revision_hash"] = serde_json::json!("b".repeat(64));
    invalid_cases.push(seo_steps_native_v2_ports_case(
        CheckCmsReviewDecision::contract(), cms_ports(&invalid_cms), &build_id,
    ));
    let mut invalid_artifact = publication.clone();
    invalid_artifact.candidate.files[0].content.push_str("tampered");
    invalid_cases.push(seo_steps_native_v2_ports_case(
        ValidatePublishingPreview::contract(), preview_ports(&invalid_artifact), &build_id,
    ));
    let mut invalid_lineage = lineage.clone();
    invalid_lineage.pages.push(invalid_lineage.pages[0].clone());
    invalid_cases.push(seo_steps_native_v2_ports_case(
        DetectPublishingRebuildImpact::contract(), rebuild_ports(&invalid_lineage), &build_id,
    ));
    // Public diagnostics are part of the owner contract. Match each refusal
    // against its fixture, including the zero-based location in a batch.
    use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1 as Diagnostic;
    let mut bad_path = authored_edits.clone();
    bad_path.pages.push(PageEditV1::Create {
        key: "services".into(), url_path: "missing-leading-slash".into(), parent: None,
        kind: AuthoredPageKindV1::Section, intent: AuthoredIntentV1::Informational,
        menu_group: "main".into(),
    });
    let author_refusals = [
        (SitePlanEditsV1 { pages: vec![], links: vec![] },
         Diagnostic { code: "planning.invalid_budget".into(), item_index: None }),
        (bad_path, Diagnostic { code: "planning.invalid_path".into(), item_index: Some(1) }),
    ].into_iter().map(|(edits, expected)| {
        let (run, _) = seo_steps_native_v2_ports_case(
            AuthorSitePlan::contract(), std::collections::BTreeMap::from([
                (AuthorSitePlan::CURRENT.name.into(), serde_json::to_vec(&reconcile_input.current).unwrap()),
                (AuthorSitePlan::EDITS.name.into(), serde_json::to_vec(&edits).unwrap()),
            ]), &build_id,
        );
        (run, expected)
    });
    // A caller cannot turn a literal provider observation into confirmed
    // evidence merely by matching the port schema. Each installed projection
    // must independently refuse this otherwise structurally valid recipe.
    let projection_refusals = [
        (seo_steps::monitoring_projection::ProjectHttpProbe::contract(), "availability"),
        (seo_steps::monitoring_projection::ProjectPageSpeed::contract(), "performance"),
        (seo_steps::monitoring_projection::ProjectCrux::contract(), "lcp_ms"),
        (seo_steps::monitoring_projection::ProjectSearchConsole::contract(), "clicks"),
        (seo_steps::monitoring_projection::ProjectAnalytics::contract(), "sessions"),
    ].into_iter().map(|(contract, metric)| {
        let selection = serde_json::json!({
            "scope":{"tenant_id":"ci-native-seo-steps-owner","context_key":"site"},
            "metric":metric,
        });
        let (run, _) = seo_steps_native_v2_ports_case(contract, std::collections::BTreeMap::from([
            ("selection".into(), serde_json::to_vec(&selection).unwrap()),
            ("observation".into(), b"{}".to_vec()),
        ]), &build_id);
        (run, Diagnostic { code: "monitoring.admission_denied".into(), item_index: None })
    });
    let generic_refusals = invalid_cases.into_iter()
        .map(|(run, _)| (run, Diagnostic::validation_rejected()));
    for (invalid, expected) in generic_refusals.chain(author_refusals).chain(projection_refusals) {
        let invalid_id = operation_dag_parent_workflow_id_v2(&invalid.plan.scope.run_id);
        let denied = client.start_workflow(
            UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&invalid, &PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2, invalid_id).build(),
        ).await.expect("start invalid native SEO operation");
        let rejected = timeout(
            Duration::from_secs(90),
            denied.get_result(WorkflowGetResultOptions::default()),
        ).await.expect("invalid DTO must complete with refusal");
        assert!(rejected.is_err(), "invalid DTO must fail in owner ValidateOnly");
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
        let operation = &invalid.plan.nodes[0].operation;
        gate_a_expect_validation_refusal(operation, &denied_history, expected);
        if seo_steps::monitoring_projection::projection_producer(operation).is_some() {
            let validation_id = denied_history.iter().find_map(|event| match &event.attributes {
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                    if a.workflow_id.starts_with("alegria-owner-validate-v1-") => Some(a.workflow_id.clone()),
                _ => None,
            }).unwrap();
            let child = client.get_workflow_handle::<UntypedWorkflow>(validation_id);
            let history = child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                .to_json().await.unwrap();
            let replay_file = secret("seo-projection-refusal-history", "{}");
            fs::write(&replay_file, history).unwrap();
            let replay = Command::new(&seo_bin).arg("--replay-history").arg(&replay_file)
                .env("WORKER_BUILD_ID", &build_id).env_remove("DATABASE_URL").output().unwrap();
            fs::remove_file(&replay_file).unwrap();
            assert!(replay.status.success(), "{}", String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout)
                .contains("CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS"));
            eprintln!("CI_GATE_A_OPERATION={}@{} evidence=validate_only_readback_and_replay",
                operation.id.as_str(), operation.revision);
        }
    }
}
