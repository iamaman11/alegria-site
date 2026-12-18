// Four independent CMS contracts: this test exercises the three PostgreSQL
// operations using separate real one-node Temporal Starts. The pure check
// has its own existing native SEO Steps E2E. Never publish or signal a legacy
// SEO workflow in this test.
#[tokio::test]
#[serial]
async fn pg_v3_cms_native_independent_review_and_selection() {
    use google_contracts::{candidate_contracts as google_contracts, candidate_schemas as google_schemas};
    use google_contracts::wire::GoogleCommand;
    use planning_contracts::monitoring::{
        PersistMonitoringObservationsV1, QueryMonitoringObservationsV1,
        MonitoringPersistReceiptV1, MonitoringObservationPageV1, MonitoringEvidenceBasisV1,
        ResolveMonitoringRevisionV1, MonitoringRevisionRequestV1, MonitoringRevisionObservationV1,
        MonitoringRevisionAssociationV1, DataForSeoProjectionRequestV1, ProjectDataForSeoReceiptV1,
        MonitoringPersistRequestV1 as PaidProjectionOutput, MonitoringProviderSourceV1,
    };
    use editorial_core::cms_review_contracts::{
        CheckCmsReviewDecision, CmsApprovedRevisionV1, CmsCheckedDecisionV1,
        CmsDecisionCheckInputV1, CmsDecisionReceiptV1, CmsReviewRequestV1,
        CommitCmsReviewDecision, RequestCmsReview, SelectCmsApprovedRevision,
    };
    use editorial_core::operation_owner_schema_json::{
        cms_review_owner_schemas, cms_revision_hash,
    };
    use editorial_core::owner_pure_operations::{
        EditorialDraftInputV1, NormalizeEditorialDraft,
        EditorialPageAdmissibilityOutputV1,
    };
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, owner_content_hash, AdmittedArtifactV1,
        ArtifactBinding, ContractCatalog, ExecutionPlan, ExternalArtifact, Operation,
        OperationDagReceiptV1, OperationDagRunV6, OperationNode, OwnerCommandWireV1,
        OwnerPureOperation, PinnedOwnerRouteV1, PlanHash, PortId, RunScope,
        TrustedRouteCatalog, OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use editorial_core::browser_quality::{BrowserObservationSourceV1,BrowserObservationV1,BrowserObserveRequestV1,BrowserObserveSourceV1,ObserveBrowserQuality,WebFetchRequestV1};
    use editorial_core::operation_owner_schema_json::{publishing_effect_contracts,publishing_effect_owner_schemas};
    use std::{collections::{BTreeMap, BTreeSet}, io::Write, os::unix::fs::OpenOptionsExt};
    use temporalio_client::WorkflowDescribeOptions;
    use temporalio_common::data_converters::{PayloadConverter, RawValue};

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(), Ok("true"));
    let build = env::var("GITHUB_SHA").expect("exact-source CI binary");
    let worker_bin = pg_v3_effect_worker_binary();
    let parent_bin = PathBuf::from(env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN").unwrap());
    let export = Command::new(&worker_bin).arg("--export-cms-review-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(export.status.success(),"CMS catalog export failed: {}",String::from_utf8_lossy(&export.stderr));
    let document: serde_json::Value=serde_json::from_slice(&export.stdout).unwrap();
    let entries=document["entries"].as_array().unwrap();
    assert_eq!(entries.len(),3);
    let schemas=cms_review_owner_schemas().unwrap();
    let mut catalog=ContractCatalog::default();
    let mut routes=TrustedRouteCatalog::default();
    for contract in [
        RequestCmsReview::contract(), CommitCmsReviewDecision::contract(),
        SelectCmsApprovedRevision::contract(),
    ] {
        let entry=entries.iter().find(|e|e["contract"]["reference"]["id"]==contract.reference.id.as_str()).unwrap();
        assert_eq!(entry["contract"],serde_json::to_value(&contract).unwrap());
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schemas[&contract.reference]).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        catalog.register_contract(contract.clone()).unwrap();
        routes.register(contract,route).unwrap();
    }
    // Authenticate the separately built exact-source publication runtime.
    let publishing_bin=PathBuf::from(env::var_os("INTEGRATION_PUBLISHING_OWNER_BIN")
        .expect("exact-source Publishing owner binary must be supplied by CI"));
    let publishing_export=Command::new(&publishing_bin)
        .args(["--publishing-owner","--export-trusted-catalog-v3"])
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(publishing_export.status.success(),"Publishing catalog export failed: {}",String::from_utf8_lossy(&publishing_export.stderr));
    let publishing_document:serde_json::Value=serde_json::from_slice(&publishing_export.stdout).unwrap();
    let publishing_entries=publishing_document["entries"].as_array().unwrap();
    assert_eq!(publishing_entries.len(),publishing_effect_contracts().len());
    for operation in ["publishing.render_candidate","publishing.artifact.materialize",
        "publishing.release.check","publishing.release.deliver","publishing.release.verify","publishing.release.rollback"] {
        assert!(!publishing_entries.iter().any(|entry|entry["contract"]["reference"]["id"]==operation),
            "superseded effect must not be installed: {operation}");
    }
    eprintln!("CI_TEMPORAL_SUPERSEDED_PUBLICATION_CATALOG_DENIED=PASS");
    let publishing_schemas=publishing_effect_owner_schemas().unwrap();
    for contract in publishing_effect_contracts() {
        // A single publication operation can expose several wire revisions.
        let reference=serde_json::to_value(&contract.reference).unwrap();
        let entry=publishing_entries.iter().find(|e|e["contract"]["reference"]==reference)
            .unwrap_or_else(||panic!("missing exact publication operation {reference}"));
        assert_eq!(entry["contract"],serde_json::to_value(&contract).unwrap());
        assert_eq!(entry["owner_schema"],serde_json::to_value(&publishing_schemas[&contract.reference]).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        catalog.register_contract(contract.clone()).unwrap();
        routes.register(contract,route).unwrap();
    }
    let mut combined=document.clone();
    combined["entries"].as_array_mut().unwrap().extend(publishing_entries.iter().cloned());
    let google_bin=PathBuf::from(env::var_os("INTEGRATION_GOOGLE_OWNER_BIN")
        .expect("exact-source Google owner binary must be supplied by CI"));
    let google_export=Command::new(&google_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(google_export.status.success(),"Google catalog export failed: {}",String::from_utf8_lossy(&google_export.stderr));
    let google_document:serde_json::Value=serde_json::from_slice(&google_export.stdout).unwrap();
    let google_entries=google_document["entries"].as_array().unwrap();
    assert_eq!(google_entries.len(),7);
    let google_schema_list=google_schemas().unwrap();
    let google_contract_list=google_contracts();
    for contract in &google_contract_list {
        let entry=google_entries.iter().find(|e|e["contract"]["reference"]["id"]==contract.reference.id.as_str()).unwrap();
        assert_eq!(entry["contract"],serde_json::to_value(contract).unwrap());
        let schema=google_schema_list.iter().find(|s|s.schema.operation==contract.reference).unwrap();
        assert_eq!(entry["owner_schema"],serde_json::to_value(schema).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        catalog.register_contract(contract.clone()).unwrap();
        routes.register(contract.clone(),route).unwrap();
    }
    combined["entries"].as_array_mut().unwrap().extend(google_entries.iter().cloned());
    let paid_bin=PathBuf::from(env::var_os("INTEGRATION_DATAFORSEO_EFFECT_WORKER_BIN")
        .expect("exact-source DataForSEO owner binary must be supplied by CI"));
    let paid_export=Command::new(&paid_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(paid_export.status.success(),"DataForSEO catalog export failed");
    let paid_document:serde_json::Value=serde_json::from_slice(&paid_export.stdout).unwrap();
    let paid_entries=paid_document["entries"].as_array().unwrap();
    use dataforseo_contracts::research::{DiscoverCompetitorDomainsV1, ReadBacklinksSummaryV1};
    let expected_paid=[
        dataforseo_contracts::DataForSeoGoogleOrganicSearchV2::contract(),
        dataforseo_contracts::demand::DiscoverKeywordIdeasV1::contract(),
        dataforseo_contracts::demand::QueryKeywordMetricsV1::contract(),
        DiscoverCompetitorDomainsV1::contract(),
        ReadBacklinksSummaryV1::contract(),
    ];
    assert_eq!(paid_entries.len(),expected_paid.len());
    for contract in expected_paid {
        assert_eq!(paid_entries.iter().filter(|entry|
            entry["contract"]==serde_json::to_value(&contract).unwrap()).count(),1);
    }
    let mut paid_contracts=BTreeMap::new();
    for entry in paid_entries {
        assert_eq!(entry["native_effect_admission"],"local_policy_v1");
        let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
        assert_eq!(contract.inputs.len(),1);
        assert_eq!(entry["native_command_input_port"],serde_json::to_value(contract.inputs.keys().next().unwrap()).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        catalog.register_contract(contract.clone()).unwrap();
        routes.register(contract.clone(),route).unwrap();
        paid_contracts.insert(contract.reference.id.as_str().to_string(),contract);
    }
    combined["entries"].as_array_mut().unwrap().extend(paid_entries.iter().cloned());
    let monitoring_export=Command::new(&worker_bin).arg("--export-monitoring-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(monitoring_export.status.success());
    let monitoring_document:serde_json::Value=serde_json::from_slice(&monitoring_export.stdout).unwrap();
    let monitoring_entries=monitoring_document["entries"].as_array().unwrap();
    assert_eq!(monitoring_entries.len(),7);
    for contract in [PersistMonitoringObservationsV1::contract(),QueryMonitoringObservationsV1::contract(),
        planning_contracts::monitoring::ProjectDataForSeoReceiptV1::contract(),
        planning_contracts::monitoring::ResolveMonitoringRevisionV1::contract()] {
        let entry=monitoring_entries.iter().find(|e|e["contract"]["reference"]["id"]==contract.reference.id.as_str()).unwrap();
        assert_eq!(entry["contract"],serde_json::to_value(&contract).unwrap());
    }
    for (projection,provider,port) in [
        ("monitoring.projection.dataforseo_rank",dataforseo_contracts::DataForSeoGoogleOrganicSearchV2::contract(),"organic_serp"),
        ("monitoring.projection.dataforseo_ideas",dataforseo_contracts::demand::DiscoverKeywordIdeasV1::contract(),"output"),
        ("monitoring.projection.dataforseo_metrics",dataforseo_contracts::demand::QueryKeywordMetricsV1::contract(),"output")
    ] {
        let entry=monitoring_entries.iter().find(|e|e["contract"]["reference"]["id"]==projection).unwrap();
        let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
        assert_eq!(contract.inputs[&"observation".into()],provider.outputs[&port.into()]);
        assert_eq!(contract.outputs[&"output".into()],PersistMonitoringObservationsV1::contract().inputs[&"input".into()]);
        assert_eq!(entry["native_effect_admission"],"local_policy_v1");
    }
    for entry in monitoring_entries {
        let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        catalog.register_contract(contract.clone()).unwrap();
        routes.register(contract,route).unwrap();
    }
    combined["entries"].as_array_mut().unwrap().extend(monitoring_entries.iter().cloned());
    // Install the independently compiled pure owner in the same catalogue.
    let seo_bin=PathBuf::from(env::var_os("INTEGRATION_SEO_STEPS_PURE_OWNER_BIN")
        .expect("exact-source SEO Steps owner binary must be supplied by CI"));
    let seo_export=Command::new(&seo_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(seo_export.status.success(),"SEO Steps catalog export failed: {}",String::from_utf8_lossy(&seo_export.stderr));
    let seo_document:serde_json::Value=serde_json::from_slice(&seo_export.stdout).unwrap();
    let seo_entries=seo_document["entries"].as_array().unwrap();
    let mut compare_op=None;
    let mut projection_op=None;
    for entry in seo_entries {
        let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        if contract.reference.id.as_str()=="monitoring.series.compare_pages" {
            assert!(compare_op.replace(contract.reference.clone()).is_none());
        }
        if contract.reference.id.as_str()=="monitoring.projection.http_probe" {
            assert!(projection_op.replace(contract.reference.clone()).is_none());
        }
        catalog.register_contract(contract.clone()).unwrap();
        routes.register(contract,route).unwrap();
    }
    let compare_op=compare_op.expect("installed monitoring page comparison");
    combined["entries"].as_array_mut().unwrap().extend(seo_entries.iter().cloned());
    let projection_op=projection_op.expect("installed HTTPS projection");
    let web_bin=PathBuf::from(env::var_os("INTEGRATION_WEB_OWNER_BIN").expect("exact-source Web owner binary"));
    let web_export=Command::new(&web_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(web_export.status.success(),"Web catalog export failed: {}",String::from_utf8_lossy(&web_export.stderr));
    let web_document:serde_json::Value=serde_json::from_slice(&web_export.stdout).unwrap();
    let web_entries=web_document["entries"].as_array().unwrap();
    for entry in web_entries {
        assert_eq!(entry["native_effect_admission"],"local_policy_v1");
        let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        catalog.register_contract(contract.clone()).unwrap();
        routes.register(contract,route).unwrap();
    }
    combined["entries"].as_array_mut().unwrap().extend(web_entries.iter().cloned());
    let pg = PostgresHarness::start().await.unwrap();
    for (name,migration) in [
        ("20261125_0017_qdrant_mixed_owner_v2.sql",include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql")),
        ("20261125_0018_pg_generic_owner_v1.sql",include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql")),
        ("20261125_0019_qdrant_generic_owner_v3.sql",include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql")),
        ("20261125_0020_operation_dag_run_governance_v1.sql",include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql")),
        ("20261125_0021_pg_vector_projection_v1.sql",include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql")),
        ("20261125_0022_pg_owner_v2_admission.sql",include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql")),
        ("20261125_0023_qdrant_owner_v2_admission.sql",include_str!("../../../../../db/migrations/20261125_0023_qdrant_owner_v2_admission.sql")),
        ("20261127_0001_dataforseo_owner_v1_admission.sql",include_str!("../../../../../db/migrations/20261127_0001_dataforseo_owner_v1_admission.sql")),
        ("20261127_0002_operation_dag_external_source_attestation_v1.sql",include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql")),
        ("20261127_0003_operation_dag_one_step_request_grants_v1.sql",include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql")),
        ("20261128_0001_dataforseo_paid_owner_v2.sql",include_str!("../../../../../db/migrations/20261128_0001_dataforseo_paid_owner_v2.sql")),
        ("20261130_0004_ex02_pure_one_step_grant_v1.sql",include_str!("../../../../../db/migrations/20261130_0004_ex02_pure_one_step_grant_v1.sql")),
        ("20261203_0001_truth_source_policy_confirmation.sql",include_str!("../../../../../db/migrations/20261203_0001_truth_source_policy_confirmation.sql")),
        ("20261203_0002_truth_run_context_observation.sql",include_str!("../../../../../db/migrations/20261203_0002_truth_run_context_observation.sql")),
        ("20261203_0003_manual_editorial_native_task_ownership.sql",include_str!("../../../../../db/migrations/20261203_0003_manual_editorial_native_task_ownership.sql")),
        ("20261203_0004_manual_editorial_native_completion.sql",include_str!("../../../../../db/migrations/20261203_0004_manual_editorial_native_completion.sql")),
        ("20261203_0005_manual_editorial_native_read.sql",include_str!("../../../../../db/migrations/20261203_0005_manual_editorial_native_read.sql")),
        ("20261203_0006_editorial_generation_at_most_once.sql",include_str!("../../../../../db/migrations/20261203_0006_editorial_generation_at_most_once.sql")),
        ("20261203_0007_editorial_generation_native_read.sql",include_str!("../../../../../db/migrations/20261203_0007_editorial_generation_native_read.sql")),
        ("20261203_0008_editorial_evidence_observation.sql",include_str!("../../../../../db/migrations/20261203_0008_editorial_evidence_observation.sql")),
        ("20261203_0009_editorial_generation_evidence_issuance.sql",include_str!("../../../../../db/migrations/20261203_0009_editorial_generation_evidence_issuance.sql")),
        ("20261203_0011_web_owner_effect_fence.sql",include_str!("../../../../../db/migrations/20261203_0011_web_owner_effect_fence.sql")),
        ("20261204_0003_raw_source_capture_read.sql",include_str!("../../../../../db/migrations/20261204_0003_raw_source_capture_read.sql")),
        ("20261204_0007_native_serp_snapshot_persist.sql",include_str!("../../../../../db/migrations/20261204_0007_native_serp_snapshot_persist.sql")),
        ("20261204_0008_native_site_plan_commit.sql",include_str!("../../../../../db/migrations/20261204_0008_native_site_plan_commit.sql")),
        ("20261204_0010_knowledge_vector_at_most_once.sql",include_str!("../../../../../db/migrations/20261204_0010_knowledge_vector_at_most_once.sql")),
        ("20261204_0011_dataforseo_paid_evidence_readback.sql",include_str!("../../../../../db/migrations/20261204_0011_dataforseo_paid_evidence_readback.sql")),
        ("20261204_0012_dataforseo_exact_query_start.sql",include_str!("../../../../../db/migrations/20261204_0012_dataforseo_exact_query_start.sql")),
        ("20261204_0013_native_cms_review_transactions.sql",include_str!("../../../../../db/migrations/20261204_0013_native_cms_review_transactions.sql")),
        ("20261204_0014_native_cms_exact_admission.sql",include_str!("../../../../../db/migrations/20261204_0014_native_cms_exact_admission.sql")),
        ("20261204_0015_native_publishing_admission.sql",include_str!("../../../../../db/migrations/20261204_0015_native_publishing_admission.sql")),
        ("20261204_0016_native_publishing_owner.sql",include_str!("../../../../../db/migrations/20261204_0016_native_publishing_owner.sql")),
        ("20261206_0001_dataforseo_demand_shared_ledger.sql",include_str!("../../../../../db/migrations/20261206_0001_dataforseo_demand_shared_ledger.sql")),
        ("20261206_0002_dataforseo_demand_exact_start.sql",include_str!("../../../../../db/migrations/20261206_0002_dataforseo_demand_exact_start.sql")),
        ("20261206_0003_native_site_knowledge_observations.sql",include_str!("../../../../../db/migrations/20261206_0003_native_site_knowledge_observations.sql")),
        ("20261206_0004_site_knowledge_exact_start.sql",include_str!("../../../../../db/migrations/20261206_0004_site_knowledge_exact_start.sql")),
        ("20261206_0005_native_media_owner.sql",include_str!("../../../../../db/migrations/20261206_0005_native_media_owner.sql")),
        ("20261206_0006_native_browser_observation.sql",include_str!("../../../../../db/migrations/20261206_0006_native_browser_observation.sql")),
        ("20261206_0007_browser_live_egress_authority.sql",include_str!("../../../../../db/migrations/20261206_0007_browser_live_egress_authority.sql")),
        ("20261207_0001_google_owner_admission.sql",include_str!("../../../../../db/migrations/20261207_0001_google_owner_admission.sql")),
        ("20261207_0002_monitoring_web_availability.sql",include_str!("../../../../../db/migrations/20261207_0002_monitoring_web_availability.sql")),
        ("20261207_0003_monitoring_observations.sql",include_str!("../../../../../db/migrations/20261207_0003_monitoring_observations.sql")),
        ("20261207_0007_navigation_scope_identity.sql",include_str!("../../../../../db/migrations/20261207_0007_navigation_scope_identity.sql")),
        ("20261207_0009_authored_knowledge_schema.sql",include_str!("../../../../../db/migrations/20261207_0009_authored_knowledge_schema.sql")),
        ("20261207_0010_knowledge_schema_start_admission.sql",include_str!("../../../../../db/migrations/20261207_0010_knowledge_schema_start_admission.sql")),
        ("20261208_0001_installed_execution_policy.sql",include_str!("../../../../../db/migrations/20261208_0001_installed_execution_policy.sql")),
        ("20261208_0002_monitoring_installed_policy.sql",include_str!("../../../../../db/migrations/20261208_0002_monitoring_installed_policy.sql")),
        ("20261208_0004_authored_source_snapshots.sql",include_str!("../../../../../db/migrations/20261208_0004_authored_source_snapshots.sql")),
        ("20261208_0005_source_policy_revisions.sql",include_str!("../../../../../db/migrations/20261208_0005_source_policy_revisions.sql")),
        ("20261208_0013_produced_input_history.sql",include_str!("../../../../../db/migrations/20261208_0013_produced_input_history.sql")),
        ("20261210_0002_site_projects.sql",include_str!("../../../../../db/migrations/20261210_0002_site_projects.sql")),
        ("20261210_0003_site_topics_workspace_policy.sql",include_str!("../../../../../db/migrations/20261210_0003_site_topics_workspace_policy.sql")),
        ("20261210_0006_workspace_raw_source_lineage.sql",include_str!("../../../../../db/migrations/20261210_0006_workspace_raw_source_lineage.sql")),
        // Independent CMS/browser tests use the current publication ledger
        // and owner wire contract, not the historical four-column result.
        ("20261211_0002_publication_dispatch_ledger.sql",include_str!("../../../../../db/migrations/20261211_0002_publication_dispatch_ledger.sql")),
        ("20261211_0005_astro_preview_policy.sql",include_str!("../../../../../db/migrations/20261211_0005_astro_preview_policy.sql")),
        ("20261213_0001_google_installed_policy.sql",include_str!("../../../../../db/migrations/20261213_0001_google_installed_policy.sql")),
        ("20261213_0002_monitoring_probe_evidence.sql",include_str!("../../../../../db/migrations/20261213_0002_monitoring_probe_evidence.sql")),
        ("20261213_0003_monitoring_google_evidence.sql",include_str!("../../../../../db/migrations/20261213_0003_monitoring_google_evidence.sql")),
        ("20261213_0004_monitoring_google_reports.sql",include_str!("../../../../../db/migrations/20261213_0004_monitoring_google_reports.sql")),
        ("20261213_0005_monitoring_dataforseo_receipt.sql",include_str!("../../../../../db/migrations/20261213_0005_monitoring_dataforseo_receipt.sql")),
        ("20261213_0006_monitoring_dataforseo_rank.sql",include_str!("../../../../../db/migrations/20261213_0006_monitoring_dataforseo_rank.sql")),
        ("20261213_0007_dataforseo_installed_budget.sql",include_str!("../../../../../db/migrations/20261213_0007_dataforseo_installed_budget.sql")),
        ("20261213_0008_monitoring_dataforseo_demand_receipt.sql",include_str!("../../../../../db/migrations/20261213_0008_monitoring_dataforseo_demand_receipt.sql")),
        ("20261213_0009_monitoring_dataforseo_demand_series.sql",include_str!("../../../../../db/migrations/20261213_0009_monitoring_dataforseo_demand_series.sql")),

        ("20261213_0010_web_installed_policy.sql",include_str!("../../../../../db/migrations/20261213_0010_web_installed_policy.sql")),
        ("20261213_0011_monitoring_dataforseo_projection.sql",include_str!("../../../../../db/migrations/20261213_0011_monitoring_dataforseo_projection.sql")),
        ("20261213_0012_monitoring_dataforseo_owner.sql",include_str!("../../../../../db/migrations/20261213_0012_monitoring_dataforseo_owner.sql")),
        ("20261213_0013_monitoring_dataforseo_fresh.sql",include_str!("../../../../../db/migrations/20261213_0013_monitoring_dataforseo_fresh.sql")),
        ("20261213_0014_monitoring_revision_association.sql",include_str!("../../../../../db/migrations/20261213_0014_monitoring_revision_association.sql")),
        ("20261217_0007_web_crawl_checkpoint_fence.sql",include_str!("../../../../../db/migrations/20261217_0007_web_crawl_checkpoint_fence.sql")),
        ("20261217_0008_web_crawl_effect_v2.sql",include_str!("../../../../../db/migrations/20261217_0008_web_crawl_effect_v2.sql")),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await
            .unwrap_or_else(|error| panic!("CMS/monitoring prerequisite migration {name} failed: {error}"));
    }
    // A privileged fixture connection cannot impersonate the independently
    // issued restricted owner Start. Missing real History/grant stays denied.
    for operation in ["publishing.render_candidate", "publishing.artifact.materialize",
        "publishing.release.check", "publishing.release.deliver", "publishing.release.verify",
        "publishing.release.rollback","media.asset.inspect","media.asset.materialize","quality.browser.observe"] {
        assert!(sqlx::query_scalar::<_,serde_json::Value>(
            "SELECT pipeline.require_publishing_start_v1($1,$2,$3,$4,$5)")
            .bind(Uuid::new_v4()).bind("unattested-parent").bind(b"{}".as_slice())
            .bind(operation).bind(serde_json::json!({}))
            .fetch_one(&pg.pool).await.is_err());
    }
    eprintln!("CI_PG_PUBLISHING_UNATTESTED_START_DENIED=PASS");


    let tenant = "native-cms-tenant";
    let context = "native-cms-context";
    let business = "cms_business";
    let governance = "cms_governance";
    let writer = "cms_writer";
    let foreign = "cms_foreign";
    let password = "disposable_planning_test_password";
    let approval = "cms_approval";
    let issuer = "cms_issuer";
    let reserver = "cms_reserver";
    let publishing_writer = "publishing_writer";
    let google_writer = "google_writer";
    let probe_writer="probe_fixture_writer";
    let paid_worker="paid_policy_worker";
    let monitoring_writer="monitoring_writer";
    let monitoring_reader="monitoring_reader";
    let policy_start="cms_policy_start";
    for role in [business, governance, writer, foreign, approval, issuer, reserver, publishing_writer, google_writer, probe_writer, paid_worker, monitoring_writer, monitoring_reader, policy_start] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {role} LOGIN NOINHERIT PASSWORD '{password}';
             GRANT CONNECT ON DATABASE alegria TO {role};
             GRANT USAGE ON SCHEMA pipeline TO {role};"
        )))
        .execute(&pg.pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO pipeline.tenant_role_ownership(role_name,tenant_id) VALUES ($1::name,$2)")
            .bind(role)
            .bind(if role == foreign { "foreign-tenant" } else { tenant })
            .execute(&pg.pool).await.unwrap();
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT INSERT ON pipeline.operation_dag_business_runs_v1 TO {business};
         GRANT INSERT ON pipeline.operation_dag_run_governance_v2 TO {governance};
         GRANT INSERT ON pipeline.operation_dag_one_step_request_approvals_v1 TO {approval};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_approvals_v1,
             pipeline.operation_dag_one_step_principal_policies_v1 TO {issuer};
         GRANT INSERT,SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {issuer};
         GRANT SELECT ON pipeline.operation_dag_one_step_request_grants_v1 TO {reserver};
         GRANT EXECUTE ON FUNCTION pipeline.one_step_limits_valid_v1(jsonb),
             pipeline.one_step_expected_valid_v1(jsonb,text) TO {approval},{issuer};
         GRANT EXECUTE ON FUNCTION pipeline.reserve_operation_dag_one_step_request_v1(uuid,uuid,text,text,text,text,text,uuid),
             pipeline.mark_operation_dag_one_step_start_unknown_v1(uuid,uuid),
             pipeline.confirm_operation_dag_one_step_start_v1(uuid,uuid,text,text) TO {reserver};
         GRANT EXECUTE ON FUNCTION pipeline.execute_cms_effect_v1(uuid,text,bytea,bytea,bytea,text,text,text) TO {writer},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.begin_publishing_owner_v1(uuid,text,text,text,bytea,text,jsonb),
             pipeline.confirm_publishing_owner_v1(uuid,text,uuid,bytea) TO {publishing_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_google_owner_authority_v2(uuid,text,bytea,text,bytea,text),
             pipeline.begin_google_owner_v2(uuid,text,text,text,bytea,text,bytea,jsonb,text),
             pipeline.confirm_google_owner_v2(uuid,text,uuid,bytea,text) TO {google_writer};
         GRANT EXECUTE ON FUNCTION pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea),
              pipeline.begin_web_crawl_effect_v2(uuid,text,text,text,text,text,bytea,bytea,boolean),
              pipeline.read_web_crawl_checkpoint_v2(uuid,text,text,text,bytea,bytea),
              pipeline.confirm_web_owner_effect_v1(text,uuid,bytea) TO {probe_writer};
         GRANT EXECUTE ON FUNCTION pipeline.admit_dataforseo_installed_v1(uuid,text,bytea,text,bytea,bigint,bytea,text),
              pipeline.begin_dataforseo_paid_owner_v2(uuid,bytea,text,bigint),
              pipeline.record_dataforseo_paid_task_v2(uuid,bytea,text,text,bytea,bigint),
              pipeline.read_dataforseo_paid_evidence_v2(uuid,bytea,text),
              pipeline.confirm_dataforseo_paid_owner_v2(uuid,bytea,text,text,bytea,bytea,bytea,bigint) TO {paid_worker};
         GRANT EXECUTE ON FUNCTION pipeline.persist_monitoring_observations_v2(uuid,text,bytea,bytea,text,text) TO {monitoring_writer};
         GRANT EXECUTE ON FUNCTION pipeline.query_monitoring_observations_v2(uuid,text,bytea,bytea,text,text),
            pipeline.project_monitoring_dataforseo_v1(uuid,text,bytea,bytea,text),
            pipeline.project_monitoring_dataforseo_fresh_v1(uuid,text,bytea,bytea,bytea,text),
            pipeline.resolve_monitoring_revision_v1(uuid,text,bytea,bytea,text) TO {monitoring_reader};
         GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(uuid,text,text,bytea) TO {policy_start};
         GRANT EXECUTE ON FUNCTION pipeline.verify_site_architect_local_start_v1(uuid,text,text,bytea) TO {policy_start};"
    ))).execute(&pg.pool).await.unwrap();
    let pool_for = |role: &str| {
        sqlx::PgPool::connect_lazy(&pg.database_url.replacen(
            "postgres://postgres:postgres_password@",
            &format!("postgres://{role}:{password}@"),
            1,
        )).unwrap()
    };
    let business_pg = pool_for(business);
    let governance_pg = pool_for(governance);
    let writer_pg = pool_for(writer);
    let approval_pg = pool_for(approval);
    let issuer_pg = pool_for(issuer);
    let start_pg = pool_for(reserver);
    let policy_start_pg = pool_for(policy_start);

    sqlx::raw_sql(r###"
        INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code)
            VALUES ('native-cms-context','ZZ','tourist','BY');
        INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
            VALUES ('native-cms-context','native-cms-tenant');
        INSERT INTO site.site_scopes(scope_signature,locale,context_key)
            VALUES ('native-cms-scope','en','native-cms-context');
        INSERT INTO site.page_blueprints(blueprint_key,page_type_key,dominant_intent)
            VALUES ('native-cms-blueprint','country_hub_page','informational');
        INSERT INTO site.page_nodes(page_node_key,scope_signature,blueprint_key,page_type_key,
            dominant_intent,canonical_slug,canonical_url_path,lifecycle_state)
            VALUES ('native-cms-page','native-cms-scope','native-cms-blueprint',
                'country_hub_page','informational','review','/review/','published');
        INSERT INTO site.page_briefs(page_brief_key,page_node_key,blueprint_key,title,meta_description,status,required_sections)
            VALUES ('native-cms-brief','native-cms-page','native-cms-blueprint','Review','Terms','ready','["overview"]');
        INSERT INTO site.page_drafts(page_draft_key,page_node_key,page_brief_key,draft_revision,
            body_markdown,truth_snapshot_ref,qa_verdict,traceability_manifest)
            VALUES ('native-cms-old','native-cms-page','native-cms-brief',1,'Old','truth-old','publish_ready','{}'),
                   ('native-cms-draft','native-cms-page','native-cms-brief',2,E'# Review\n\n## Coverage\n\nCurrent\n','truth-2','publish_ready','{}');
        INSERT INTO site.cms_page_revisions(revision_id,page_node_key,page_draft_key,page_brief_key,
            title,meta_description,h1,blueprint_key,revision_status,body_payload,traceability_manifest)
            VALUES ('native-cms-live','native-cms-page','native-cms-old','native-cms-brief',
                'Old','','Old','native-cms-blueprint','published','{"markdown":"Old"}','{}');
        INSERT INTO site.cms_pages(page_node_key,scope_signature,canonical_url_path,locale_code,
            page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status,published_at)
            VALUES ('native-cms-page','native-cms-scope','/review/','en','country_hub_page',
                'informational','native-cms-document','native-cms-live','published',now());
    "###).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
        (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds,
            dataforseo_max_run_cost_usd_micros,dataforseo_max_day_cost_usd_micros)
        VALUES($1::name,$2,$3,'ci-cms-editor',1,ARRAY['postgres.monitoring.persist','postgres.monitoring.query','postgres.monitoring.project_dataforseo',
            'monitoring.availability.probe',
            'google.search_console.performance.read','google.search_console.url_inspection.read',
            'google.search_console.sitemaps.read','google.search_console.sitemap.submit',
            'google.analytics_data.report.read','google.pagespeed.audit','google.crux.metrics.read',
            'dataforseo.google_organic.paid_task_post','dataforseo.keyword_ideas.paid_task_post',
            'dataforseo.keyword_metrics.paid_task_post','dataforseo.competitor_domains.paid_task_post',
            'dataforseo.backlinks_summary.paid_task_post'],524288,4,600,10000,15000)")
        .bind(policy_start).bind(context).bind(tenant).execute(&pg.pool).await.unwrap();
    // SQL-only exact Start/Child fixture for the paid budget boundary.
    // No Temporal provider child or provider POST is executed here.
    let (archived_run,archived_dispatch,archived_hash,archived_time)={
        use serde_json::{json,Value};
        struct PaidNode {
            child_run:String,
            child:Vec<u8>,
            command:Vec<u8>,
            dispatch:String,
            cap:i64,
        }
        let build=|kinds:&[(usize,i64)]| {
            let run=Uuid::new_v4();
            let parent_run=Uuid::new_v4().to_string();
            let scope=json!({"tenant_id":tenant,"run_id":run.to_string()});
            let plan_hash=owner_content_hash(run.as_bytes());
            let mut effects=BTreeSet::new();
            let mut nodes=Vec::new();
            let mut sources=serde_json::Map::new();
            let mut commands=serde_json::Map::new();
            let mut children=Vec::new();
            for (index,(kind,cap)) in kinds.iter().copied().enumerate() {
                let (operation,effect,port,schema)=match kind {
                    0=>("dataforseo.google_organic.search","dataforseo.google_organic.paid_task_post","query","dataforseo.google_organic.query"),
                    1=>("dataforseo.keyword_ideas.discover","dataforseo.keyword_ideas.paid_task_post","input","dataforseo.keyword_ideas.request"),
                    _=>("dataforseo.keyword_metrics.query","dataforseo.keyword_metrics.paid_task_post","input","dataforseo.keyword_metrics.request"),
                };
                let cmd=if kind==0 {
                    json!({"schema_revision":2,"scope":scope,"keyword":"fixture kitchen",
                        "location_code":2840,"language_code":"en","depth":10,"target":{"device":"mobile","os":"android"},"max_cost_usd_micros":cap})
                } else {
                    let mut request=json!({"schema_revision":1,"target":{"scope":scope,
                        "location_code":2840,"language_code":"en","search_partners":false,
                        "period":{"from":{"year":2026,"month":10},"through":{"year":2026,"month":10}},
                        "max_cost_usd_micros":cap}});
                    request[if kind==1 {"seed_keywords"} else {"keywords"}]=json!(["fixture kitchen"]);
                    request
                };
                let command=serde_json::to_vec(&cmd).unwrap();
                let instance=format!("paid{index}");
                let artifact=format!("query{index}");
                let revision=if kind==0 {2} else {1};
                let op=json!({"id":operation,"revision":revision});
                let binding=json!({"source":"external","artifact":artifact});
                let source=json!({"schema":{"id":schema,"revision":revision},"scope":scope,
                    "provenance":"sql-only-budget-fixture","payload":command});
                let dispatch=owner_content_hash(format!("{run}/{index}").as_bytes());
                let child=json!({"schema_revision":1,
                    "parent":{"workflow_id":operation_dag_parent_workflow_id_v2(&run.to_string()),"run_id":parent_run},
                    "checked_dispatch":{"plan_hash":plan_hash,"scope":scope,"instance":instance,
                        "operation":op,"owner":"dataforseo","effects":[effect],"idempotency":"at_most_once",
                        "input_hash":owner_content_hash(&command),"execution_key":dispatch},
                    "command_bytes":command,
                    "bound_inputs":{(port):{"artifact_id":artifact,"source":binding,"artifact":source,"produced_evidence":null}}});
                nodes.push(json!({"instance":instance,"operation":op,"inputs":{(port):binding},
                    "permitted_effects":[effect]}));
                sources.insert(artifact,source);
                commands.insert(instance,json!({"operation":op,"owner":"dataforseo","command_bytes":command}));
                effects.insert(effect);
                children.push(PaidNode{child_run:Uuid::new_v4().to_string(),
                    child:serde_json::to_vec(&child).unwrap(),command,dispatch,cap});
            }
            let parent=json!({"schema_revision":6,"plan":{"scope":scope,"hash":plan_hash,
                "allowed_effects":effects,"nodes":nodes},"admitted":sources,"owner_commands":commands});
            (run,parent_run,serde_json::to_vec(&parent).unwrap(),children)
        };
        let pool=pool_for(paid_worker);
        let authorize=async |run:Uuid,parent:&[u8]| {
            sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run).bind(context).bind("ci-cms-editor").bind(parent)
                .fetch_one(&policy_start_pg).await.unwrap()
        };
        let admit=async |run:Uuid,parent_run:&str,parent:&[u8],node:&PaidNode| {
            sqlx::query_scalar::<_,Uuid>("SELECT pipeline.admit_dataforseo_installed_v1($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(run).bind(parent_run).bind(parent).bind(&node.child_run).bind(&node.child)
                .bind(7_i64).bind(&node.command).bind(owner_content_hash(&node.command)).fetch_one(&pool).await
        };
        let begin=async |id:Uuid,node:&PaidNode| {
            sqlx::query_scalar::<_,String>("SELECT pipeline.begin_dataforseo_paid_owner_v2($1,$2,$3,$4)")
                .bind(id).bind(&node.command).bind(&node.dispatch).bind(node.cap).fetch_one(&pool).await
        };
        let (run,parent_run,parent,nodes)=build(&[(0,6000),(1,6000),(2,4000)]);
        assert!(admit(run,&parent_run,&parent,&nodes[0]).await.is_err(),"no exact Start");
        assert!(authorize(run,&parent).await);
        let first=admit(run,&parent_run,&parent,&nodes[0]).await.unwrap();
        let second=admit(run,&parent_run,&parent,&nodes[1]).await.unwrap();
        let third=admit(run,&parent_run,&parent,&nodes[2]).await.unwrap();
        assert_eq!(admit(run,&parent_run,&parent,&nodes[0]).await.unwrap(),first);
        let mut wrong:Value=serde_json::from_slice(&nodes[0].child).unwrap();
        wrong["command_bytes"]=json!([123,125]);
        assert!(sqlx::query_scalar::<_,Uuid>("SELECT pipeline.admit_dataforseo_installed_v1($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(run).bind(&parent_run).bind(&parent).bind(&nodes[0].child_run)
            .bind(serde_json::to_vec(&wrong).unwrap()).bind(7_i64).bind(&nodes[0].command)
            .bind(owner_content_hash(&nodes[0].command)).fetch_one(&pool).await.is_err());
        assert_eq!(begin(first,&nodes[0]).await.unwrap(),"started");
        assert_eq!(begin(first,&nodes[0]).await.unwrap(),"uncertain");
        let denied=begin(second,&nodes[1]).await.unwrap_err();
        assert_eq!(denied.as_database_error().and_then(|e|e.code()).as_deref(),Some("AV006"));
        assert_eq!(begin(third,&nodes[2]).await.unwrap(),"started");
        let (run2,parent_run2,parent2,nodes2)=build(&[(1,5000)]);
        assert!(authorize(run2,&parent2).await);
        let fourth=admit(run2,&parent_run2,&parent2,&nodes2[0]).await.unwrap();
        assert_eq!(begin(fourth,&nodes2[0]).await.unwrap(),"started");
        let (run3,parent_run3,parent3,nodes3)=build(&[(2,1)]);
        assert!(authorize(run3,&parent3).await);
        let denied=admit(run3,&parent_run3,&parent3,&nodes3[0]).await.unwrap_err();
        assert_eq!(denied.as_database_error().and_then(|e|e.code()).as_deref(),Some("AV006"));
        let counts:(i64,i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE grant_request_id IS NULL),
                (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2),
                (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id IN ($1,$2,$3))")
            .bind(run).bind(run2).bind(run3).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(counts,(4,3,0));
        assert!(sqlx::query_scalar::<_,Uuid>("SELECT pipeline.admit_dataforseo_installed_v1($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(run).bind(&parent_run).bind(&parent).bind(&nodes[0].child_run).bind(&nodes[0].child)
            .bind(7_i64).bind(&nodes[0].command).bind(owner_content_hash(&nodes[0].command))
            .fetch_one(&policy_start_pg).await.is_err());
        eprintln!("CI_PG_DATAFORSEO_INSTALLED_BUDGET=PASS sql_fixture all_three_operations no_grants run_day_caps exact_history unknown_not_reposted");
        // Complete the already reserved SERP attempt using synthetic provider
        // bytes via the existing restricted owner functions. Keep its full
        // admitted cost so the later budget-denial scenarios are unchanged.
        let node=&nodes[0];
        let task="monitoring-archive-fixture";
        let post_raw=serde_json::to_vec(&json!({"status_code":20000,"tasks":[{"status_code":20100,"id":task,"cost":0.006}]})).unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.record_dataforseo_paid_task_v2($1,$2,$3,$4,$5,$6)")
            .bind(first).bind(&node.command).bind(&node.dispatch).bind(task).bind(&post_raw).bind(node.cap)
            .fetch_one(&pool).await.unwrap());
        let raw=serde_json::to_vec(&json!({"status_code":20000,"tasks":[{"status_code":20000,"id":task,"cost":0.0,
            "data":{"keyword":"fixture kitchen","language_code":"en","location_code":2840,"depth":10,"device":"mobile","os":"android"},
            "result":[{"items":[{"type":"organic","rank_group":2,"rank_absolute":3,"title":"Fixture","url":"https://example.org/","description":"Discovery only"}]}]}]})).unwrap();
        let hash=owner_content_hash(&raw);
        let typed=serde_json::to_vec(&json!({"schema_revision":2,"target":{"device":"mobile","os":"android"},
            "source_status":"serp_discovery_only","provider_task_id":task,"provider_response_hash":hash,
            "input_hash":owner_content_hash(&node.command),"provider_reported_cost_usd_micros":node.cap,
            "organic_results":[{"rank":2,"title":"Fixture","source_url":"https://example.org/","domain_norm":"example.org","snippet":"Discovery only"}]})).unwrap();
        let receipt=serde_json::to_vec(&json!({"dispatch_execution_key":node.dispatch,
            "outputs":{"organic_serp":{"schema":{"id":"dataforseo.google_organic.discovery","revision":2},
                "scope":{"tenant_id":tenant,"run_id":run},"provenance":"ci-sql-only-archived-serp","payload":typed}},
            "receipt_bytes":typed})).unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.confirm_dataforseo_paid_owner_v2($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(first).bind(&node.command).bind(&node.dispatch).bind(task).bind(&raw).bind(&typed).bind(&receipt).bind(node.cap)
            .fetch_one(&pool).await.unwrap());
        let time:i64=sqlx::query_scalar("SELECT floor(extract(epoch FROM committed_at))::bigint FROM pipeline.dataforseo_paid_owner_receipts_v2 WHERE admission_id=$1")
            .bind(first).fetch_one(&pg.pool).await.unwrap();
        (run,node.dispatch.clone(),hash,time)
    };
    // Real normalized wire DTO; still a private SQL transaction test.
    let draft: EditorialDraftInputV1 = serde_json::from_slice(
        br###"{"page_node_key":"native-cms-page","draft_key":"native-cms-draft","title":"Review","meta_description":"Terms","draft":{"body_markdown":"# Review\n\n## Coverage\n\nCurrent\n","locale":"en","truth_snapshot_ref":"truth-2","schema_markup_json":"{\"@type\":\"Article\"}","sections":[{"role":"overview","heading":"Coverage","body_markdown":"Current","support_refs":[],"required":true}],"expected_required_sections":["overview"],"blocks":[{"role":"overview","block_type":"prose","heading":"Coverage","markdown":"Current","support_refs":[],"required":true}],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"###,
    ).unwrap();
    let normalized = NormalizeEditorialDraft::evaluate(&draft).unwrap();

    let assessment:EditorialPageAdmissibilityOutputV1=serde_json::from_value(serde_json::json!({
        "page_node_key":"native-cms-page","revision_id":"native-cms-revision",
        "status":"conditionally_eligible","evidence_basis":"caller_supplied","issues":[]
    })).unwrap();
    // The CMS test starts with independently materialized, complete
    // canonical data; it does not pretend to run a paid ED-02 provider.
    sqlx::query("UPDATE site.page_drafts SET normalized_editorial_revision=$1,qa_blockers=$2,
        traceability_manifest=$3 WHERE page_draft_key='native-cms-draft'")
        .bind(serde_json::to_value(&normalized).unwrap())
        .bind(serde_json::json!({"blocking_reasons":[],"blockers":[],"required_next_action":"request_human_review"}))
        .bind(serde_json::json!({"content_blocks":[{"section_role":"overview","block_type":"prose","heading":"Coverage","markdown":"Current","support_refs":[],"required":true}],"claim_ledger":[],"traceability_entries":[],"schema_markup_json":"{\"@type\":\"Article\"}","faq_json":"[]","llm_provider_key":"manual"}))
        .execute(&pg.pool).await.unwrap();
    let revision_bytes=serde_json::to_vec(&normalized).unwrap();
    let candidate_hash=cms_revision_hash(&normalized).unwrap();
    let document_id=editorial_core::cms_review_contracts::cms_document_id("native-cms-page");
    let limits = serde_json::to_string(&operation_protocol::OneStepResourceLimitsV1 {
        max_admitted_source_bytes: 524288,
        max_effect_dispatches: 1,
        max_provider_requests: 0,
        currency_code: "USD".into(),
        max_charge_minor_units: 0,
    }).unwrap();
    for (query,role) in [
        ("INSERT INTO pipeline.operation_dag_one_step_principal_policies_v1
          (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
          VALUES ($1::name,$2,$3,'ci-cms-editor','cms-reviewer-v1',$4::jsonb)",approval),
        ("INSERT INTO pipeline.operation_dag_one_step_start_principals_v1
          (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
          VALUES ($1::name,$2,$3,'ci-cms-editor','cms-reviewer-v1',$4::jsonb)",reserver),
    ] {
        sqlx::query(query).bind(role).bind(context).bind(tenant).bind(&limits)
            .execute(&pg.pool).await.unwrap();
    }
    let marker=Uuid::new_v4().simple().to_string();
    let writer_url=pg.database_url.replacen(
        "postgres://postgres:postgres_password@",
        &format!("postgres://{writer}:{password}@"),1,
    );
    struct Files {catalog:PathBuf,dsn:PathBuf,source:PathBuf,history:PathBuf,publishing_dsn:PathBuf,monitoring_writer_dsn:PathBuf,monitoring_reader_dsn:PathBuf,policy_dsn:PathBuf,paid_dsn:PathBuf,release_root:PathBuf}
    impl Drop for Files {
        fn drop(&mut self) {
            let _=Command::new("sudo").args(["rm","-f","--"]).arg(&self.catalog).status();
            for path in [&self.dsn,&self.source,&self.history,&self.publishing_dsn,&self.monitoring_writer_dsn,&self.monitoring_reader_dsn,&self.policy_dsn,&self.paid_dsn] { let _=fs::remove_file(path); }
            let _=fs::remove_dir_all(&self.release_root);
        }
    }
    let files=Files {
        catalog:PathBuf::from(format!("/etc/alegria/ci-cms-review-{marker}.json")),
        dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-cms-review-{marker}.dsn")),
        source:env::temp_dir().join(format!("ci-cms-review-{marker}.json")),
        history:env::temp_dir().join(format!("ci-cms-review-{marker}.history")),
        publishing_dsn:env::var_os("HOME").map(PathBuf::from).unwrap().join(format!(".ci-publishing-{marker}.dsn")),
        monitoring_writer_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-monitoring-write-{marker}.dsn")),
        monitoring_reader_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-monitoring-read-{marker}.dsn")),
        policy_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-monitoring-policy-{marker}.dsn")),
        paid_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-dataforseo-paid-{marker}.dsn")),
        release_root:env::temp_dir().join(format!("ci-publishing-{marker}")),
    };
    fs::create_dir(&files.release_root).unwrap();
    fs::write(&files.source,serde_json::to_vec(&combined).unwrap()).unwrap();
    assert!(Command::new("sudo").args(["install","-o","root","-g","root","-m","0644"])
        .arg(&files.source).arg(&files.catalog).status().unwrap().success());
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&files.dsn).unwrap().write_all(writer_url.as_bytes()).unwrap();
    let publishing_url=pg.database_url.replacen(
        "postgres://postgres:postgres_password@",
        &format!("postgres://{publishing_writer}:{password}@"),1,
    );
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&files.publishing_dsn).unwrap().write_all(publishing_url.as_bytes()).unwrap();
    for (role,file) in [(monitoring_writer,&files.monitoring_writer_dsn),(monitoring_reader,&files.monitoring_reader_dsn),(policy_start,&files.policy_dsn),(paid_worker,&files.paid_dsn)] {
        let url=pg.database_url.replacen("postgres://postgres:postgres_password@",
            &format!("postgres://{role}:{password}@"),1);
        fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
            .open(file).unwrap().write_all(url.as_bytes()).unwrap();
    }
    let (effect_pool,effect_url)=pg_v3_unprivileged_effect_identity_for_tenant(&pg,tenant).await;
    let effect_role:String=sqlx::query_scalar("SELECT session_user::text").fetch_one(&effect_pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb) TO {effect_role};"
    ))).execute(&pg.pool).await.unwrap();
    let temporal=TemporalHarness::start().await.unwrap();
    let _parent=ChildGuard {child:Command::new(&parent_bin)
        .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION","true")
        .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE",OPERATION_DAG_PARENT_QUEUE_V2)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let _seo=ChildGuard {child:Command::new(&seo_bin)
        .env("ALEGRIA_ENABLE_SEO_STEPS_PURE_OWNER_V1","true")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let _owner=ChildGuard {child:Command::new(&worker_bin)
        .env("ALEGRIA_ENABLE_PG_EFFECT_V3","true").env("ALEGRIA_ENABLE_PG_OWNER_V1","true")
        .env("PG_EFFECT_WORKER_DATABASE_URL",&effect_url)
        .env("PG_CMS_REVIEW_DATABASE_URL_FILE",&files.dsn)
        .env("PG_MONITORING_WRITER_DATABASE_URL_FILE",&files.monitoring_writer_dsn)
        .env("PG_MONITORING_READER_DATABASE_URL_FILE",&files.monitoring_reader_dsn)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    // Positive non-public effects and negative delivery/readback/rollback
    // Starts use the exact production binary. No external provider secrets,
    // test mode or alternate delivery script is permitted in this fixture.
    let publishing_worker=|owner:&str| ChildGuard {child:Command::new(&publishing_bin)
        .args(["--publishing-owner",owner])
        .env("ALEGRIA_ENABLE_PUBLISHING_OWNER_V1","true")
        .env("PUBLISHING_AUTHORITY_DATABASE_URL_FILE",&files.publishing_dsn)
        .env("DATABASE_URL",&pg.database_url)
        .env("SEO_STATIC_RELEASE_ROOT",&files.release_root)
        .env("SEO_STATIC_BASE_URL","https://staging.alegria.by")
        .env("SEO_STATIC_OUTPUT_DIR",files.release_root.join("public"))
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env_remove("SEO_STATIC_DEPLOY_SCRIPT")
        .env_remove("SEO_STATIC_PUBLISH_BACKEND")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE",&temporal.namespace).spawn().unwrap()};
    let _publication=publishing_worker("publication_runtime");
    let google_url=pg.database_url.replacen("postgres://postgres:postgres_password@",
        &format!("postgres://{google_writer}:{password}@"),1);
    // Real release binary; all Google credentials are explicitly absent.
    let _google=ChildGuard {child:Command::new(&google_bin)
        .env("ALEGRIA_ENABLE_GOOGLE_OWNER_V1","true")
        .env("GOOGLE_OWNER_DATABASE_URL",&google_url)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").env_remove("GSC_ACCESS_TOKEN").env_remove("GSC_WRITE_ACCESS_TOKEN")
        .env_remove("GA4_ACCESS_TOKEN").env_remove("PAGESPEED_API_KEY").env_remove("CRUX_API_KEY")
        .env_remove("GOOGLE_CLIENT_ID").env_remove("GOOGLE_CLIENT_SECRET").env_remove("GOOGLE_REFRESH_TOKEN")
        .spawn().unwrap()};
    // Production worker, deliberately no tariff or credentials.
    let _paid=ChildGuard {child:Command::new(&paid_bin)
        .env("ALEGRIA_ENABLE_DATAFORSEO_PAID_OWNER_V2","true")
        .env_remove("ALEGRIA_ENABLE_DATAFORSEO_STUB_OWNER_V1")
        .env_remove("ALEGRIA_DATAFORSEO_LOCAL_LEGACY_ACCEPTANCE")
        .env("DATAFORSEO_OWNER_DATABASE_URL_FILE",&files.paid_dsn)
        .env("DATAFORSEO_OWNER_TENANT_ID",tenant)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATAFORSEO_AUTHORIZATION")
        .env_remove("DATABASE_URL").env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE")
        .env_remove("DATAFORSEO_PAID_STANDARD_PAGE_CEILING_USD_MICROS")
        .spawn().unwrap()};
    let client=connect_client(&temporal.temporal_url,format!("ci-cms-review-{marker}"),&temporal.namespace)
        .await.unwrap();


    let mut request:Option<CmsReviewRequestV1>=None;
    let mut decision:Option<CmsDecisionReceiptV1>=None;
    // The Astro site-plan owner E2E now covers signed preparation,
    // admission, delivery refusal and exact finalization. Here retain
    // independent CMS review and public browser checks.
    // A real loopback listener must see no connection attempt, including from
    // CSS, image, iframe, speculative preconnect or page script. No external
    // website and no arbitrary sleep are needed for this fixture.
    let browser_network_sentinel=std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    browser_network_sentinel.set_nonblocking(true).unwrap();
    let forbidden_origin=format!("http://{}",browser_network_sentinel.local_addr().unwrap());
    let browser_html=format!(r#"<!doctype html><html lang="en"><head><link rel="preconnect" href="{forbidden_origin}"><style>@import url('{forbidden_origin}/style');body{{margin:0}}main{{width:600px}}</style></head><body><main>Wide</main><img src="{forbidden_origin}/image"><iframe src="{forbidden_origin}/frame"></iframe><script>fetch('{forbidden_origin}/script');document.body.innerHTML='should not run'</script></body></html>"#);
    let browser_hash=owner_content_hash(browser_html.as_bytes());
    let browser_input=BrowserObserveRequestV1{source:BrowserObserveSourceV1::OfflineSnapshot{url:"https://example.test/guide".into(),content_hash:browser_hash.clone(),html:browser_html},viewport_width_css_px:360,viewport_height_css_px:800};
    let live_input=BrowserObserveRequestV1{source:BrowserObserveSourceV1::LiveStaticPage{request:WebFetchRequestV1{tenant_id:tenant.into(),source_url:"https://www.example.com/guide".into(),allowed_hosts:BTreeSet::from(["www.example.com".into()]),max_response_bytes:4096,max_redirects:1,timeout_seconds:10}},viewport_width_css_px:360,viewport_height_css_px:800};
    // The existing public Web acceptance also uses example.org. No arbitrary
    // external host, credentials or effectful request is accepted here.
    let public_browser=env::var("ALEGRIA_CI_PUBLIC_BROWSER_ACCEPTANCE").as_deref()==Ok("true");
    let public_browser_input=BrowserObserveRequestV1{source:BrowserObserveSourceV1::LiveStaticPage{request:WebFetchRequestV1{tenant_id:tenant.into(),source_url:"https://example.org/".into(),allowed_hosts:BTreeSet::from(["example.org".into()]),max_response_bytes:65536,max_redirects:1,timeout_seconds:15}},viewport_width_css_px:360,viewport_height_css_px:800};
    let dynamic_html=format!(r#"<!doctype html><style>body{{margin:0}}</style><main>Measured</main><img src="{forbidden_origin}/dynamic"><script>document.querySelector('main').style.width='731px';document.querySelectorAll=()=>({{length:999}});console.error('fixture error')</script>"#);
    let dynamic_hash=owner_content_hash(dynamic_html.as_bytes());
    let dynamic_input=BrowserObserveRequestV1{source:BrowserObserveSourceV1::OfflineDynamicSnapshot{url:"https://example.test/guide".into(),content_hash:dynamic_hash.clone(),html:dynamic_html},viewport_width_css_px:360,viewport_height_css_px:800};
    let BrowserObserveSourceV1::LiveStaticPage{request:public_request}=&public_browser_input.source else {unreachable!()};
    // Cover the desktop dynamic path separately from the mobile static path.
    let public_dynamic_input=BrowserObserveRequestV1{source:BrowserObserveSourceV1::LiveDynamicPage{request:public_request.clone()},viewport_width_css_px:1280,viewport_height_css_px:800};
    let BrowserObserveSourceV1::LiveStaticPage{request:denied_request}=&live_input.source else {unreachable!()};
    let denied_dynamic_input=BrowserObserveRequestV1{source:BrowserObserveSourceV1::LiveDynamicPage{request:denied_request.clone()},viewport_width_css_px:360,viewport_height_css_px:800};
    let property=serde_json::json!({"kind":"domain","domain":"example.org"});
    let dates=serde_json::json!({"start_date":"2026-10-01","end_date":"2026-10-28"});
    let target=serde_json::json!({"kind":"origin","origin":"https://example.org"});
    let google_cases=[
        ("google.search_console.performance.query",property.clone(),serde_json::json!({
            "property":property,"dates":dates,"search_type":"web","dimensions":["query"],
            "filters":[],"aggregation":"auto","data_state":"final","start_row":0,"row_limit":10
        })),
        ("google.search_console.url_inspection.inspect",property.clone(),serde_json::json!({
            "property":property,"inspection_url":"https://example.org/page","language_code":null
        })),
        ("google.search_console.sitemaps.list",property.clone(),serde_json::json!({
            "property":property,"sitemap_index":null
        })),
        ("google.search_console.sitemap.submit",property.clone(),serde_json::json!({
            "property":property,"sitemap_url":"https://example.org/sitemap.xml"
        })),
        ("google.analytics_data.report.query",serde_json::json!("123"),serde_json::json!({
            "property_id":"123","dates":dates,"dimensions":["date"],"metrics":["sessions"],
            "offset":0,"limit":10
        })),
        ("google.pagespeed.audit",serde_json::json!("https://example.org/"),serde_json::json!({
            "url":"https://example.org/","strategy":"mobile","categories":["performance"],"locale":null
        })),
        ("google.crux.metrics.query",target.clone(),serde_json::json!({
            "target":target,"form_factor":null,"metrics":["largest_contentful_paint"]
        })),
    ];
    // SQL-only upstream fixture with an independently scoped Web owner permit.
    // The following native monitoring children do not claim a live HTTPS probe.
    let probe_contract=web_fetch_contracts::availability::ObserveAvailabilityV1::contract();
    let mut probe_catalog=ContractCatalog::default();
    probe_catalog.register_contract(probe_contract.clone()).unwrap();
    let web_fixture=async |http_status:Option<u16>,status:&str,elapsed:u64,observed:i64| {
        let probe_run=Uuid::new_v4();
        let probe_scope=RunScope{tenant_id:tenant.into(),run_id:probe_run.to_string()};
         let probe_parent_run=Uuid::new_v4().to_string();
        let probe_child_run=Uuid::new_v4().to_string();
        let probe_dispatch=owner_content_hash(probe_child_run.as_bytes());
        let probe_request=serde_json::json!({"probe":{
            "tenant_id":tenant,"source_url":"https://example.org/",
            "allowed_hosts":["example.org"],"max_response_bytes":4096,
            "max_redirects":1,"timeout_seconds":5
        }});
        let probe_bytes=serde_json::to_vec(&probe_request).unwrap();
        let probe_input_schema=probe_contract.inputs[&PortId::from("input")].clone();
        let probe_plan=ExecutionPlan{
            schema_revision:PLAN_SCHEMA_REVISION,scope:probe_scope.clone(),
            allowed_effects:probe_contract.effects.clone(),
            external_artifacts:BTreeMap::from([("probe".into(),ExternalArtifact{
                schema:probe_input_schema.clone(),scope:probe_scope.clone(),provenance:"sql-fixture".into()
            })]),pinned_contracts:Vec::new(),
            nodes:vec![OperationNode{
                instance:"probe".into(),operation:probe_contract.reference.clone(),
                inputs:BTreeMap::from([("input".into(),ArtifactBinding::External{artifact:"probe".into()})]),
                outputs:BTreeMap::from([("output".into(),"observation".into())]),
                after:BTreeSet::new(),permitted_effects:probe_contract.effects.clone()
            }],hash:PlanHash(String::new()),
        }.seal(&probe_catalog).unwrap();
        let probe_start=OperationDagRunV6{
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            admitted:BTreeMap::from([("probe".into(),AdmittedArtifactV1{
                schema:probe_input_schema,scope:probe_scope,provenance:"sql-fixture".into(),payload:probe_bytes.clone()
            })]),
            owner_commands:BTreeMap::from([("probe".into(),OwnerCommandWireV1{
                operation:probe_contract.reference.clone(),owner:probe_contract.owner.clone(),
                contract_hash:probe_contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec()
            })]),pinned_routes:Vec::new(),plan:probe_plan,
        };
        let probe_start_bytes=serde_json::to_vec(&probe_start).unwrap();
        let probe_pool=pool_for(probe_writer);
        let begin_probe=||sqlx::query_as::<_,(String,Option<Uuid>,Option<String>)>(
            "SELECT state,send_permit,result_hash FROM pipeline.begin_web_owner_effect_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(probe_run).bind("probe").bind(tenant).bind(probe_contract.reference.id.as_str())
            .bind(&probe_parent_run).bind(&probe_child_run).bind(&probe_dispatch).bind(&probe_start_bytes).bind(&probe_bytes);
        assert!(begin_probe().fetch_one(&probe_pool).await.is_err(),"unadmitted probe");
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(probe_run).bind(context).bind("ci-cms-editor").bind(&probe_start_bytes)
            .fetch_one(&policy_start_pg).await.unwrap());
        if http_status.is_some() {
            assert!(begin_probe().fetch_one(&probe_pool).await.is_err(),"missing site egress policy");
            assert!(sqlx::query("INSERT INTO pipeline.web_owner_policies_v1
                (role_name,tenant_id,operation_id,allowed_hosts,max_response_bytes,max_redirects,timeout_seconds,
                 max_pages,max_depth,max_total_bytes,max_total_seconds,expires_at)
                VALUES($1::name,$2,'monitoring.availability.observe',ARRAY['example.org'],4096,1,5,1,0,4096,10,
                 clock_timestamp()+interval '10 minutes')")
                .bind(probe_writer).bind(tenant).execute(&pg.pool).await.is_err(),"unscoped policy denied");
            sqlx::query("INSERT INTO pipeline.web_owner_policies_v1
                (role_name,tenant_id,context_key,operation_id,allowed_hosts,max_response_bytes,max_redirects,timeout_seconds,
                 max_pages,max_depth,max_total_bytes,max_total_seconds,expires_at)
                VALUES($1::name,$2,$3,'monitoring.availability.observe',ARRAY['example.org'],4096,1,5,1,0,4096,10,
                 clock_timestamp()+interval '10 minutes')")
                .bind(probe_writer).bind(tenant).bind(context).execute(&pg.pool).await.unwrap();
        }
        let (state,permit,_)=begin_probe().fetch_one(&probe_pool).await.unwrap();
        assert_eq!(state,"started");
        let probe_permit=permit.unwrap();
        assert_eq!(begin_probe().fetch_one(&probe_pool).await.unwrap(),("uncertain".into(),None,None));
        let probe_observation=serde_json::json!({"request":probe_request,"observed_at_utc_millis":observed,
            "final_url":"https://example.org/","http_status":http_status,"status":status,
            "elapsed_ms":elapsed,"redirects":[],"robots_proof_hashes":{"https://example.org/":"a".repeat(64)}});
        let typed_probe:web_fetch_contracts::availability::AvailabilityObservationV1=serde_json::from_value(probe_observation).unwrap();
        typed_probe.validate(&typed_probe.request).unwrap();
        let probe_sha:String=sqlx::query_scalar("SELECT pipeline.confirm_web_owner_effect_v1($1,$2,$3)")
            .bind(&probe_dispatch).bind(probe_permit).bind(serde_json::to_vec(&typed_probe).unwrap())
            .fetch_one(&probe_pool).await.unwrap();
        assert_eq!(begin_probe().fetch_one(&probe_pool).await.unwrap(),("confirmed".into(),None,Some(probe_sha.clone())));
        (probe_run,probe_dispatch,probe_sha)
    };
    let (probe_run,probe_dispatch,probe_sha)=web_fixture(Some(503),"http_non_success",125,100000).await;
    let (timeout_run,timeout_dispatch,timeout_sha)=web_fixture(None,"request_timed_out",5001,101000).await;
    eprintln!("CI_WEB_INSTALLED_POLICY_PROBE=PASS exact_start context_policy unscoped_denied at_most_once receipt_readback sql_fixture");
    let probe_locator=serde_json::json!({"kind":"http_probe","run_id":probe_run,
        "dispatch_key":probe_dispatch,"receipt_sha256":probe_sha});
    let verified_row=serde_json::json!({"sample":{"observed_at_utc_seconds":100,"value":0},
        "declared_source_reference":null,"provider_source":probe_locator});
    let basis_sql="SELECT pipeline.monitoring_measurement_basis_v1($1,$2,$3,$4,$5,$6)";
    assert!(sqlx::query_scalar::<_,String>(basis_sql)
        .bind(tenant).bind(context).bind("https://example.org/").bind("https_probe")
        .bind("http_probe_availability").bind(&verified_row)
        .fetch_one(&pool_for(monitoring_writer)).await.is_err());
    // Administrative SQL fixture verifies the private invariant independently.
    for (checked_tenant,checked_context,checked_url,time) in [
        ("foreign-tenant",context,"https://example.org/",100),
        (tenant,"foreign-context","https://example.org/",100),
        (tenant,context,"https://other.example/",100),
        (tenant,context,"https://example.org/",101),
    ] {
        let mut wrong=verified_row.clone();
        wrong["sample"]["observed_at_utc_seconds"]=serde_json::json!(time);
        assert!(sqlx::query_scalar::<_,String>(basis_sql)
            .bind(checked_tenant).bind(checked_context).bind(checked_url).bind("https_probe")
            .bind("http_probe_availability").bind(wrong).fetch_one(&pg.pool).await.is_err());
    }

    let timeout_row=serde_json::json!({"sample":{"observed_at_utc_seconds":101,"value":0},
        "declared_source_reference":null,"provider_source":{"kind":"http_probe","run_id":timeout_run,
            "dispatch_key":timeout_dispatch,"receipt_sha256":timeout_sha}});
    assert_eq!(sqlx::query_scalar::<_,String>(basis_sql)
        .bind(tenant).bind(context).bind("https://example.org/").bind("https_probe")
        .bind("http_probe_availability").bind(&timeout_row).fetch_one(&pg.pool).await.unwrap(),
        "confirmed_http_probe");
    assert!(sqlx::query_scalar::<_,String>(basis_sql)
        .bind(tenant).bind(context).bind("https://example.org/").bind("https_probe")
        .bind("http_probe_latency_ms").bind(&timeout_row).fetch_one(&pg.pool).await.is_err());
    let mut false_success=timeout_row;
    false_success["sample"]["value"]=serde_json::json!(1);
    assert!(sqlx::query_scalar::<_,String>(basis_sql)
        .bind(tenant).bind(context).bind("https://example.org/").bind("https_probe")
        .bind("http_probe_availability").bind(false_success).fetch_one(&pg.pool).await.is_err());
    eprintln!("CI_MONITORING_TIMEOUT_RECEIPT=PASS exact_permit confirmed_availability no_latency false_success_denied sql_fixture");

    // SQL-only upstream fixtures exercise the production ledger boundary,
    // not successful Google network calls or Temporal provider History.
    let google_receipt_fixture=async |fixture_contract:operation_protocol::OperationContract,request:&[u8],
        resource:serde_json::Value,raw:&[u8],observed_at:&str| {
        let fixture_command=GoogleCommand::decode(&fixture_contract.reference,request).unwrap();
        let fixture_input=fixture_command.canonical_input().unwrap();
        let fixture_run=Uuid::new_v4();
        let fixture_scope=RunScope{tenant_id:tenant.into(),run_id:fixture_run.to_string()};
        let fixture_parent=Uuid::new_v4().to_string();
        let fixture_child=Uuid::new_v4().to_string();
        let fixture_dispatch=owner_content_hash(fixture_child.as_bytes());
        let fixture_plan=ExecutionPlan{
            schema_revision:PLAN_SCHEMA_REVISION,scope:fixture_scope.clone(),
            allowed_effects:fixture_contract.effects.clone(),
            external_artifacts:BTreeMap::from([("request".into(),ExternalArtifact{
                schema:fixture_contract.inputs[&PortId::from("input")].clone(),scope:fixture_scope.clone(),provenance:"sql-fixture".into()
            })]),pinned_contracts:Vec::new(),
            nodes:vec![OperationNode{
                instance:"provider".into(),operation:fixture_contract.reference.clone(),
                inputs:BTreeMap::from([("input".into(),ArtifactBinding::External{artifact:"request".into()})]),
                outputs:BTreeMap::from([("output".into(),"observation".into())]),
                after:BTreeSet::new(),permitted_effects:fixture_contract.effects.clone()
            }],hash:PlanHash(String::new()),
        }.seal(&catalog).unwrap();
        let fixture_start=OperationDagRunV6{
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            admitted:BTreeMap::from([("request".into(),AdmittedArtifactV1{
                schema:fixture_contract.inputs[&PortId::from("input")].clone(),scope:fixture_scope.clone(),
                provenance:"sql-fixture".into(),payload:fixture_input.clone()
            })]),
            owner_commands:BTreeMap::from([("provider".into(),OwnerCommandWireV1{
                operation:fixture_contract.reference.clone(),owner:fixture_contract.owner.clone(),
                contract_hash:fixture_contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec()
            })]),pinned_routes:routes.trusted_snapshot_for([&fixture_contract.reference]).unwrap(),plan:fixture_plan,
        };
        let fixture_start_bytes=serde_json::to_vec(&fixture_start).unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(fixture_run).bind(context).bind("ci-cms-editor").bind(&fixture_start_bytes)
            .fetch_one(&policy_start_pg).await.unwrap());
        let fixture_policy:Uuid=sqlx::query_scalar("INSERT INTO pipeline.google_owner_policies_v1
            (role_name,tenant_id,context_key,operation_id,resource,max_response_bytes,timeout_seconds,expires_at)
            VALUES($1::name,$2,$3,$4,$5,65536,5,clock_timestamp()+interval '10 minutes')
            RETURNING policy_id").bind(google_writer).bind(tenant).bind(context)
            .bind(fixture_contract.reference.id.as_str()).bind(resource).fetch_one(&pg.pool).await.unwrap();
        let fixture_pool=pool_for(google_writer);
        let fixture_authority:serde_json::Value=sqlx::query_scalar("SELECT pipeline.read_google_owner_authority_v2($1,$2,$3,$4,$5,$6)")
            .bind(fixture_run).bind(&fixture_parent).bind(&fixture_start_bytes).bind(fixture_contract.reference.id.as_str())
            .bind(&fixture_input).bind("provider").fetch_one(&fixture_pool).await.unwrap();
        let begin=|| sqlx::query_as::<_,(Option<Uuid>,Option<Vec<u8>>,Option<String>)>(
            "SELECT send_permit,result_bytes,result_sha256 FROM pipeline.begin_google_owner_v2($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(fixture_run).bind(&fixture_parent).bind(&fixture_child).bind(&fixture_dispatch).bind(&fixture_start_bytes)
            .bind(fixture_contract.reference.id.as_str()).bind(&fixture_input).bind(&fixture_authority).bind("provider");
        let (permit,bytes,sha)=begin().fetch_one(&fixture_pool).await.unwrap();
        let fixture_permit=permit.expect("first Google ledger claim returns a permit");
        assert!(bytes.is_none() && sha.is_none());
        assert_eq!(begin().fetch_one(&fixture_pool).await.unwrap(),(None,None,None),
            "an unconfirmed claim is uncertain and cannot send again");
        let fixture_observation=google_contracts::response::decode_response(&fixture_contract.reference,&fixture_input,
            200,raw,observed_at,google_contracts::ProviderSourceV1::GoogleResponse).unwrap();
        let fixture_payload=fixture_observation.encode().unwrap();
        let fixture_hash=owner_content_hash(&fixture_payload);
        let fixture_evidence=fixture_observation.evidence();
        let fixture_receipt=serde_json::json!({"policy_id":fixture_policy,"dispatch_execution_key":fixture_dispatch,
            "input_hash":fixture_evidence.input_hash,"response_hash":fixture_evidence.response_hash,
            "output_hash":fixture_hash,"source":"google_response"});
        let fixture_result=operation_protocol::OwnerResultV1{
            dispatch_execution_key:fixture_dispatch.clone(),
            outputs:BTreeMap::from([("output".into(),AdmittedArtifactV1{
                schema:fixture_contract.outputs[&PortId::from("output")].clone(),scope:fixture_scope,
                provenance:format!("google.owner:{fixture_policy}"),payload:fixture_payload
            })]),
            receipt_bytes:serde_json::to_vec(&fixture_receipt).unwrap()
        };
        let expected=serde_json::to_vec(&fixture_result).unwrap();
        let confirm=|bytes:Vec<u8>| sqlx::query_scalar::<_,String>(
            "SELECT pipeline.confirm_google_owner_v2($1,$2,$3,$4,$5)")
            .bind(fixture_run).bind(&fixture_dispatch).bind(fixture_permit).bind(bytes).bind("provider");
        let fixture_sha=confirm(expected.clone()).fetch_one(&fixture_pool).await.unwrap();
        let (permit,bytes,sha)=begin().fetch_one(&fixture_pool).await.unwrap();
        assert_eq!(permit,None,"confirmed recovery must never issue another send permit");
        assert_eq!(sha.as_deref(),Some(fixture_sha.as_str()));
        let bytes=bytes.expect("the owner role reopens the durable receipt");
        assert_eq!(bytes,expected);
        let reopened:operation_protocol::OwnerResultV1=serde_json::from_slice(&bytes).unwrap();
        let reopened_payload=&reopened.outputs[&PortId::from("output")];
        assert_eq!(owner_content_hash(&reopened_payload.payload),fixture_hash);
        let reopened_observation=google_contracts::response::GoogleResult::decode_observation(
            &fixture_contract.reference,&fixture_input,&reopened_payload.payload).unwrap();
        assert_eq!(reopened_observation.evidence().response_hash,owner_content_hash(raw));
        if fixture_contract.reference==google_contracts::SearchPerformanceV1::contract().reference {
            let google_contracts::response::GoogleResult::SearchPerformance(observation)=&reopened_observation
                else {panic!("expected a Search Console observation")};
            let domain=observation.request.property.provider_id().unwrap();
            assert_eq!(observation.request.dates.start_date,"2026-10-01");
            assert_eq!(observation.request.dates.end_date,"2026-10-07");
            if domain=="sc-domain:empty-gsc.example" {
                assert!(observation.rows.is_empty());
            } else {
                assert_eq!(domain,"sc-domain:fixture-gsc.example");
                assert_eq!(observation.rows.len(),1);
                let row=&observation.rows[0];
                assert_eq!((row.clicks,row.impressions,row.ctr,row.position),(0.0,10.0,0.0,3.5));
            }
        }
        let mut conflicting_bytes=bytes.clone();
        conflicting_bytes.push(b' ');
        let conflict=confirm(conflicting_bytes).fetch_one(&fixture_pool).await.unwrap_err();
        assert_eq!(conflict.as_database_error().unwrap().code().as_deref(),Some("AV001"));
        assert_eq!(confirm(bytes).fetch_one(&fixture_pool).await.unwrap(),fixture_sha);
        (fixture_run,fixture_dispatch,fixture_hash)
    };
    let (speed_run,speed_dispatch,speed_hash)=google_receipt_fixture(
        google_contracts::PageSpeedAuditV1::contract(),
        br#"{"url":"https://fixture.example/","strategy":"mobile","categories":["performance","accessibility","seo"],"locale":null}"#,
        serde_json::json!("https://fixture.example/"),
        br#"{"lighthouseResult":{"requestedUrl":"https://fixture.example/","finalUrl":"https://fixture.example/","lighthouseVersion":"13.0.0","fetchTime":"2026-12-07T00:00:00Z","categories":{"performance":{"score":0},"accessibility":{"score":null},"seo":{"score":0.95}},"audits":{}}}"#,
        "2026-12-07T00:00:01Z").await;
    let speed_locator=serde_json::json!({"kind":"google_page_speed","run_id":speed_run,
        "dispatch_key":speed_dispatch,"output_hash":speed_hash});
    let (crux_run,crux_dispatch,crux_hash)=google_receipt_fixture(
        google_contracts::CruxMetricsV1::contract(),
        br#"{"target":{"kind":"origin","origin":"https://fixture.example"},"form_factor":"phone","metrics":["largest_contentful_paint","interaction_to_next_paint","cumulative_layout_shift"]}"#,
        serde_json::json!({"kind":"origin","origin":"https://fixture.example"}),
        br#"{"record":{"key":{"origin":"https://fixture.example","formFactor":"PHONE"},"collectionPeriod":{"firstDate":{"year":2026,"month":10,"day":1},"lastDate":{"year":2026,"month":10,"day":28}},"metrics":{"largest_contentful_paint":{"percentiles":{"p75":1250}},"cumulative_layout_shift":{"percentiles":{"p75":"0.0420"}}}}}"#,
        "2026-12-07T00:00:01Z").await;
    let crux_locator=serde_json::json!({"kind":"google_crux","run_id":crux_run,
        "dispatch_key":crux_dispatch,"output_hash":crux_hash,
        "collection_start_date":"2026-10-01","collection_end_date":"2026-10-28"});
    let speed_time:i64=sqlx::query_scalar("SELECT extract(epoch FROM '2026-12-07T00:00:00Z'::timestamptz)::bigint")
        .fetch_one(&pg.pool).await.unwrap();
    let speed_row=serde_json::json!({"sample":{"observed_at_utc_seconds":speed_time,"value":0},
        "declared_source_reference":null,"provider_source":speed_locator});
    for (checked_tenant,checked_context,checked_url,segment,metric) in [
        ("foreign-tenant",context,"https://fixture.example/","lighthouse:mobile:13.0.0:locale=","lighthouse_performance_ratio"),
        (tenant,"foreign-context","https://fixture.example/","lighthouse:mobile:13.0.0:locale=","lighthouse_performance_ratio"),
        (tenant,context,"https://other.example/","lighthouse:mobile:13.0.0:locale=","lighthouse_performance_ratio"),
        (tenant,context,"https://fixture.example/","lighthouse:desktop:13.0.0:locale=","lighthouse_performance_ratio"),
        (tenant,context,"https://fixture.example/","lighthouse:mobile:12.0.0:locale=","lighthouse_performance_ratio"),
        (tenant,context,"https://fixture.example/","lighthouse:mobile:13.0.0:locale=en","lighthouse_performance_ratio"),
    ] {
        assert!(sqlx::query_scalar::<_,String>(basis_sql)
            .bind(checked_tenant).bind(checked_context).bind(checked_url).bind(segment)
            .bind(metric).bind(&speed_row).fetch_one(&pg.pool).await.is_err());
    }

    let crux_row=serde_json::json!({"sample":{"observed_at_utc_seconds":speed_time+1,"value":1250},
        "declared_source_reference":null,"provider_source":crux_locator});
    for (segment,subject) in [
        ("crux:p75:origin:desktop","https://fixture.example"),
        ("crux:p75:url:phone","https://fixture.example"),
        ("crux:p75:origin:phone","https://other.example"),
    ] {
        assert!(sqlx::query_scalar::<_,String>(basis_sql)
            .bind(tenant).bind(context).bind(subject).bind(segment)
            .bind("crux_lcp_ms").bind(&crux_row).fetch_one(&pg.pool).await.is_err());
    }

    let (gsc_run,gsc_dispatch,gsc_hash)=google_receipt_fixture(
        google_contracts::SearchPerformanceV1::contract(),
        br#"{"property":{"kind":"domain","domain":"fixture-gsc.example"},"dates":{"start_date":"2026-10-01","end_date":"2026-10-07"},"search_type":"web","dimensions":[],"filters":[],"aggregation":"auto","data_state":"final","start_row":0,"row_limit":10}"#,
        serde_json::json!({"kind":"domain","domain":"fixture-gsc.example"}),
        br#"{"responseAggregationType":"byProperty","rows":[{"clicks":0,"impressions":10,"ctr":0,"position":3.5}]}"#,
        "2026-12-07T00:00:02Z").await;
    eprintln!("CI_SEARCH_CONSOLE_LEDGER=PASS fixture_only independent_receipt_readback no_second_send");
    let (ga_run,ga_dispatch,ga_hash)=google_receipt_fixture(
        google_contracts::AnalyticsReportV1::contract(),
        br#"{"property_id":"456","dates":{"start_date":"2026-10-01","end_date":"2026-10-07"},"dimensions":[],"metrics":["totalUsers","sessions"],"offset":0,"limit":10}"#,
        serde_json::json!("456"),
        br#"{"metricHeaders":[{"name":"totalUsers","type":"TYPE_INTEGER"},{"name":"sessions","type":"TYPE_INTEGER"}],"rows":[{"metricValues":[{"value":"42"},{"value":"73"}]}],"rowCount":1,"metadata":{"timeZone":"Europe/Warsaw","subjectToThresholding":false,"samplingMetadatas":[{"samplesReadCount":"10","samplingSpaceSize":"20"}]}}"#,
        "2026-12-07T00:00:03Z").await;
    let gsc_locator=serde_json::json!({"kind":"google_search_console","run_id":gsc_run,
        "dispatch_key":gsc_dispatch,"output_hash":gsc_hash,
        "period":{"start_date":"2026-10-01","end_date":"2026-10-07"}});
    let ga_locator=serde_json::json!({"kind":"google_analytics","run_id":ga_run,
        "dispatch_key":ga_dispatch,"output_hash":ga_hash,
        "period":{"start_date":"2026-10-01","end_date":"2026-10-07"},
        "coverage":{"time_zone":"Europe/Warsaw","sampled":true,
            "subject_to_thresholding":false,"data_loss_from_other_row":null}});
    let gsc_row=serde_json::json!({"sample":{"observed_at_utc_seconds":speed_time+2,"value":0},
        "declared_source_reference":null,"provider_source":gsc_locator});
    let ga_row=serde_json::json!({"sample":{"observed_at_utc_seconds":speed_time+3,"value":42},
        "declared_source_reference":null,"provider_source":ga_locator});
    let gsc_subject="sc-domain:fixture-gsc.example";
    let gsc_segment="gsc:total:web:by_property:days=7";
    let ga_subject="ga4:456";
    let ga_segment="ga4:total:Europe/Warsaw:days=7:sampled=true:thresholded=false:other=unknown";
    // Exercise every metric projection at the SQL boundary; only the
    // representative persist/query cases below require separate Temporal runs.
    for (subject,segment,metric,value,row,basis) in [
        (gsc_subject,gsc_segment,"search_console_clicks",0.0,&gsc_row,"confirmed_google_search_console"),
        (gsc_subject,gsc_segment,"search_console_impressions",10.0,&gsc_row,"confirmed_google_search_console"),
        (gsc_subject,gsc_segment,"search_console_ctr_ratio",0.0,&gsc_row,"confirmed_google_search_console"),
        (gsc_subject,gsc_segment,"search_console_position",3.5,&gsc_row,"confirmed_google_search_console"),
        (ga_subject,ga_segment,"analytics_users",42.0,&ga_row,"confirmed_google_analytics"),
        (ga_subject,ga_segment,"analytics_sessions",73.0,&ga_row,"confirmed_google_analytics"),
    ] {
        let mut sample=row.clone();
        sample["sample"]["value"]=serde_json::json!(value);
        let actual:String=sqlx::query_scalar(basis_sql).bind(tenant).bind(context)
            .bind(subject).bind(segment).bind(metric).bind(&sample).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(actual,basis);
        sample["sample"]["value"]=serde_json::json!(value+1.0);
        assert!(sqlx::query_scalar::<_,String>(basis_sql).bind(tenant).bind(context)
            .bind(subject).bind(segment).bind(metric).bind(&sample).fetch_one(&pg.pool).await.is_err());
    }
    for (subject,segment,metric,row) in [
        (gsc_subject,"gsc:total:web:by_page:days=7","search_console_clicks",&gsc_row),
        (gsc_subject,"gsc:total:web:by_property:days=1","search_console_clicks",&gsc_row),
        (ga_subject,"ga4:total:Europe/Warsaw:days=7:sampled=false:thresholded=false:other=unknown","analytics_users",&ga_row),
        (ga_subject,"ga4:total:Europe/Warsaw:days=7:sampled=true:thresholded=false:other=false","analytics_users",&ga_row),
    ] {
        assert!(sqlx::query_scalar::<_,String>(basis_sql).bind(tenant).bind(context)
            .bind(subject).bind(segment).bind(metric).bind(row).fetch_one(&pg.pool).await.is_err());
    }
    let (empty_run,empty_dispatch,empty_hash)=google_receipt_fixture(
        google_contracts::SearchPerformanceV1::contract(),
        br#"{"property":{"kind":"domain","domain":"empty-gsc.example"},"dates":{"start_date":"2026-10-01","end_date":"2026-10-07"},"search_type":"web","dimensions":[],"filters":[],"aggregation":"auto","data_state":"final","start_row":0,"row_limit":10}"#,
        serde_json::json!({"kind":"domain","domain":"empty-gsc.example"}),
        br#"{"responseAggregationType":"byProperty","rows":[]}"#,
        "2026-12-07T00:00:02Z").await;
    let mut empty_row=gsc_row.clone();
    empty_row["provider_source"]["run_id"]=serde_json::json!(empty_run);
    empty_row["provider_source"]["dispatch_key"]=serde_json::json!(empty_dispatch);
    empty_row["provider_source"]["output_hash"]=serde_json::json!(empty_hash);
    assert!(sqlx::query_scalar::<_,String>(basis_sql).bind(tenant).bind(context)
        .bind("sc-domain:empty-gsc.example").bind(gsc_segment).bind("search_console_clicks")
        .bind(&empty_row).fetch_one(&pg.pool).await.is_err());
    let (grouped_run,grouped_dispatch,grouped_hash)=google_receipt_fixture(
        google_contracts::AnalyticsReportV1::contract(),
        br#"{"property_id":"457","dates":{"start_date":"2026-10-01","end_date":"2026-10-07"},"dimensions":["date"],"metrics":["totalUsers","sessions"],"offset":0,"limit":10}"#,
        serde_json::json!("457"),
        br#"{"dimensionHeaders":[{"name":"date"}],"metricHeaders":[{"name":"totalUsers","type":"TYPE_INTEGER"},{"name":"sessions","type":"TYPE_INTEGER"}],"rows":[{"dimensionValues":[{"value":"20261001"}],"metricValues":[{"value":"42"},{"value":"73"}]}],"rowCount":1,"metadata":{"timeZone":"Europe/Warsaw","subjectToThresholding":false,"samplingMetadatas":[{"samplesReadCount":"10","samplingSpaceSize":"20"}]}}"#,
        "2026-12-07T00:00:03Z").await;
    let mut grouped_row=ga_row.clone();
    grouped_row["provider_source"]["run_id"]=serde_json::json!(grouped_run);
    grouped_row["provider_source"]["dispatch_key"]=serde_json::json!(grouped_dispatch);
    grouped_row["provider_source"]["output_hash"]=serde_json::json!(grouped_hash);
    assert!(sqlx::query_scalar::<_,String>(basis_sql).bind(tenant).bind(context)
        .bind("ga4:457").bind(ga_segment).bind("analytics_users")
        .bind(&grouped_row).fetch_one(&pg.pool).await.is_err());

    for case in [0,1,2,6,7,9,10,11].into_iter().chain(20..24)
        .chain(std::iter::once(27)).chain(std::iter::once(25))
        .chain([24,26].into_iter().filter(|_|public_browser)).chain(28..92) {
        if case==23 {
            // DBA policy deliberately excludes the requested host. No public
            // network request is made by either live-mode refusal case.
            sqlx::query("INSERT INTO pipeline.web_owner_policies_v1
                (role_name,tenant_id,operation_id,allowed_hosts,max_response_bytes,max_redirects,timeout_seconds,max_pages,max_depth,max_total_bytes,max_total_seconds,expires_at)
                VALUES($1::name,$2,'quality.browser.observe',ARRAY['www.example.net'],4096,1,10,1,0,4096,10,clock_timestamp()+interval '5 minutes')")
                .bind(publishing_writer).bind(tenant).execute(&pg.pool).await.unwrap();
        }
        if case==24 {
            // Separate DBA authorization, after both negative cases.
            let policy=sqlx::query("UPDATE pipeline.web_owner_policies_v1
                SET allowed_hosts=ARRAY['example.org'],max_response_bytes=65536,
                    max_total_bytes=65536,timeout_seconds=15,max_total_seconds=15,
                    expires_at=clock_timestamp()+interval '5 minutes'
                WHERE role_name=$1::name AND tenant_id=$2 AND operation_id='quality.browser.observe'")
                .bind(publishing_writer).bind(tenant).execute(&pg.pool).await.unwrap();
            assert_eq!(policy.rows_affected(),1);
        }
        let pure_projection=(87..=91).contains(&case);
        let granted = !pure_projection && !matches!(case,7|10|11|21|39|41|42|70|79|82);
        let succeeds = case<3 || matches!(case,20|24|25|26|35|36|37|38|44|45|48|49|50|54|55|56|60|61|62|65|66|67|69|75|77|78|80|81);
        let google=(28..=34).contains(&case) || matches!(case,42|43);
        let monitoring=(35..=41).contains(&case) || (44..=69).contains(&case) || (75..=86).contains(&case);
        let paid=(70..=74).contains(&case);
        let installed=google || monitoring || paid;
        let run_id=Uuid::new_v4();
        // CMS receipts are keyed by execution_key derived from the grant,
        // not run_id. Observe the actual immutable ledger in this scope
        // before an ungranted request, decision or selection.
        let cms_receipts_before=if matches!(case,7|10|11) {
            Some(sqlx::query_scalar::<_,i64>(
                "SELECT count(*) FROM pipeline.cms_review_receipts_v1 WHERE tenant_id=$1 AND context_key=$2")
                .bind(tenant).bind(context).fetch_one(&pg.pool).await.unwrap())
        } else {None};
        if case==74 {
            sqlx::query("UPDATE pipeline.site_architect_execution_policies_v1
                SET revision=revision+1,dataforseo_max_day_cost_usd_micros=20000
                WHERE start_role=$1::name AND context_key=$2")
                .bind(policy_start).bind(context).execute(&pg.pool).await.unwrap();
        }
        let (contract,inputs):(operation_protocol::OperationContract,BTreeMap<PortId,Vec<u8>>)=match case {
            87..=91=>{
                let (operation,metric)=match case {
                    87=>("monitoring.projection.http_probe","availability"),
                    88=>("monitoring.projection.page_speed","performance"),
                    89=>("monitoring.projection.crux","lcp_ms"),
                    90=>("monitoring.projection.search_console","clicks"),
                    _=>("monitoring.projection.analytics","sessions"),
                };
                let entry=seo_entries.iter().find(|e|e["contract"]["reference"]["id"]==operation).unwrap();
                let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
                assert!(contract.effects.is_empty(),"projection must remain pure");
                let input=serde_json::json!({"scope":{"tenant_id":tenant,"context_key":context},"metric":metric});
                // Even a correctly scoped selection cannot convert a caller
                // literal into evidence from an independent provider.
                (contract,BTreeMap::from([
                    ("selection".into(),serde_json::to_vec(&input).unwrap()),
                    ("observation".into(),b"{}".to_vec()),
                ]))
            },
            84..=86=>{
                let operation=match case {
                    84=>"monitoring.projection.dataforseo_rank",
                    85=>"monitoring.projection.dataforseo_ideas",
                    _=>"monitoring.projection.dataforseo_metrics",
                };
                let entry=monitoring_entries.iter().find(|e|e["contract"]["reference"]["id"]==operation).unwrap();
                let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
                let selection=if case==84 {
                    serde_json::json!({"kind":"organic_rank","url":"https://example.org/"})
                } else {
                    serde_json::json!({"kind":"monthly_demand","keyword":"fixture kitchen","year":2026,"month":10})
                };
                let input=serde_json::json!({"scope":{"tenant_id":tenant,"context_key":context},"selection":selection});
                // Structurally bound but caller-authored observation: never provider evidence.
                (contract,BTreeMap::from([
                    ("selection".into(),serde_json::to_vec(&input).unwrap()),
                    ("observation".into(),b"{}".to_vec()),
                ]))
            },
            80..=83=>{
                let request:DataForSeoProjectionRequestV1=serde_json::from_value(serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},"source_run_id":archived_run,
                    "source_dispatch_key":archived_dispatch,
                    "selection":{"kind":"organic_rank","url":if case==83 {"https://absent.example/"} else {"https://example.org/"}}
                })).unwrap();
                (ProjectDataForSeoReceiptV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&request).unwrap())]))
            },
            78|79=>{
                let input:MonitoringRevisionRequestV1=serde_json::from_value(serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://example.test/","segment":"all","metric":"search_console_position"},
                    "observed_at_utc_seconds":110
                })).unwrap();
                (ResolveMonitoringRevisionV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            70..=74=>{
                let operation=match case {
                    72=>"dataforseo.keyword_ideas.discover",
                    73=>"dataforseo.keyword_metrics.query",
                    _=>"dataforseo.google_organic.search",
                };
                let contract=paid_contracts[operation].clone();
                let scope=serde_json::json!({"tenant_id":tenant,"run_id":run_id.to_string()});
                let command=if matches!(case,72|73) {
                    let mut value=serde_json::json!({"schema_revision":1,"target":{"scope":scope,
                        "location_code":2840,"language_code":"en","search_partners":false,
                        "period":{"from":{"year":2026,"month":10},"through":{"year":2026,"month":10}},
                        "max_cost_usd_micros":10000}});
                    value[if case==72 {"seed_keywords"} else {"keywords"}]=serde_json::json!(["fixture kitchen"]);
                    value
                } else {
                    serde_json::json!({"schema_revision":2,"scope":scope,"keyword":"fixture kitchen",
                        "location_code":2840,"language_code":"en","depth":10,"target":{"device":"mobile","os":"ios"},"max_cost_usd_micros":if case==74 {1000} else {10000}})
                };
                let port=contract.inputs.keys().next().unwrap().clone();
                (contract,BTreeMap::from([(port,serde_json::to_vec(&command).unwrap())]))
            },
            75|76=>{
                let mut row=serde_json::json!({"sample":{"observed_at_utc_seconds":speed_time+5,"value":0},
                    "declared_source_reference":null});
                if case==76 {
                    row["provider_source"]=serde_json::json!({"kind":"data_for_seo_demand",
                        "run_id":probe_run,"dispatch_key":probe_dispatch,"provider_response_hash":"a".repeat(64),
                        "normalized_hash":"b".repeat(64),"year":2026,"month":10});
                }
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"fixture kitchen","segment":"dataforseo:demand:2840:en:partners=false:2026-10",
                        "metric":"data_for_seo_monthly_searches"},
                    "measurements":[row]
                });
                (PersistMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            77=>{
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"fixture kitchen","segment":"dataforseo:demand:2840:en:partners=false:2026-10",
                        "metric":"data_for_seo_monthly_searches"},
                    "start_utc_seconds":speed_time,"end_utc_seconds":speed_time+6,
                    "page":{"limit":10,"after_utc_seconds":null}
                });
                (QueryMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            67|68=>{
                // A manually supplied rank is never promoted to paid evidence.
                let mut row=serde_json::json!({"sample":{"observed_at_utc_seconds":speed_time+4,"value":1},
                    "declared_source_reference":null});
                if case==68 {
                    row["provider_source"]=serde_json::json!({"kind":"data_for_seo_serp",
                        "run_id":probe_run,"dispatch_key":probe_dispatch,"provider_response_hash":"a".repeat(64)});
                }
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://example.org/","segment":"dataforseo:organic:desktop:windows:2840:en:depth=10:keyword=kitchen",
                        "metric":"data_for_seo_organic_rank"},
                    "measurements":[row]
                });
                (PersistMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            69=>{
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://example.org/","segment":"dataforseo:organic:desktop:windows:2840:en:depth=10:keyword=kitchen",
                        "metric":"data_for_seo_organic_rank"},
                    "start_utc_seconds":speed_time,"end_utc_seconds":speed_time+5,
                    "page":{"limit":10,"after_utc_seconds":null}
                });
                (QueryMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            61..=64=>{
                let gsc=matches!(case,61|63);
                let mut row=if gsc {gsc_row.clone()} else {ga_row.clone()};
                if case==63 {
                    row["provider_source"]["period"]["end_date"]=serde_json::json!("2026-10-06");
                }
                if case==64 {
                    row["provider_source"]["coverage"]["sampled"]=serde_json::json!(false);
                }
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":if gsc {gsc_subject} else {ga_subject},
                        "segment":if gsc {gsc_segment} else {ga_segment},
                        "metric":if gsc {"search_console_clicks"} else {"analytics_users"}},
                    "measurements":[row]
                });
                (PersistMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            65|66=>{
                let gsc=case==65;
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":if gsc {gsc_subject} else {ga_subject},
                        "segment":if gsc {gsc_segment} else {ga_segment},
                        "metric":if gsc {"search_console_clicks"} else {"analytics_users"}},
                    "start_utc_seconds":speed_time,"end_utc_seconds":speed_time+4,
                    "page":{"limit":10,"after_utc_seconds":null}
                });
                (QueryMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            55..=59=>{
                let mut row=crux_row.clone();
                if case==56 { row["sample"]["value"]=serde_json::json!(0.042); }
                if case==57 { row["sample"]["value"]=serde_json::json!(0); }
                if case==58 { row["provider_source"]["collection_end_date"]=serde_json::json!("2026-10-27"); }
                if case==59 { row["sample"]["value"]=serde_json::json!(1); }
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://fixture.example","segment":"crux:p75:origin:phone",
                        "metric":match case {56=>"crux_cls",57=>"crux_inp_ms",_=>"crux_lcp_ms"}},
                    "measurements":[row]
                });
                (PersistMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            60=>{
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://fixture.example","segment":"crux:p75:origin:phone","metric":"crux_cls"},
                    "start_utc_seconds":speed_time,"end_utc_seconds":speed_time+2,
                    "page":{"limit":10,"after_utc_seconds":null}
                });
                (QueryMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            49..=53=>{
                let mut row=speed_row.clone();
                if case==50 {
                    row["sample"]["value"]=serde_json::json!(0.95);
                } else if case==51 {
                    row["sample"]["value"]=serde_json::json!(0.5);
                } else if case==52 {
                    row["provider_source"]["output_hash"]=serde_json::json!("b".repeat(64));
                }
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://fixture.example/","segment":"lighthouse:mobile:13.0.0:locale=",
                        "metric":match case {50=>"lighthouse_seo_ratio",53=>"lighthouse_accessibility_ratio",_=>"lighthouse_performance_ratio"}},
                    "measurements":[row]
                });
                (PersistMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            54=>{
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://fixture.example/","segment":"lighthouse:mobile:13.0.0:locale=","metric":"lighthouse_performance_ratio"},
                    "start_utc_seconds":speed_time,"end_utc_seconds":speed_time+1,
                    "page":{"limit":10,"after_utc_seconds":null}
                });
                (QueryMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            44..=47=>{
                let mut row=verified_row.clone();
                if case==45 {
                    row["sample"]["value"]=serde_json::json!(125);
                } else if case==46 {
                    row["sample"]["value"]=serde_json::json!(1);
                } else if case==47 {
                    row["provider_source"]["receipt_sha256"]=serde_json::json!("b".repeat(64));
                }
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://example.org/","segment":"https_probe",
                        "metric":if case==45 {"http_probe_latency_ms"} else {"http_probe_availability"}},
                    "measurements":[row]
                });
                (PersistMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            48=>{
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://example.org/","segment":"https_probe","metric":"http_probe_availability"},
                    "start_utc_seconds":1,"end_utc_seconds":200,
                    "page":{"limit":10,"after_utc_seconds":null}
                });
                (QueryMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            35|36|39|40=>{
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://example.test/","segment":"all","metric":"search_console_position"},
                    "measurements": if case==39 {
                        serde_json::json!([{"sample":{"observed_at_utc_seconds":130,"value":6.0},"declared_source_reference":null}])
                    } else if case==40 {
                        serde_json::json!([{"sample":{"observed_at_utc_seconds":110,"value":9.0},"declared_source_reference":null}])
                    } else {
                        serde_json::json!([
                            {"sample":{"observed_at_utc_seconds":110,"value":3.0},"declared_source_reference":null},
                            {"sample":{"observed_at_utc_seconds":120,"value":4.0},"declared_source_reference":null}
                        ])
                    }
                });
                (PersistMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            37|38|41=>{
                let input=serde_json::json!({
                    "scope":{"tenant_id":tenant,"context_key":context},
                    "identity":{"subject":"https://example.test/","segment":"all","metric":"search_console_position"},
                    "start_utc_seconds":100,"end_utc_seconds":200,
                    "page":{"limit":1,"after_utc_seconds":if case==38 {Some(110)} else {None}}
                });
                (QueryMonitoringObservationsV1::contract(),BTreeMap::from([("input".into(),serde_json::to_vec(&input).unwrap())]))
            },
            28..=34=>{
                let (operation,resource,input)=&google_cases[case-28];
                let contract=google_contract_list.iter().find(|c|c.reference.id.as_str()==*operation).unwrap().clone();
                let command=GoogleCommand::decode(&contract.reference,&serde_json::to_vec(input).unwrap()).unwrap();
                sqlx::query("INSERT INTO pipeline.google_owner_policies_v1
                    (role_name,tenant_id,context_key,operation_id,resource,max_response_bytes,timeout_seconds,expires_at)
                    VALUES($1::name,$2,$3,$4,$5,65536,5,clock_timestamp()+interval '5 minutes')")
                    .bind(google_writer).bind(tenant).bind(context).bind(*operation).bind(resource)
                    .execute(&pg.pool).await.unwrap();
                (contract,BTreeMap::from([("input".into(),command.canonical_input().unwrap())]))
            },
            42|43=>{
                let (operation,_,input)=&google_cases[0];
                let contract=google_contract_list.iter().find(|c|c.reference.id.as_str()==*operation).unwrap().clone();
                let mut input=input.clone();
                if case==43 {
                    input["property"]=serde_json::json!({"kind":"domain","domain":"other.example"});
                }
                let command=GoogleCommand::decode(&contract.reference,&serde_json::to_vec(&input).unwrap()).unwrap();
                (contract,BTreeMap::from([("input".into(),command.canonical_input().unwrap())]))
            },
            0|10=>(RequestCmsReview::contract(),BTreeMap::from([
                ("revision".into(),revision_bytes.clone()),
                ("assessment".into(),serde_json::to_vec(&assessment).unwrap()),
            ])),
            1|11=>{
                let request=request.clone().unwrap();
                let input:CmsDecisionCheckInputV1=serde_json::from_value(serde_json::json!({
                    "request":request,"decision":{
                        "request_key":request.request_key,"candidate":request.candidate,
                        "actor_role":"seo_editor","decision":"approved","reason":"checked","source":"cms"
                    }
                })).unwrap();
                let checked=CheckCmsReviewDecision::evaluate(&input).unwrap();
                (CommitCmsReviewDecision::contract(),BTreeMap::from([
                    ("decision".into(),serde_json::to_vec(&checked).unwrap()),
                ]))
            },
            20|21=>(ObserveBrowserQuality::contract(),BTreeMap::from([
                ("input".into(),serde_json::to_vec(&browser_input).unwrap()),
            ])),
            22|23=>(ObserveBrowserQuality::contract(),BTreeMap::from([
                ("input".into(),serde_json::to_vec(&live_input).unwrap()),
            ])),
            24=>(ObserveBrowserQuality::contract(),BTreeMap::from([
                ("input".into(),serde_json::to_vec(&public_browser_input).unwrap()),
            ])),
            25=>(ObserveBrowserQuality::contract(),BTreeMap::from([
                ("input".into(),serde_json::to_vec(&dynamic_input).unwrap()),
            ])),
            26=>(ObserveBrowserQuality::contract(),BTreeMap::from([
                ("input".into(),serde_json::to_vec(&public_dynamic_input).unwrap()),
            ])),
            27=>(ObserveBrowserQuality::contract(),BTreeMap::from([
                ("input".into(),serde_json::to_vec(&denied_dynamic_input).unwrap()),
            ])),
            _=>{
                let mut receipt=decision.clone().unwrap();
                if case==6 {receipt.checked.decision.reason="forged".into();}
                (SelectCmsApprovedRevision::contract(),BTreeMap::from([
                    ("revision".into(),revision_bytes.clone()),
                    ("decision".into(),serde_json::to_vec(&receipt).unwrap()),
                ]))
            }
        };
        // Staleness is tested independently of the forged receipt and missing grant.
        if case==9 {
            sqlx::query("UPDATE site.cms_page_revisions SET required_link_payload='[{\"changed\":true}]' WHERE revision_id='native-cms-revision'")
                .execute(&pg.pool).await.unwrap();
        }
        let run_scope=RunScope{tenant_id:tenant.into(),run_id:run_id.to_string()};
        let output_port=contract.outputs.keys().next().unwrap().clone();
        let plan=ExecutionPlan{
            schema_revision:PLAN_SCHEMA_REVISION,scope:run_scope.clone(),
            allowed_effects:contract.effects.clone(),
            external_artifacts:inputs.keys().map(|port|(
                port.as_str().into(),ExternalArtifact{
                    schema:contract.inputs[port].clone(),scope:run_scope.clone(),
                    provenance:"ci-cms-independent-input".into(),
                },
            )).collect(),
            pinned_contracts:Vec::new(),
            nodes:vec![OperationNode{
                instance:"one_step".into(),operation:contract.reference.clone(),
                inputs:inputs.keys().map(|port|(port.clone(),ArtifactBinding::External{
                    artifact:port.as_str().into(),
                })).collect(),
                outputs:BTreeMap::from([(output_port.clone(),"result".into())]),
                after:BTreeSet::new(),permitted_effects:contract.effects.clone(),
            }],
            hash:PlanHash(String::new()),
        }.seal(&catalog).unwrap();
        let run=OperationDagRunV6{
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            admitted:inputs.iter().map(|(port,bytes)|(port.as_str().into(),AdmittedArtifactV1{
                schema:contract.inputs[port].clone(),scope:run_scope.clone(),
                provenance:"ci-cms-independent-input".into(),payload:bytes.clone(),
            })).collect(),
            owner_commands:BTreeMap::from([("one_step".into(),OwnerCommandWireV1{
                operation:contract.reference.clone(),owner:contract.owner.clone(),
                contract_hash:contract.fingerprint().unwrap(),
                command_bytes:if paid {inputs.values().next().unwrap().clone()} else {b"{}".to_vec()},
            })]),
            pinned_routes:routes.trusted_snapshot_for([&contract.reference]).unwrap(),plan,
        };
        let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
        if installed {
            if granted {
                assert!(sqlx::query_scalar::<_,bool>(
                    "SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                    .bind(run_id).bind(context).bind("ci-cms-editor")
                    .bind(serde_json::to_vec(&run).unwrap())
                    .fetch_one(&policy_start_pg).await.unwrap());
            }
        } else if !pure_projection {
        sqlx::query("INSERT INTO pipeline.operation_dag_business_runs_v1
            (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
            VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')")
            .bind(run_id).bind(tenant).bind(context).bind(run.plan.hash.as_str()).bind(&parent)
            .execute(&business_pg).await.unwrap();
        }
        let request_id=Uuid::new_v4();let event_id=Uuid::new_v4();let nonce=Uuid::new_v4();
        if granted && !installed {
            let expected=serde_json::to_string(&operation_protocol::SiteArchitectExpectedStartV1{
                schema_revision:operation_protocol::SITE_ARCHITECT_START_PREFLIGHT_SCHEMA_REVISION_V1,
                plan_hash:run.plan.hash.clone(),
                command_hashes:BTreeMap::from([("one_step".into(),owner_content_hash(b"{}"))]),
                source_payload_hashes:inputs.iter().map(|(port,bytes)|
                    (port.as_str().into(),owner_content_hash(bytes))).collect(),
            }).unwrap();
            for (query,pool) in [
                ("INSERT INTO pipeline.operation_dag_one_step_request_approvals_v1
                  (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
                   context_key,operation_id,operation_revision,parent_workflow_id,plan_hash,expected_start,limits,expires_at)
                  VALUES ($1,$2,$3,$4,'ci-cms-editor','cms-reviewer-v1',$5,$6,1,$7,$8,$9::jsonb,$10::jsonb,clock_timestamp()+interval '5 minutes')",&approval_pg),
                ("INSERT INTO pipeline.operation_dag_one_step_request_grants_v1
                  (authorization_event_id,request_id,run_id,tenant_id,principal_id,policy_id,
                   context_key,operation_id,operation_revision,parent_workflow_id,plan_hash,expected_start,limits,expires_at)
                  VALUES ($1,$2,$3,$4,'ci-cms-editor','cms-reviewer-v1',$5,$6,1,$7,$8,$9::jsonb,$10::jsonb,clock_timestamp()+interval '4 minutes')",&issuer_pg),
            ] {
                sqlx::query(query).bind(event_id).bind(request_id).bind(run_id).bind(tenant)
                    .bind(context).bind(contract.reference.id.as_str()).bind(&parent)
                    .bind(run.plan.hash.as_str()).bind(&expected).bind(&limits)
                    .execute(pool).await.unwrap();
            }
            assert!(sqlx::query_scalar::<_,bool>(
                "SELECT pipeline.reserve_operation_dag_one_step_request_v1($1,$2,$3,'ci-cms-editor','cms-reviewer-v1',$4,$5,$6)")
                .bind(request_id).bind(run_id).bind(tenant).bind(context).bind(run.plan.hash.as_str())
                .bind(nonce).fetch_one(&start_pg).await.unwrap());
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.mark_operation_dag_one_step_start_unknown_v1($1,$2)")
                .bind(request_id).bind(nonce).fetch_one(&start_pg).await.unwrap());
        }
        let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&run,&PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent.clone()).build())
            .await.unwrap();
        let parent_run=handle.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
        let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
        let starts=events.iter().filter_map(|e|match &e.attributes {
            Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
        }).collect::<Vec<_>>();
        assert_eq!(starts.len(),1);
        let payloads=&starts[0].input.as_ref().unwrap().payloads;
        assert_eq!(payloads.len(),1);
        let bytes=&payloads[0].data;
        assert_eq!(*bytes,serde_json::to_vec(&run).unwrap());
        if !installed && !pure_projection {
        let sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(bytes).fetch_one(&pg.pool).await.unwrap();
        sqlx::query("INSERT INTO pipeline.operation_dag_run_governance_v2
            (parent_workflow_run_id,canonical_run_id,tenant_id,context_key,parent_workflow_id,
             parent_workflow_type,parent_task_queue,plan_hash,parent_start_sha256,expires_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+interval '3 minutes')")
            .bind(&parent_run).bind(run_id).bind(tenant).bind(context).bind(&parent)
            .bind(OPERATION_DAG_PARENT_TYPE_V2).bind(OPERATION_DAG_PARENT_QUEUE_V2)
            .bind(run.plan.hash.as_str()).bind(&sha).execute(&governance_pg).await.unwrap();
        if granted {
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.confirm_operation_dag_one_step_start_v1($1,$2,$3,$4)")
                .bind(request_id).bind(nonce).bind(&parent_run).bind(&sha)
                .fetch_one(&start_pg).await.unwrap());
        }
        }
        let result=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap_or_else(|error| panic!("native CMS timeout case={case} operation={:?} run={run_id}: {error}",contract.reference));
        let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
        let children=events.iter().filter_map(|e|{
            let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=&e.attributes else {return None;};
            a.workflow_execution.as_ref().map(|x|x.workflow_id.clone())
        }).collect::<Vec<_>>();
        if (84..=91).contains(&case) {
            assert!(result.is_err(),"literal provider observation must fail before execution");
            assert_eq!(children.len(),1);
            assert!(children[0].starts_with("alegria-owner-validate-v1-"));
            assert!(!events.iter().any(|e|matches!(&e.attributes,
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                    if a.workflow_id.starts_with("alegria-owner-operation-v2-"))));
            let child=client.get_workflow_handle::<UntypedWorkflow>(children[0].clone());
            let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
            let decoded:temporalio_common::protos::temporal::api::history::v1::History=serde_json::from_slice(&history).unwrap();
            let starts=decoded.events.iter().filter_map(|e|match &e.attributes {
                Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
            }).collect::<Vec<_>>();
            assert_eq!(starts.len(),1);
            let payloads=&starts[0].input.as_ref().unwrap().payloads;
            assert_eq!(payloads.len(),1);
            let request:operation_protocol::OwnerValidationRequestV1=serde_json::from_slice(&payloads[0].data).unwrap();
            request.verify_against_run(&run).unwrap();
            assert_eq!(request.parent.run_id,parent_run);
            assert_eq!(request.operation,contract.reference);
            assert!(request.produced_input_ports.is_empty());
            assert_eq!(request.external_inputs.len(),2);
            assert!(scheduled_temporal_activities(&history).is_empty());
            assert_owner_failure_code(&history,"monitoring.admission_denied");
            let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT
                (SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE run_id=$1),
                (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 at JOIN pipeline.dataforseo_paid_owner_admissions_v2 a USING(admission_id) WHERE a.run_id=$1),
                (SELECT count(*) FROM pipeline.site_architect_produced_inputs_v1 WHERE run_id=$1),
                (SELECT count(*) FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0,0,0));
            fs::write(&files.history,history).unwrap();
            let mut replay=Command::new(if pure_projection {&seo_bin} else {&worker_bin});
            replay.arg(if pure_projection {"--replay-history"} else {"--replay-owner-history"})
                .arg(&files.history).env("WORKER_BUILD_ID",&build)
                .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
                .env_remove("PG_EFFECT_WORKER_DATABASE_URL").env_remove("DATABASE_URL")
                .env_remove("PG_MONITORING_WRITER_DATABASE_URL_FILE").env_remove("PG_MONITORING_READER_DATABASE_URL_FILE")
                .env("TEMPORAL_URL","http://127.0.0.1:1");
            let replay=replay.output().unwrap();
            assert!(replay.status.success(),"native projection refusal replay failed: {}",String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout).contains(if pure_projection {
                "CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS"
            } else {"CI_TEMPORAL_PG_OWNER_REPLAY=PASS"}));
            if pure_projection {
                let attempts:(i64,i64,i64)=sqlx::query_as("SELECT
                    (SELECT count(*) FROM pipeline.google_owner_attempts_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.web_owner_attempts_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1)")
                    .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(attempts,(0,0,0));
            }
            gate_a_pg_evidence(&contract.reference,"invalid_input_validate_only_no_execution");
            gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
            continue;
        }
        assert_eq!(children.len(),2,"each independent CMS operation needs ValidateOnly and Child");
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        let publishing=contract.owner.as_str()=="publication_runtime" || contract.reference.id.as_str().starts_with("publishing.");
        assert_eq!(scheduled_temporal_activities(&history),vec![if google {
            "execute_google_owner_v1".to_string()
        } else if publishing {
            "execute_publishing_owner_v1".to_string()
        } else if monitoring { "execute_monitoring_owner_v1".to_string() }
        else if paid { "DataForSeoActivities::materialize_installed_paid_v1".to_string() }
        else { "execute_cms_review_owner_v1".to_string() }]);
        if matches!(case,22|23|27) {
            assert!(result.is_err());
            assert_owner_failure_code(&history,"publishing.browser_network_not_admitted");
            gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            eprintln!("CI_TEMPORAL_BROWSER_LIVE_EGRESS_DENIED case={case}=PASS");
        }
        if matches!(case,20|24|25|26) && result.is_err() {
            // This history belongs only to a synthetic CI fixture, but still
            // emit just typed failure codes, never payloads or credentials.
            let history_text=std::str::from_utf8(&history).unwrap();
            let codes=["authority_missing","identity_mismatch","invalid_input","content_mismatch","browser_unavailable","browser_driver_unavailable","browser_not_installed","browser_sandbox_unavailable","browser_protocol_mismatch","browser_timed_out","browser_navigation_failed","browser_measurement_failed","browser_cleanup_failed","browser_network_not_admitted","browser_network_capture_failed","browser_dns_unavailable","browser_unsafe_destination","browser_tls_peer_mismatch","browser_robots_denied","browser_network_budget_exceeded","browser_redirect_rejected","browser_response_rejected","browser_content_integrity_failed","delivery_unavailable"];
            let failures=codes.into_iter().filter(|code|history_text.contains(code)).collect::<Vec<_>>();
            eprintln!("CI_TEMPORAL_BROWSER_CHILD_FAILURE={failures:?}");
        }
        if google {
            assert!(result.is_err(),"Google without authority or credentials must refuse");
            let expected_failure=if matches!(case,42|43) {"google.admission_denied"} else {"google.credential_unavailable"};
            assert_owner_failure_code(&history,expected_failure);
            let grants:(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(grants,(0,0));
            let counts:(i64,i64)=sqlx::query_as("SELECT
                (SELECT count(*) FROM pipeline.google_owner_attempts_v1 WHERE run_id=$1),
                (SELECT count(*) FROM pipeline.google_owner_results_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0),"missing credentials cannot reserve or send");
            gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
        }
        if paid {
            assert!(result.is_err(),"paid provider must refuse before any POST");
            let expected=match case {70=>"dataforseo.paid.admission_denied",74=>"dataforseo.paid.provider_unavailable",_=>"dataforseo.paid.budget_denied"};
            assert_owner_failure_code(&history,expected);
            let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT
                (SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE run_id=$1),
                (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 at
                    JOIN pipeline.dataforseo_paid_owner_admissions_v2 a USING(admission_id) WHERE a.run_id=$1),
                (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(if case==74 {1} else {0},0,0,0));
            gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            eprintln!("CI_TEMPORAL_DATAFORSEO_INSTALLED_NO_SEND=PASS case={case} failure={expected}");
        }
        if monitoring {
            let counts:(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0));
            if !granted {
                assert!(result.is_err());
                assert_owner_failure_code(&history,"monitoring.admission_denied");
                gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            }
            if succeeds {
                let bound:String=sqlx::query_scalar("SELECT parent_workflow_run_id FROM pipeline.operation_dag_run_governance_v2 WHERE canonical_run_id=$1")
                    .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(bound,parent_run);
            }
        }
        if (80..=83).contains(&case) {
            let counts:(i64,i64,i64)=sqlx::query_as("SELECT
                (SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE run_id=$1),
                (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 at JOIN pipeline.dataforseo_paid_owner_admissions_v2 a USING(admission_id) WHERE a.run_id=$1),
                (SELECT count(*) FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0,0),"archive projection is a read, not a new provider attempt or write");
            if case==83 {
                assert!(result.is_err());
                assert_owner_failure_code(&history,"monitoring.evidence_invalid");
                gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            }
        }
        if case==40 {
            assert!(result.is_err());
            assert_owner_failure_code(&history,"monitoring.conflicting_measurement");
            gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
        }
        if matches!(case,46|47|51|52|53|57|58|59|63|64|68|76) {
            assert!(result.is_err());
            assert_owner_failure_code(&history,"monitoring.evidence_invalid");
            gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(count,0);
        }
        if matches!(case,7|10|11) {
            assert!(result.is_err(),"ungranted CMS operation must fail");
            assert_owner_failure_code(&history,"cms.review.authority_missing");
            let count:i64=sqlx::query_scalar(
                "SELECT count(*) FROM pipeline.cms_review_receipts_v1 WHERE tenant_id=$1 AND context_key=$2")
                .bind(tenant).bind(context).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(Some(count),cms_receipts_before,"ungranted CMS operation changed immutable receipts");
            let grants:(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(grants,(0,0));
            gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
        }
        let mut replay_histories=vec![history];
        if succeeds || publishing || google || monitoring || paid {
            let validation_history=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
            replay_histories.insert(0,validation_history);
        }
        if succeeds {
            let output:OperationDagReceiptV1=result.unwrap_or_else(|error| panic!("native CMS operation case {case} ({}) failed: {error:?}",contract.reference.id.as_str())).to_value(&PayloadConverter::serde_json());
            assert_eq!(output.order,vec!["one_step".into()]);
            let artifact=&output.artifacts[&"result".into()];
            assert_eq!(artifact.schema,contract.outputs[&output_port]);
            assert_eq!(artifact.scope,run.plan.scope);
            assert_eq!(output.produced_evidence[&"result".into()].payload_hash,owner_content_hash(&artifact.payload));
            match case {
                80|81=>{
                    let input:DataForSeoProjectionRequestV1=serde_json::from_slice(&inputs[&PortId::from("input")]).unwrap();
                    let value:PaidProjectionOutput=serde_json::from_slice(&artifact.payload).unwrap();
                    input.validate_output(&value).unwrap();
                    assert_eq!(value.identity.subject,"https://example.org/");
                    assert_eq!(value.identity.segment,"dataforseo:organic:mobile:android:2840:en:depth=10:keyword=fixture kitchen");
                    let row=&value.measurements[0];
                    assert_eq!(row.sample.value,2.0);
                    assert_eq!(row.sample.observed_at_utc_seconds,archived_time);
                    assert_eq!(row.provider_source,Some(MonitoringProviderSourceV1::DataForSeoSerp {
                        run_id:archived_run.to_string(),dispatch_key:archived_dispatch.clone(),provider_response_hash:archived_hash.clone()
                    }));
                },
                78=>{
                    let input:MonitoringRevisionRequestV1=serde_json::from_slice(&inputs[&PortId::from("input")]).unwrap();
                    let value:MonitoringRevisionObservationV1=serde_json::from_slice(&artifact.payload).unwrap();
                    value.validate_for(&input).unwrap();
                    assert_eq!(value.association,MonitoringRevisionAssociationV1::UnconfirmedObservation);
                    assert_eq!(value.observation.evidence_basis,MonitoringEvidenceBasisV1::CallerSupplied);
                    assert_eq!(value.observation.measurement.sample.value,3.0);
                    assert!(value.observation.measurement.provider_source.is_none());
                },
                75=>{
                    let value:MonitoringPersistReceiptV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.newly_inserted,1);
                    assert_eq!(value.observations.len(),1);
                    assert_eq!(value.observations[0].evidence_basis,MonitoringEvidenceBasisV1::CallerSupplied);
                    assert_eq!(value.observations[0].measurement.sample.value,0.0);
                },
                77=>{
                    let value:MonitoringObservationPageV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.observations.len(),1);
                    assert_eq!(value.observations[0].evidence_basis,MonitoringEvidenceBasisV1::CallerSupplied);
                    assert_eq!(value.observations[0].measurement.sample.value,0.0);
                    assert!(value.observations[0].measurement.provider_source.is_none());
                },
                67=>{
                    let value:MonitoringPersistReceiptV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.newly_inserted,1);
                    assert_eq!(value.observations.len(),1);
                    assert_eq!(value.observations[0].evidence_basis,MonitoringEvidenceBasisV1::CallerSupplied);
                    assert_eq!(value.observations[0].measurement.sample.value,1.0);
                },
                69=>{
                    let value:MonitoringObservationPageV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.observations.len(),1);
                    assert_eq!(value.observations[0].evidence_basis,MonitoringEvidenceBasisV1::CallerSupplied);
                    assert_eq!(value.observations[0].measurement.sample.value,1.0);
                    assert!(value.observations[0].measurement.provider_source.is_none());
                },
                61|62=>{
                    let value:MonitoringPersistReceiptV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.newly_inserted,1);
                    assert_eq!(value.observations.len(),1);
                    let row=&value.observations[0];
                    let gsc=case==61;
                    assert_eq!(row.evidence_basis,if gsc {MonitoringEvidenceBasisV1::ConfirmedGoogleSearchConsole} else {MonitoringEvidenceBasisV1::ConfirmedGoogleAnalytics});
                    assert_eq!(row.measurement.sample.value,if gsc {0.0} else {42.0});
                    assert_eq!(&serde_json::to_value(&row.measurement).unwrap()["provider_source"],if gsc {&gsc_locator} else {&ga_locator});
                },
                65|66=>{
                    let value:MonitoringObservationPageV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.observations.len(),1);
                    let row=&value.observations[0];
                    let gsc=case==65;
                    assert_eq!(row.evidence_basis,if gsc {MonitoringEvidenceBasisV1::ConfirmedGoogleSearchConsole} else {MonitoringEvidenceBasisV1::ConfirmedGoogleAnalytics});
                    assert_eq!(row.measurement.sample.value,if gsc {0.0} else {42.0});
                    assert_eq!(&serde_json::to_value(&row.measurement).unwrap()["provider_source"],if gsc {&gsc_locator} else {&ga_locator});
                },
                55|56=>{
                    let value:MonitoringPersistReceiptV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.newly_inserted,1);
                    assert_eq!(value.observations.len(),1);
                    let row=&value.observations[0];
                    assert_eq!(row.evidence_basis,MonitoringEvidenceBasisV1::ConfirmedGoogleCrux);
                    assert_eq!(row.measurement.sample.value,if case==56 {0.042} else {1250.0});
                    assert_eq!(serde_json::to_value(&row.measurement).unwrap()["provider_source"],crux_locator);
                },
                60=>{
                    let value:MonitoringObservationPageV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.observations.len(),1);
                    let row=&value.observations[0];
                    assert_eq!(row.evidence_basis,MonitoringEvidenceBasisV1::ConfirmedGoogleCrux);
                    assert_eq!(row.measurement.sample.value,0.042);
                    assert_eq!(serde_json::to_value(&row.measurement).unwrap()["provider_source"],crux_locator);
                },
                49|50=>{
                    let value:MonitoringPersistReceiptV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.newly_inserted,1);
                    assert_eq!(value.observations.len(),1);
                    let row=&value.observations[0];
                    assert_eq!(row.evidence_basis,MonitoringEvidenceBasisV1::ConfirmedGooglePageSpeed);
                    assert_eq!(row.measurement.sample.value,if case==50 {0.95} else {0.0});
                    assert_eq!(serde_json::to_value(&row.measurement).unwrap()["provider_source"],speed_locator);
                },
                54=>{
                    let value:MonitoringObservationPageV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.observations.len(),1);
                    let row=&value.observations[0];
                    assert_eq!(row.evidence_basis,MonitoringEvidenceBasisV1::ConfirmedGooglePageSpeed);
                    assert_eq!(row.measurement.sample.value,0.0);
                    assert_eq!(serde_json::to_value(&row.measurement).unwrap()["provider_source"],speed_locator);
                },
                44|45=>{
                    let value:MonitoringPersistReceiptV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.newly_inserted,1);
                    assert_eq!(value.observations.len(),1);
                    let row=&value.observations[0];
                    assert_eq!(row.evidence_basis,MonitoringEvidenceBasisV1::ConfirmedHttpProbe);
                    assert_eq!(row.measurement.sample.value,if case==45 {125.0} else {0.0});
                    assert_eq!(serde_json::to_value(&row.measurement).unwrap()["provider_source"],probe_locator);
                },
                48=>{
                    let value:MonitoringObservationPageV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.observations.len(),1);
                    let row=&value.observations[0];
                    assert_eq!(row.evidence_basis,MonitoringEvidenceBasisV1::ConfirmedHttpProbe);
                    assert_eq!(row.measurement.sample.value,0.0);
                    assert_eq!(serde_json::to_value(&row.measurement).unwrap()["provider_source"],probe_locator);
                    assert!(value.next_after_utc_seconds.is_none());
                },
                35|36=>{
                    let value:MonitoringPersistReceiptV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.newly_inserted,if case==35 {2} else {0});
                    assert_eq!(value.observations.len(),2);
                    assert!(value.observations.iter().all(|row|row.evidence_basis==MonitoringEvidenceBasisV1::CallerSupplied));
                    let stored:serde_json::Value=sqlx::query_scalar(
                        "SELECT receipt FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1 AND instance='one_step'")
                        .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                    assert_eq!(stored,serde_json::to_value(&value).unwrap());
                },
                37|38=>{
                    let value:MonitoringObservationPageV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.observations.len(),1);
                    assert_eq!(value.observations[0].measurement.sample.observed_at_utc_seconds,if case==37 {110} else {120});
                    assert_eq!(value.next_after_utc_seconds,if case==37 {Some(110)} else {None});
                },
                0=>{
                    let value:CmsReviewRequestV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.candidate.revision_hash,candidate_hash);
                    let materialized: (String,String) = sqlx::query_as(
                        "SELECT page_draft_key,revision_status FROM site.cms_page_revisions WHERE revision_id='native-cms-revision'")
                        .fetch_one(&pg.pool).await.unwrap();
                    assert_eq!(materialized,("native-cms-draft".into(),"review_required".into()));
                    let replay:(serde_json::Value,serde_json::Value,String)=sqlx::query_as(
                        "SELECT * FROM pipeline.execute_cms_effect_v1($1,$2,$3,$4,$5,$6,$7,$8)")
                        .bind(run_id).bind(&parent_run).bind(bytes)
                        .bind(&inputs[&PortId::from("revision")])
                        .bind(&inputs[&PortId::from("assessment")])
                        .bind(&candidate_hash).bind(None::<String>).bind(&document_id).fetch_one(&writer_pg).await.unwrap();
                    assert_eq!(replay.0,serde_json::to_value(&value).unwrap());
                    request=Some(value);
                },
                1=>{
                    let value:CmsDecisionReceiptV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.checked.request,request.clone().unwrap());
                    let replay:(serde_json::Value,serde_json::Value,String)=sqlx::query_as(
                        "SELECT * FROM pipeline.execute_cms_effect_v1($1,$2,$3,$4,$5,$6,$7,$8)")
                        .bind(run_id).bind(&parent_run).bind(bytes)
                        .bind(&inputs[&PortId::from("decision")]).bind(None::<Vec<u8>>)
                        .bind(None::<String>).bind("resolved").bind(None::<String>).fetch_one(&writer_pg).await.unwrap();
                    assert_eq!(replay.0,serde_json::to_value(&value).unwrap());
                    decision=Some(value);
                },
                2=>{
                    let value:CmsApprovedRevisionV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.revision,normalized);
                    assert_eq!(value.decision,decision.clone().unwrap());
                },
                20=>{
                    let value:BrowserObservationV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.source,BrowserObservationSourceV1::OfflineSnapshot{content_hash:browser_hash.clone()});
                    assert_eq!(value.url,"https://example.test/guide");
                    assert_eq!(value.viewport_width_css_px,360);
                    assert_eq!(value.viewport_height_css_px,800);
                    assert_eq!(value.document_scroll_width_css_px,Some(600));
                    assert_eq!(value.document_client_width_css_px,Some(360));
                    assert_eq!(value.images_missing_alt,Some(1));
                    assert!(value.http_status.is_none());
                    assert!(matches!((value.dom_content_loaded_ms,value.load_event_ms),
                        (Some(dom),Some(load)) if dom<=load));
                    assert_eq!(value.largest_contentful_paint_ms.is_some(),value.cumulative_layout_shift_millionths.is_some());
                    assert!(value.console_error_count.is_none());
                    assert!(value.request_failure_count.is_some());
                    eprintln!("CI_TEMPORAL_BROWSER_MEDIATED_METRICS=PASS");
                    eprintln!("CI_TEMPORAL_BROWSER_MEDIATED_TIMING=PASS");
                    assert!(matches!(browser_network_sentinel.accept(),Err(error) if error.kind()==std::io::ErrorKind::WouldBlock),
                        "offline browser must not connect even to an actual listening private endpoint");
                    eprintln!("CI_TEMPORAL_BROWSER_PRIVATE_NETWORK_DENIED=PASS");
                    eprintln!("CI_TEMPORAL_BROWSER_SNAPSHOT_OBSERVE=PASS");
                },
                25=>{
                    let value:BrowserObservationV1=serde_json::from_slice(&artifact.payload).unwrap();
                    assert_eq!(value.source,BrowserObservationSourceV1::OfflineDynamicSnapshot{content_hash:dynamic_hash.clone()});
                    assert_eq!(value.url,"https://example.test/guide");
                    assert_eq!(value.document_scroll_width_css_px,Some(731));
                    assert_eq!(value.images_missing_alt,Some(1));
                    assert_eq!(value.console_error_count,Some(1));
                    assert!(value.request_failure_count.is_some() && value.http_status.is_none());
                    assert!(matches!(browser_network_sentinel.accept(),Err(error) if error.kind()==std::io::ErrorKind::WouldBlock));
                },
                26=>{
                    let value:BrowserObservationV1=serde_json::from_slice(&artifact.payload).unwrap();
                    let BrowserObservationSourceV1::LiveDynamicPage{requested_url,content_hash,failed_resources,..}=&value.source else {panic!("expected real public dynamic source");};
                    assert_eq!(requested_url,"https://example.org/");
                    assert_eq!(value.url,"https://example.org/");
                    assert_eq!(content_hash.len(),64);
                    assert!(content_hash.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)));
                    assert_eq!(*failed_resources,0);
                    assert_eq!(value.http_status,Some(200));
                    assert_eq!(value.viewport_width_css_px,1280);
                    assert_eq!(value.viewport_height_css_px,800);
                    assert!(matches!((value.document_scroll_width_css_px,value.document_client_width_css_px),
                        (Some(scroll),Some(client)) if client>0 && scroll>=client));
                    assert!(matches!((value.dom_content_loaded_ms,value.load_event_ms),
                        (Some(dom),Some(load)) if dom<=load));
                    assert_eq!(value.largest_contentful_paint_ms.is_some(),value.cumulative_layout_shift_millionths.is_some());
                    assert!(value.console_error_count.is_some() && value.request_failure_count.is_some());
                    assert!(matches!(browser_network_sentinel.accept(),Err(error) if error.kind()==std::io::ErrorKind::WouldBlock));
                },
                24=>{
                    let value:BrowserObservationV1=serde_json::from_slice(&artifact.payload).unwrap();
                    let BrowserObservationSourceV1::LiveStaticPage{requested_url,content_hash,failed_resources,..}=&value.source else {panic!("expected real public static source");};
                    assert_eq!(requested_url,"https://example.org/");
                    assert_eq!(value.url,"https://example.org/");
                    assert_eq!(content_hash.len(),64);
                    assert!(content_hash.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)));
                    assert_eq!(*failed_resources,0);
                    assert_eq!(value.http_status,Some(200));
                    assert_eq!(value.viewport_width_css_px,360);
                    assert_eq!(value.viewport_height_css_px,800);
                    assert!(matches!((value.document_scroll_width_css_px,value.document_client_width_css_px),
                        (Some(scroll),Some(client)) if client>0 && scroll>=client));
                    assert!(matches!((value.dom_content_loaded_ms,value.load_event_ms),
                        (Some(dom),Some(load)) if dom<=load));
                    assert_eq!(value.largest_contentful_paint_ms.is_some(),value.cumulative_layout_shift_millionths.is_some());
                    assert!(value.console_error_count.is_none() && value.request_failure_count.is_some());
                    assert!(matches!(browser_network_sentinel.accept(),Err(error) if error.kind()==std::io::ErrorKind::WouldBlock));
                },
                _=>unreachable!(),
            }
            gate_a_pg_child_readback(&client, &contract.reference, &output).await;
            if publishing {
                let (stored,sha):(Vec<u8>,String)=sqlx::query_as(
                    "SELECT result_bytes,result_sha256 FROM pipeline.publishing_owner_results_v1 WHERE run_id=$1")
                    .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(stored,serde_json::to_vec(&output.owner_results[&"one_step".into()]).unwrap());
                let expected_sha:String=sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
                    .bind(&stored).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(sha,expected_sha);
            }
        } else {
            assert!(result.is_err(),"forged, unadmitted or stale operation must fail");
        }
        if publishing {
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_owner_results_v1 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(count,if succeeds {1} else {0});
            if matches!(case,21|22|23|27) {
                // A granted run must reach the durable owner attempt.
                // An ungranted run must never obtain an effect permit.
                let attempts:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_owner_attempts_v1 WHERE run_id=$1")
                    .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(attempts,if granted {1} else {0});
                if case==21 {
                    assert!(matches!(browser_network_sentinel.accept(),Err(error) if error.kind()==std::io::ErrorKind::WouldBlock));
                    eprintln!("CI_TEMPORAL_BROWSER_UNGRANTED_OBSERVE_DENIED=PASS");
                }
                assert!(!files.release_root.join("public").exists());
                let counts:(i64,i64,i64)=sqlx::query_as(
                    "SELECT (SELECT count(*) FROM pipeline.publishing_delivery_attempts_v1),
                     (SELECT count(*) FROM pipeline.publishing_verification_receipts_v1),
                     (SELECT count(*) FROM pipeline.publishing_rollback_attempts_v1)")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(counts,(0,0,0));
            }
        }
        for history in replay_histories {
        fs::write(&files.history,history).unwrap();
        let mut replay_command=Command::new(if google {&google_bin} else if paid {&paid_bin} else if publishing {&publishing_bin} else {&worker_bin});
        if google || paid { replay_command.arg("--replay-history"); }
        else if publishing {
            replay_command.args(["--publishing-owner","--replay-history",contract.owner.as_str()]);
        } else { replay_command.arg("--replay-owner-history"); }
        let replay=replay_command.arg(&files.history)
            .env_remove("PG_CMS_REVIEW_DATABASE_URL_FILE").env_remove("PG_EFFECT_WORKER_DATABASE_URL")
            .env_remove("PUBLISHING_AUTHORITY_DATABASE_URL_FILE").env_remove("DATABASE_URL")
            .env_remove("GOOGLE_OWNER_DATABASE_URL").env_remove("DATAFORSEO_OWNER_DATABASE_URL_FILE")
            .env_remove("PG_MONITORING_WRITER_DATABASE_URL_FILE")
            .env_remove("PG_MONITORING_READER_DATABASE_URL_FILE")
            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"native SDK replay failed: {}",String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains(if google {
            "CI_TEMPORAL_GOOGLE_OWNER_REPLAY=PASS"
        } else if paid {
            "CI_TEMPORAL_DATAFORSEO_OWNER_REPLAY=PASS"
        } else if publishing {
            "CI_TEMPORAL_PUBLISHING_OWNER_REPLAY=PASS"
        } else { "CI_TEMPORAL_PG_OWNER_REPLAY=PASS" }));
        }
        if google {
            if matches!(case,42|43) {
                eprintln!("CI_TEMPORAL_GOOGLE_INSTALLED_POLICY_DENIED_NO_SEND_BOTH_REPLAYS=PASS case={case}");
            } else {
                eprintln!("CI_TEMPORAL_GOOGLE_ADMITTED_NO_CREDENTIAL_NO_SEND_BOTH_REPLAYS=PASS operation={}",contract.reference.id.as_str());
            }
        }
        if succeeds || publishing || google || monitoring || paid {
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
        }
        if succeeds && matches!(case,35|36) {
            gate_a_pg_evidence(&contract.reference,"sql_receipt_readback_and_execution_replay");
        }
        if succeeds && publishing {
            gate_a_pg_evidence(&contract.reference,"sql_receipt_readback_and_execution_replay");
        }
        if case==24 {
            gate_a_pg_evidence(&contract.reference,"public_https_browser_mediated_sql_child_both_replays");
            eprintln!("CI_TEMPORAL_BROWSER_PUBLIC_STATIC_OBSERVE=PASS");
        }
        if case==25 {
            gate_a_pg_evidence(&contract.reference,"native_dynamic_browser_sql_child_both_replays");
            eprintln!("CI_TEMPORAL_BROWSER_DYNAMIC_SNAPSHOT_OBSERVE=PASS");
        }
        if case==26 {
            gate_a_pg_evidence(&contract.reference,"public_https_browser_dynamic_sql_child_both_replays");
            eprintln!("CI_TEMPORAL_BROWSER_PUBLIC_DYNAMIC_OBSERVE=PASS");
            eprintln!("CI_TEMPORAL_BROWSER_PUBLIC_VIEWPORTS=PASS static_360 dynamic_1280");
        }
        gate_a_pg_evidence(&contract.reference, if succeeds {
            "execution_replay_after_typed_fixture_checks"
        } else {
            "native_effect_refused_execution_replay"
        });
    }
    let monitoring_counts:(i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM monitoring.series_observations_v1),
            (SELECT count(*) FROM monitoring.observation_write_receipts_v1)")
        .fetch_one(&pg.pool).await.unwrap();
    assert_eq!(monitoring_counts,(12,12));
    eprintln!("CI_TEMPORAL_MONITORING_MONTHLY_DEMAND=PASS caller_supplied readback false_provider_locator_denied");
    eprintln!("CI_TEMPORAL_MONITORING_SERP_RANK=PASS caller_supplied readback false_provider_locator_denied");
    eprintln!("CI_TEMPORAL_MONITORING_GOOGLE_REPORT_PROJECTION=PASS sql_fixture all_six_metrics period zero no_data coverage grouped_refusal readback");
    eprintln!("CI_TEMPORAL_MONITORING_CRUX_RECEIPT_PROJECTION=PASS sql_fixture p75 period target device missing metric readback");
    eprintln!("CI_TEMPORAL_MONITORING_PAGESPEED_RECEIPT_PROJECTION=PASS sql_fixture zero null score segment scope readback");
    eprintln!("CI_TEMPORAL_MONITORING_PROBE_RECEIPT_PROJECTION=PASS sql_fixture non_success latency readback forged_value_hash_scope_denied");
    // The same native Start compiler and installed policy must also handle
    // repeated writes and reads inside one DAG, not only isolated runs.
    {
        use planning_contracts::monitoring::{MonitoringPersistRequestV1,MonitoringQueryRequestV1};
        use postgres_store::monitoring_observations::{persist,MonitoringRun};
        use serde_json::{json,Value};

        let run_id=Uuid::new_v4();
        let scope=json!({"tenant_id":tenant,"context_key":context});
        let identity=json!({"subject":"https://example.test/","segment":"dag","metric":"search_console_position"});
        let sample=|time,value|json!({"sample":{"observed_at_utc_seconds":time,"value":value},
            "declared_source_reference":null});
        let first=json!({"scope":scope,"identity":identity,"measurements":[sample(130,5.0)]});
        let second=json!({"scope":scope,"identity":identity,"measurements":[sample(130,5.0),sample(140,6.0)]});
        let query=|after:Option<i64>|json!({"scope":scope,"identity":identity,
            "start_utc_seconds":100,"end_utc_seconds":200,
            "page":{"limit":1,"after_utc_seconds":after}});
        let persist_op=PersistMonitoringObservationsV1::contract().reference;
        let query_op=QueryMonitoringObservationsV1::contract().reference;
        let q1=query(None);
        let q2=query(Some(130));
        let recipe=json!({"steps":[
            {"id":"write1","operation":persist_op,"inputs":{"input":{"kind":"literal","value":first}},"after":[]},
            {"id":"write2","operation":persist_op,"inputs":{"input":{"kind":"literal","value":second}},"after":["write1"]},
            {"id":"read1","operation":query_op,"inputs":{"input":{"kind":"literal","value":q1}},"after":["write2"]},
            {"id":"read2","operation":query_op,"inputs":{"input":{"kind":"literal","value":q2}},"after":["read1"]}
        ]});
        let native_bin=parent_bin.with_file_name("temporal_orchestrator_native_policy");
        let native_command=|request_id:Uuid| {
            let mut command=Command::new(&native_bin);
            command.env("ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE","true")
                .env("SITE_ARCHITECT_DIRECT_PURE_TENANT_ID",tenant)
                .env("SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID",request_id.to_string())
                .env("SITE_ARCHITECT_NATIVE_MCP_SUBJECT","ci-cms-editor")
                .env("SITE_ARCHITECT_NATIVE_POLICY_CONTEXT",context)
                .env("SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE",&files.policy_dsn)
                .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
                .env("TEMPORAL_URL",&temporal.temporal_url)
                .env("TEMPORAL_NAMESPACE",&temporal.namespace)
                .env_remove("DATABASE_URL");
            command
        };
        let start=|request_id:Uuid,recipe:&Value| {
            let mut child=native_command(request_id).arg("--start-pure-recipe")
                .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(&serde_json::to_vec(recipe).unwrap()).unwrap();
            child.wait_with_output().unwrap()
        };
        let started=start(run_id,&recipe);
        assert!(started.status.success(),"native monitoring DAG Start failed: {}",String::from_utf8_lossy(&started.stderr));
        let reply:Value=serde_json::from_slice(&started.stdout).unwrap();
        assert_eq!(reply["status"],"accepted");
        let repeated=start(run_id,&recipe);
        assert!(!repeated.status.success());
        assert!(String::from_utf8_lossy(&repeated.stderr).contains("request_already_recorded"));
        let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
        assert_eq!(reply["parent_workflow_id"],parent);
        let handle=client.get_workflow_handle::<UntypedWorkflow>(parent);
        let parent_run=handle.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
        let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap().unwrap();
        let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(receipt.order,vec!["write1".into(),"write2".into(),"read1".into(),"read2".into()]);
        let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
        let parent_bytes=events.iter().find_map(|e|match &e.attributes {
            Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(&a.input.as_ref().unwrap().payloads[0].data),
            _=>None,
        }).unwrap();
        let run:OperationDagRunV6=serde_json::from_slice(parent_bytes).unwrap();
        assert_eq!(run.plan.nodes.len(),4);
        assert_eq!(run.plan.allowed_effects.len(),2);
        let write1:MonitoringPersistReceiptV1=serde_json::from_slice(&receipt.artifacts[&"produced:write1:output".into()].payload).unwrap();
        let write2:MonitoringPersistReceiptV1=serde_json::from_slice(&receipt.artifacts[&"produced:write2:output".into()].payload).unwrap();
        let first_request:MonitoringPersistRequestV1=serde_json::from_value(first.clone()).unwrap();
        let second_request:MonitoringPersistRequestV1=serde_json::from_value(second).unwrap();
        write1.validate_for(&first_request,&receipt.owner_results[&"write1".into()].dispatch_execution_key).unwrap();
        write2.validate_for(&second_request,&receipt.owner_results[&"write2".into()].dispatch_execution_key).unwrap();
        assert_eq!(write1.newly_inserted,1);
        assert_eq!(write2.newly_inserted,1);
        assert_eq!(write1.observations[0],write2.observations[0]);
        assert_ne!(write1.dispatch_key,write2.dispatch_key);
        for (id,input,time,next) in [("read1",q1,130,Some(130)),("read2",q2,140,None)] {
            let page:MonitoringObservationPageV1=serde_json::from_slice(
                &receipt.artifacts[&operation_protocol::ArtifactId::from(format!("produced:{id}:output").as_str())].payload).unwrap();
            let request:MonitoringQueryRequestV1=serde_json::from_value(input).unwrap();
            page.validate_for(&request).unwrap();
            assert_eq!(page.observations.len(),1);
            assert_eq!(page.observations[0].measurement.sample.observed_at_utc_seconds,time);
            assert_eq!(page.next_after_utc_seconds,next);
            assert_eq!(page.observations[0],write2.observations[if time==130 {0} else {1}]);
        }
        let stored:Vec<(String,String,Value)>=sqlx::query_as(
            "SELECT instance,dispatch_key,receipt FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1 ORDER BY instance")
            .bind(run_id).fetch_all(&pg.pool).await.unwrap();
        assert_eq!(stored,vec![
            ("write1".into(),write1.dispatch_key.clone(),serde_json::to_value(&write1).unwrap()),
            ("write2".into(),write2.dispatch_key.clone(),serde_json::to_value(&write2).unwrap()),
        ]);
        let first_bytes=serde_json::to_vec(&first).unwrap();
        let repeat=|instance| MonitoringRun {
            run_id,instance,parent_run:&parent_run,parent_start:parent_bytes,
            input_bytes:&first_bytes,dispatch_key:&write1.dispatch_key,
        };
        let writer_pool=pool_for(monitoring_writer);
        assert_eq!(persist(&writer_pool,&first_request,repeat("write1")).await.unwrap(),write1);
        assert!(persist(&writer_pool,&first_request,repeat("write2")).await.is_err());
        assert!(persist(&writer_pool,&first_request,repeat("missing")).await.is_err());
        let counts:(i64,i64,i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM monitoring.series_observations_v1),
                    (SELECT count(*) FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(counts,(14,2,0,0));
        let observed=native_command(run_id).arg("--read-pure-run").output().unwrap();
        assert!(observed.status.success(),"native monitoring History read failed: {}",String::from_utf8_lossy(&observed.stderr));
        let observed:Value=serde_json::from_slice(&observed.stdout).unwrap();
        assert_eq!(observed["history_receipt_plan_consistency_verified"],true);
        assert_eq!(observed["receipt"],serde_json::to_value(&receipt).unwrap());
        eprintln!("CI_NATIVE_MONITORING_DAG=PASS repeated_write_read exact_node_receipt no_approval_no_grant");

        // A new native Start composes actual persisted pages, not JSON
        // manufactured by this fixture. Both inputs must be Produced.
        let query_window=|start,end|json!({"scope":scope,"identity":identity,
            "start_utc_seconds":start,"end_utc_seconds":end,
            "page":{"limit":10,"after_utc_seconds":null}});
        let baseline=query_window(100,140);
        let current=query_window(140,200);
        let comparison_recipe=json!({"steps":[
            {"id":"baseline","operation":query_op,"inputs":{"input":{"kind":"literal","value":baseline}},"after":[]},
            {"id":"current","operation":query_op,"inputs":{"input":{"kind":"literal","value":current}},"after":[]},
            {"id":"compare","operation":compare_op,"inputs":{
                "baseline":{"kind":"produced","step":"baseline","port":"output"},
                "current":{"kind":"produced","step":"current","port":"output"}},"after":[]}
        ]});
        let comparison_id=Uuid::new_v4();
        let started=start(comparison_id,&comparison_recipe);
        assert!(started.status.success(),"native monitoring comparison Start failed: {}",String::from_utf8_lossy(&started.stderr));
        let reply:Value=serde_json::from_slice(&started.stdout).unwrap();
        assert_eq!(reply["status"],"accepted");
        let parent=operation_dag_parent_workflow_id_v2(&comparison_id.to_string());
        assert_eq!(reply["parent_workflow_id"],parent);
        let handle=client.get_workflow_handle::<UntypedWorkflow>(parent);
        let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap().unwrap();
        let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
        assert_eq!(receipt.order.len(),3);
        assert_eq!(receipt.order.last().unwrap().as_str(),"compare");
        for (id,input,value) in [("baseline",baseline,5.0),("current",current,6.0)] {
            let artifact=operation_protocol::ArtifactId::from(format!("produced:{id}:output").as_str());
            let page:MonitoringObservationPageV1=serde_json::from_slice(&receipt.artifacts[&artifact].payload).unwrap();
            let request:MonitoringQueryRequestV1=serde_json::from_value(input).unwrap();
            page.validate_for(&request).unwrap();
            assert_eq!(page.next_after_utc_seconds,None);
            assert_eq!(page.observations.len(),1);
            assert_eq!(page.observations[0].measurement.sample.value,value);
            assert_eq!(receipt.produced_evidence[&artifact].producer.as_str(),id);
        }
        let assessment:Value=serde_json::from_slice(&receipt.artifacts[&"produced:compare:output".into()].payload).unwrap();
        assert_eq!(assessment["assessment"]["baseline"]["sample_mean"],5.0);
        assert_eq!(assessment["assessment"]["current"]["sample_mean"],6.0);
        assert_eq!(assessment["assessment"]["absolute_change"],1.0);
        assert_eq!(assessment["assessment"]["relative_change_ratio"],0.2);
        assert_eq!(assessment["row_basis"],"caller_supplied");
        assert_eq!(assessment["comparison_kind"],"observed_sample_means");
        for (id,lineage) in [("baseline","baseline_lineage"),("current","current_lineage")] {
            let artifact=operation_protocol::ArtifactId::from(format!("produced:{id}:output").as_str());
            let page:MonitoringObservationPageV1=serde_json::from_slice(&receipt.artifacts[&artifact].payload).unwrap();
            assert_eq!(assessment[lineage]["query"],serde_json::to_value(&page.request).unwrap());
            assert_eq!(assessment[lineage]["queried_at_utc_seconds"],page.observed_at_utc_seconds);
            let row=&page.observations[0];
            assert_eq!(assessment[lineage]["observations"][0]["sample"],serde_json::to_value(&row.measurement.sample).unwrap());
            assert_eq!(assessment[lineage]["observations"][0]["first_dispatch_key"],row.first_dispatch_key);
            assert_eq!(assessment[lineage]["observations"][0]["stored_at_utc_seconds"],row.stored_at_utc_seconds);
        }
        let observed=native_command(comparison_id).arg("--read-pure-run").output().unwrap();
        assert!(observed.status.success(),"native comparison History read failed: {}",String::from_utf8_lossy(&observed.stderr));
        let observed:Value=serde_json::from_slice(&observed.stdout).unwrap();
        assert_eq!(observed["history_receipt_plan_consistency_verified"],true);
        assert_eq!(observed["receipt"],serde_json::to_value(&receipt).unwrap());
        eprintln!("CI_NATIVE_MONITORING_PAGE_COMPOSITION=PASS postgres_query_two_produced_ports_history_verified");

        let revision_op=planning_contracts::monitoring::ResolveMonitoringRevisionV1::contract().reference;
        let revision_request=json!({"scope":scope,"identity":first_request.identity,"observed_at_utc_seconds":130});
        let probe_revision=json!({"scope":scope,"identity":{"subject":"https://example.org/",
            "segment":"https_probe","metric":"http_probe_availability"},"observed_at_utc_seconds":100});
        let aggregate_revision=json!({"scope":scope,"identity":{"subject":gsc_subject,
            "segment":gsc_segment,"metric":"search_console_clicks"},"observed_at_utc_seconds":speed_time+2});
        let revision_recipe=json!({"steps":[
            {"id":"revision","operation":revision_op,"inputs":{"input":{"kind":"literal","value":revision_request}},"after":[]},
            {"id":"probe_revision","operation":revision_op,"inputs":{"input":{"kind":"literal","value":probe_revision}},"after":[]},
            {"id":"aggregate_revision","operation":revision_op,"inputs":{"input":{"kind":"literal","value":aggregate_revision}},"after":[]}
        ]});
        let revision_run=Uuid::new_v4();
        let started=start(revision_run,&revision_recipe);
        assert!(started.status.success(),"revision association Start failed: {}",String::from_utf8_lossy(&started.stderr));
        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&revision_run.to_string()));
        let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap().unwrap();
        let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
        Box::pin(observe_native_receipt(&client,&receipt)).await;
        let association:planning_contracts::monitoring::MonitoringRevisionObservationV1=
            serde_json::from_slice(&receipt.artifacts[&"produced:revision:output".into()].payload).unwrap();
        let request:planning_contracts::monitoring::MonitoringRevisionRequestV1=serde_json::from_value(revision_request).unwrap();
        association.validate_for(&request).unwrap();
        assert_eq!(association.observation,write1.observations[0]);
        assert_eq!(association.association,planning_contracts::monitoring::MonitoringRevisionAssociationV1::UnconfirmedObservation);
        for (id,input,expected) in [
            ("probe_revision",probe_revision,planning_contracts::monitoring::MonitoringRevisionAssociationV1::NoConfirmedRelease),
            ("aggregate_revision",aggregate_revision,planning_contracts::monitoring::MonitoringRevisionAssociationV1::NotPageInstant)
        ] {
            let artifact=operation_protocol::ArtifactId::from(format!("produced:{id}:output").as_str());
            let output:planning_contracts::monitoring::MonitoringRevisionObservationV1=
                serde_json::from_slice(&receipt.artifacts[&artifact].payload).unwrap();
            let request:planning_contracts::monitoring::MonitoringRevisionRequestV1=
                serde_json::from_value(input).unwrap();
            output.validate_for(&request).unwrap();
            assert_eq!(output.association,expected);
        }
        let private_call="SELECT pipeline.monitoring_revision_at_v1($1,$2,$3,$4,$5)";
        assert!(sqlx::query_scalar::<_,Value>(private_call).bind(tenant).bind(context)
            .bind("https://example.org/").bind(100_i64).bind("confirmed_http_probe")
            .fetch_one(&pool_for(monitoring_reader)).await.is_err());
        eprintln!("CI_NATIVE_MONITORING_REVISION_REFUSALS=PASS unconfirmed no_release aggregate private_helper_denied");

        // Exercise the real compiled recipe with a valid Produced edge for
        // every Google and fresh DataForSEO monitoring source. No credentials
        // are installed; the existing paid fixture also exhausts the budget.
        // A provider refusal must stop the graph before either projection
        // execution or persistence; a syntactically valid graph is not data.
        Box::pin(async {
            use operation_protocol::{
                owner_validation_child_workflow_id_v1, OwnerValidationRequestV1,
                OwnerValidationResultV1, OwnerInvocationV1, TemporalExecutionIdentityV4,
            };
            for (google_index,paid_id,projection,metric) in [
                (Some(0),"","monitoring.projection.search_console","clicks"),
                (Some(4),"","monitoring.projection.analytics","sessions"),
                (Some(5),"","monitoring.projection.page_speed","performance"),
                (Some(6),"","monitoring.projection.crux","lcp_ms"),
                (None,"dataforseo.google_organic.search","monitoring.projection.dataforseo_rank","rank"),
                (None,"dataforseo.keyword_ideas.discover","monitoring.projection.dataforseo_ideas","monthly"),
                (None,"dataforseo.keyword_metrics.query","monitoring.projection.dataforseo_metrics","monthly"),
            ] {
                let id=Uuid::new_v4();
                let is_paid=google_index.is_none();
                let (provider,input,selection,provider_output)=if let Some(index)=google_index {
                    let (provider_id,_,input)=&google_cases[index];
                    let provider=google_contract_list.iter().find(|c|
                        c.reference.id.as_str()==*provider_id).unwrap();
                    (provider,input.clone(),json!({"scope":scope,"metric":metric}),"output")
                } else {
                    let provider=&paid_contracts[paid_id];
                    let paid_scope=json!({"tenant_id":tenant,"run_id":id.to_string()});
                    let rank=metric=="rank";
                    let (input,selection)=if rank {
                        (json!({"schema_revision":2,"scope":paid_scope,"keyword":"fixture kitchen",
                            "location_code":2840,"language_code":"en","depth":10,
                            "target":{"device":"mobile","os":"android"},"max_cost_usd_micros":10000}),
                         json!({"kind":"organic_rank","url":"https://example.org/"}))
                    } else {
                        let mut input=json!({"schema_revision":1,"target":{"scope":paid_scope,
                            "location_code":2840,"language_code":"en","search_partners":false,
                            "period":{"from":{"year":2026,"month":10},"through":{"year":2026,"month":10}},
                            "max_cost_usd_micros":10000}});
                        input[if paid_id=="dataforseo.keyword_ideas.discover" {"seed_keywords"} else {"keywords"}]
                            =json!(["fixture kitchen"]);
                        (input,json!({"kind":"monthly_demand","keyword":"fixture kitchen","year":2026,"month":10}))
                    };
                    (provider,input,json!({"scope":scope,"selection":selection}),
                        if rank {"organic_serp"} else {"output"})
                };
                let source_port=provider.inputs.keys().next().unwrap();
                assert_eq!(provider.inputs.len(),1);
                let entries=if is_paid {monitoring_entries} else {seo_entries};
                let entry=entries.iter().find(|e|
                    e["contract"]["reference"]["id"]==projection).unwrap();
                let project:operation_protocol::OperationContract=
                    serde_json::from_value(entry["contract"].clone()).unwrap();
                assert_eq!(project.inputs[&PortId::from("observation")],
                    provider.outputs[&PortId::from(provider_output)]);
                assert_eq!(project.outputs[&PortId::from("output")],
                    PersistMonitoringObservationsV1::contract().inputs[&PortId::from("input")]);
                // Earlier independent cases set the exact egress policy.
                // Refresh only its fixture expiry, not host/resource rights.
                if let Some(index)=google_index {
                    let (_,resource,_)=&google_cases[index];
                    let policy=sqlx::query("UPDATE pipeline.google_owner_policies_v1
                        SET expires_at=clock_timestamp()+interval '5 minutes'
                        WHERE role_name=$1::name AND tenant_id=$2 AND context_key=$3 AND operation_id=$4
                          AND resource=$5")
                        .bind(google_writer).bind(tenant).bind(context).bind(provider.reference.id.as_str())
                        .bind(resource).execute(&pg.pool).await.unwrap();
                    assert_eq!(policy.rows_affected(),1,"refresh only the exact Google resource");
                }
                let graph=json!({"steps":[
                    {"id":"source","operation":provider.reference,"inputs":{
                        (source_port.as_str()):{"kind":"literal","value":input}},"after":[]},
                    {"id":"project","operation":project.reference,"inputs":{
                        "selection":{"kind":"literal","value":selection},
                        "observation":{"kind":"produced","step":"source","port":provider_output}},"after":[]},
                    {"id":"persist","operation":persist_op,"inputs":{
                        "input":{"kind":"produced","step":"project","port":"output"}},"after":[]}
                ]});
                let started=start(id,&graph);
                assert!(started.status.success(),"Provider projection {projection} Start: {}",
                    String::from_utf8_lossy(&started.stderr));
                let parent_id=operation_dag_parent_workflow_id_v2(&id.to_string());
                let handle=client.get_workflow_handle::<UntypedWorkflow>(parent_id.clone());
                let result=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                assert!(result.is_err(),"uncredentialed or over-budget provider graph must refuse");
                let parent=TemporalExecutionIdentityV4 {workflow_id:parent_id,
                    run_id:handle.describe(WorkflowDescribeOptions::builder().build())
                        .await.unwrap().run_id().to_owned()};
                let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events().await.unwrap();
                let start_event=events.iter().find_map(|e|match &e.attributes {
                    Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
                }).unwrap();
                let run:OperationDagRunV6=serde_json::from_slice(
                    &start_event.input.as_ref().unwrap().payloads[0].data).unwrap();
                assert_eq!(run.plan.nodes.len(),3);
                let instance=operation_protocol::OperationInstanceId::from("project");
                let validation_id=owner_validation_child_workflow_id_v1(&parent,&run.plan.hash,&instance);
                let validation=client.get_workflow_handle::<UntypedWorkflow>(validation_id);
                let history=validation.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .to_json().await.unwrap();
                let decoded:History=serde_json::from_slice(&history).unwrap();
                let Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=&decoded.events[0].attributes
                    else {panic!("expected projection preflight Start")};
                let request:OwnerValidationRequestV1=serde_json::from_slice(
                    &a.input.as_ref().unwrap().payloads[0].data).unwrap();
                request.verify_against_run(&run).unwrap();
                assert_eq!(request.parent,parent);
                assert_eq!(request.instance,instance);
                assert_eq!(request.operation,project.reference);
                assert_eq!(request.produced_input_ports,BTreeSet::from([PortId::from("observation")]));
                assert!(scheduled_temporal_activities(&history).is_empty());
                let validated:OwnerValidationResultV1=validation.get_result(WorkflowGetResultOptions::default())
                    .await.unwrap().to_value(&PayloadConverter::serde_json());
                validated.verify_success(&request).unwrap();
                let execution=events.iter().filter_map(|event|match &event.attributes {
                    Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                        if a.workflow_id.starts_with("alegria-owner-operation-v2-")=>Some(a),
                    _=>None,
                }).collect::<Vec<_>>();
                assert_eq!(execution.len(),1,"provider failure must prevent downstream execution");
                let source_child=client.get_workflow_handle::<UntypedWorkflow>(execution[0].workflow_id.clone());
                let failed_history=source_child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .to_json().await.unwrap();
                let failed:History=serde_json::from_slice(&failed_history).unwrap();
                let Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=&failed.events[0].attributes
                    else {panic!("expected provider execution Start")};
                let invocation:OwnerInvocationV1=serde_json::from_slice(
                    &a.input.as_ref().unwrap().payloads[0].data).unwrap();
                assert_eq!(invocation.parent,parent);
                assert_eq!(invocation.checked_dispatch.instance.as_str(),"source");
                assert_eq!(invocation.checked_dispatch.operation,provider.reference);
                if is_paid {
                    // This is the actual native compiler's sealed command,
                    // not a manually assembled SQL-only provider fixture.
                    let bound=&invocation.bound_inputs[source_port].artifact.payload;
                    assert_eq!(&invocation.command_bytes,bound);
                    assert_eq!(run.owner_commands[&"source".into()].command_bytes,*bound);
                    assert_eq!(serde_json::from_slice::<Value>(bound).unwrap(),input);
                    assert_owner_failure_code(&failed_history,"dataforseo.paid.budget_denied");
                    let counts:(i64,i64)=sqlx::query_as("SELECT
                        (SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 at
                            JOIN pipeline.dataforseo_paid_owner_admissions_v2 a USING(admission_id) WHERE a.run_id=$1)")
                        .bind(id).fetch_one(&pg.pool).await.unwrap();
                    assert_eq!(counts,(0,0));
                } else {
                    assert_owner_failure_code(&failed_history,"google.credential_unavailable");
                    let counts:(i64,i64)=sqlx::query_as("SELECT
                        (SELECT count(*) FROM pipeline.google_owner_attempts_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.google_owner_results_v1 WHERE run_id=$1)")
                        .bind(id).fetch_one(&pg.pool).await.unwrap();
                    assert_eq!(counts,(0,0));
                }
                let counts:(i64,i64,i64)=sqlx::query_as("SELECT
                    (SELECT count(*) FROM pipeline.site_architect_produced_inputs_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1)")
                    .bind(id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(counts,(0,0,0));
                for (binary,replay_flag,bytes,marker) in [
                    (if is_paid {&worker_bin} else {&seo_bin},
                        if is_paid {"--replay-owner-history"} else {"--replay-history"},history,
                        if is_paid {"CI_TEMPORAL_PG_OWNER_REPLAY=PASS"} else {"CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS"}),
                    (if is_paid {&paid_bin} else {&google_bin},"--replay-history",failed_history,
                        if is_paid {"CI_TEMPORAL_DATAFORSEO_OWNER_REPLAY=PASS"} else {"CI_TEMPORAL_GOOGLE_OWNER_REPLAY=PASS"}),
                ] {
                    fs::write(&files.history,bytes).unwrap();
                    let replay=Command::new(binary).arg(replay_flag).arg(&files.history)
                        .env("WORKER_BUILD_ID",&build)
                        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
                        .env_remove("DATABASE_URL").env_remove("GOOGLE_OWNER_DATABASE_URL")
                        .env_remove("GSC_ACCESS_TOKEN").env_remove("GSC_WRITE_ACCESS_TOKEN")
                        .env_remove("GA4_ACCESS_TOKEN").env_remove("PAGESPEED_API_KEY").env_remove("CRUX_API_KEY")
                        .env_remove("GOOGLE_CLIENT_ID").env_remove("GOOGLE_CLIENT_SECRET").env_remove("GOOGLE_REFRESH_TOKEN")
                        .env_remove("DATAFORSEO_AUTHORIZATION")
                        .env_remove("DATAFORSEO_OWNER_DATABASE_URL_FILE").env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE")
                        .env_remove("PG_EFFECT_WORKER_DATABASE_URL").env_remove("PG_MONITORING_READER_DATABASE_URL_FILE")
                        .env_remove("PG_MONITORING_WRITER_DATABASE_URL_FILE")
                        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
                    assert!(replay.status.success(),"Provider projection {projection} replay: {}",
                        String::from_utf8_lossy(&replay.stderr));
                    assert!(String::from_utf8_lossy(&replay.stdout).contains(marker));
                }
                gate_a_pg_evidence(&project.reference,"validate_only_readback_and_replay");
                if is_paid {
                    eprintln!("CI_NATIVE_DATAFORSEO_MONITORING_REFUSAL=PASS projection={projection} exact_command produced_preflight budget_refused no_measurement");
                } else {
                    eprintln!("CI_NATIVE_GOOGLE_MONITORING_REFUSAL=PASS projection={projection} produced_preflight provider_refused no_measurement");
                }
            }
        }).await;

        // The remaining two paid research contracts must also work through
        // the normal native compiler. The shared daily budget still has
        // only 5000 micros available after the earlier SQL-only fixture.
        // Neither request may reach provider configuration or a POST.
        Box::pin(async {
            use operation_protocol::OwnerInvocationV1;
            for operation in ["dataforseo.competitor_domains.discover","dataforseo.backlinks_summary.read"] {
                let id=Uuid::new_v4();
                let paid_scope=json!({"tenant_id":tenant,"run_id":id.to_string()});
                let input=if operation=="dataforseo.competitor_domains.discover" {
                    json!({"schema_revision":1,"scope":paid_scope,"domain":"example.org",
                        "location_code":2840,"language_code":"en","item_types":["organic"],
                        "limit":10,"offset":0,"max_rank_group":10,"exclude_top_domains":true,
                        "max_cost_usd_micros":10000})
                } else {
                    json!({"schema_revision":1,"scope":paid_scope,"target":{"kind":"domain","value":"example.org"},
                        "include_subdomains":true,"include_indirect_links":false,
                        "exclude_internal_backlinks":true,"status":"live","rank_scale":"one_hundred",
                        "max_cost_usd_micros":10000})
                };
                let contract=&paid_contracts[operation];
                let recipe=json!({"steps":[{"id":"source","operation":contract.reference,
                    "inputs":{"input":{"kind":"literal","value":input}},"after":[]}]});
                let started=start(id,&recipe);
                assert!(started.status.success(),"Research {operation} Start: {}",
                    String::from_utf8_lossy(&started.stderr));
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&id.to_string()));
                let result=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                assert!(result.is_err(),"over-budget research must refuse");
                let parent_run=handle.describe(WorkflowDescribeOptions::builder().build())
                    .await.unwrap().run_id().to_owned();
                let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events().await.unwrap();
                let parent_start=events.iter().find_map(|e|match &e.attributes {
                    Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),_=>None,
                }).unwrap();
                let run:OperationDagRunV6=serde_json::from_slice(
                    &parent_start.input.as_ref().unwrap().payloads[0].data).unwrap();
                assert_eq!(run.plan.nodes.len(),1);
                assert_eq!(run.plan.nodes[0].operation,contract.reference);
                let children=events.iter().filter_map(|e|match &e.attributes {
                    Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>
                        a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
                    _=>None,
                }).collect::<Vec<_>>();
                assert_eq!(children.len(),2);
                let validation=children.iter().find(|id|id.starts_with("alegria-owner-validate-v1-")).unwrap();
                let validation_history=gate_a_validation_history(&client,&run,&parent_run,validation).await;
                let execution=children.iter().find(|id|id.starts_with("alegria-owner-operation-v2-")).unwrap();
                let child=client.get_workflow_handle::<UntypedWorkflow>(execution.clone());
                let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .to_json().await.unwrap();
                let decoded:History=serde_json::from_slice(&history).unwrap();
                let Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=&decoded.events[0].attributes
                    else {panic!("expected research Child Start")};
                let invocation:OwnerInvocationV1=serde_json::from_slice(
                    &a.input.as_ref().unwrap().payloads[0].data).unwrap();
                assert_eq!(invocation.parent.run_id,parent_run);
                assert_eq!(invocation.checked_dispatch.operation,contract.reference);
                assert_eq!(invocation.checked_dispatch.plan_hash,run.plan.hash);
                let bound=&invocation.bound_inputs[&PortId::from("input")].artifact.payload;
                assert_eq!(&invocation.command_bytes,bound);
                assert_eq!(&run.owner_commands[&"source".into()].command_bytes,bound);
                assert_eq!(serde_json::from_slice::<Value>(bound).unwrap(),input);
                assert_eq!(scheduled_temporal_activities(&history),
                    vec!["DataForSeoActivities::materialize_installed_paid_v1".to_string()]);
                assert_owner_failure_code(&history,"dataforseo.paid.budget_denied");
                let counts:(i64,i64,i64)=sqlx::query_as("SELECT
                    (SELECT count(*) FROM pipeline.dataforseo_paid_owner_admissions_v2 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.dataforseo_paid_owner_attempts_v2 at
                        JOIN pipeline.dataforseo_paid_owner_admissions_v2 a USING(admission_id) WHERE a.run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1)")
                    .bind(id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(counts,(0,0,0));
                for bytes in [validation_history,history] {
                    fs::write(&files.history,bytes).unwrap();
                    let replay=Command::new(&paid_bin).arg("--replay-history").arg(&files.history)
                        .env("WORKER_BUILD_ID",&build)
                        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
                        .env_remove("DATABASE_URL").env_remove("DATAFORSEO_OWNER_DATABASE_URL_FILE")
                        .env_remove("DATAFORSEO_AUTHORIZATION")
                        .env_remove("DATAFORSEO_PAID_CREDENTIALS_FILE")
                        .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
                    assert!(replay.status.success(),"Research {operation} replay: {}",
                        String::from_utf8_lossy(&replay.stderr));
                    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_DATAFORSEO_OWNER_REPLAY=PASS"));
                }
                gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
                gate_a_pg_evidence(&contract.reference,"native_effect_refused_execution_replay");
                gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
                eprintln!("CI_NATIVE_DATAFORSEO_RESEARCH_REFUSAL=PASS operation={operation} exact_command budget_refused no_send both_replays");
            }
        }).await;

        // One real HTTPS observation supplies both monitoring metrics.
        // Mandatory CI never assumes public egress or fabricates a positive
        // provider result. The public-web label opts into this exact path.
        if env::var("ALEGRIA_CI_PUBLIC_WEB_MONITORING_ACCEPTANCE").as_deref()==Ok("true") {
            use std::os::unix::fs::DirBuilderExt;
            let archive=files.release_root.join("web-archive");
            fs::DirBuilder::new().mode(0o700).create(&archive).unwrap();
            let web_url=pg.database_url.replacen("postgres://postgres:postgres_password@",
                &format!("postgres://{probe_writer}:{password}@"),1);
            let _web=ChildGuard {child:Command::new(&web_bin)
                .env("ALEGRIA_ENABLE_WEB_OWNER_V1","true")
                .env("WEB_OWNER_DATABASE_URL",&web_url)
                .env("WEB_OWNER_ARCHIVE_ROOT",&archive)
                .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
                .env("WORKER_BUILD_ID",&build)
                .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
                .env_remove("DATABASE_URL").spawn().unwrap()};
            sqlx::query("UPDATE pipeline.web_owner_policies_v1
                SET max_response_bytes=65536,max_total_bytes=65536,timeout_seconds=15,
                    max_total_seconds=30,expires_at=clock_timestamp()+interval '10 minutes'
                WHERE role_name=$1::name AND tenant_id=$2 AND context_key=$3
                    AND operation_id='monitoring.availability.observe'")
                .bind(probe_writer).bind(tenant).bind(context).execute(&pg.pool).await.unwrap();
            let source=json!({"probe":{"tenant_id":tenant,"source_url":"https://example.org/",
                "allowed_hosts":["example.org"],"max_response_bytes":65536,
                "max_redirects":1,"timeout_seconds":15}});
            let select=|metric|json!({"scope":scope,"metric":metric});
            let web_recipe=json!({"steps":[
                {"id":"probe","operation":probe_contract.reference,"inputs":{"input":{"kind":"literal","value":source}},"after":[]},
                {"id":"availability","operation":projection_op,"inputs":{
                    "selection":{"kind":"literal","value":select("availability")},
                    "observation":{"kind":"produced","step":"probe","port":"output"}},"after":[]},
                {"id":"latency","operation":projection_op,"inputs":{
                    "selection":{"kind":"literal","value":select("latency_ms")},
                    "observation":{"kind":"produced","step":"probe","port":"output"}},"after":[]},
                {"id":"persist_availability","operation":persist_op,"inputs":{
                    "input":{"kind":"produced","step":"availability","port":"output"}},"after":[]},
                {"id":"persist_latency","operation":persist_op,"inputs":{
                    "input":{"kind":"produced","step":"latency","port":"output"}},"after":[]}
            ]});
            let web_id=Uuid::new_v4();
            let started=start(web_id,&web_recipe);
            assert!(started.status.success(),"native HTTPS composition Start failed: {}",String::from_utf8_lossy(&started.stderr));
            let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&web_id.to_string()));
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().unwrap();
            let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
            assert_eq!(receipt.order.len(),5);
            let observation_bytes=&receipt.artifacts[&"produced:probe:output".into()].payload;
            let observation:web_fetch_contracts::availability::AvailabilityObservationV1=serde_json::from_slice(observation_bytes).unwrap();
            observation.validate(&observation.request).unwrap();
            assert_eq!(observation.status,web_fetch_contracts::availability::AvailabilityStatusV1::HttpSuccess);
            let (dispatch,sha,stored_bytes):(String,String,Vec<u8>)=sqlx::query_as(
                "SELECT a.dispatch_key,r.result_sha256,r.result_bytes
                 FROM pipeline.web_owner_attempts_v1 a JOIN pipeline.web_owner_receipts_v1 r USING(dispatch_key)
                 WHERE a.run_id=$1").bind(web_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(&stored_bytes,observation_bytes);
            assert_eq!(dispatch,receipt.owner_results[&"probe".into()].dispatch_execution_key);
            let expected_source=json!({"kind":"http_probe","run_id":web_id,"dispatch_key":dispatch,"receipt_sha256":sha});
            for (project,write,metric,value) in [
                ("availability","persist_availability","http_probe_availability",1.0),
                ("latency","persist_latency","http_probe_latency_ms",observation.elapsed_ms as f64)
            ] {
                let key=|id|operation_protocol::ArtifactId::from(format!("produced:{id}:output").as_str());
                let request:MonitoringPersistRequestV1=serde_json::from_slice(&receipt.artifacts[&key(project)].payload).unwrap();
                let result:MonitoringPersistReceiptV1=serde_json::from_slice(&receipt.artifacts[&key(write)].payload).unwrap();
                result.validate_for(&request,&receipt.owner_results[&write.into()].dispatch_execution_key).unwrap();
                assert_eq!(result.newly_inserted,1);
                assert_eq!(result.observations.len(),1);
                let row=&result.observations[0];
                assert_eq!(row.evidence_basis,MonitoringEvidenceBasisV1::ConfirmedHttpProbe);
                assert_eq!(row.measurement.sample.value,value);
                assert_eq!(row.measurement.sample.observed_at_utc_seconds,observation.observed_at_utc_millis/1000);
                assert_eq!(serde_json::to_value(&row.measurement.provider_source).unwrap(),expected_source);
                assert_eq!(serde_json::to_value(request.identity.metric).unwrap(),metric);
                let stored:Value=sqlx::query_scalar("SELECT receipt FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1 AND instance=$2")
                    .bind(web_id).bind(write).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(stored,serde_json::to_value(result).unwrap());
            }
            let counts:(i64,i64,i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.web_owner_attempts_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.site_architect_produced_inputs_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM monitoring.observation_write_receipts_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1)")
                .bind(web_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(1,2,2,0));
            let observed=native_command(web_id).arg("--read-pure-run").output().unwrap();
            assert!(observed.status.success(),"HTTPS composition History read failed: {}",String::from_utf8_lossy(&observed.stderr));
            let observed:Value=serde_json::from_slice(&observed.stdout).unwrap();
            assert_eq!(observed["history_receipt_plan_consistency_verified"],true);
            assert_eq!(observed["receipt"],serde_json::to_value(&receipt).unwrap());
            // Read the exact sealed parent Start and attest every actual
            // projection Child. Produced-only contracts cannot be executed
            // as one-node literal requests; do not emit independent markers.
            Box::pin(async {
                use operation_protocol::{
                    canonical_owner_result_hash, owner_child_workflow_id_v2,
                    owner_validation_child_workflow_id_v1, OwnerInvocationV1,
                    OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1,
                    TemporalExecutionIdentityV4,
                };
                let parent_run=handle.describe(WorkflowDescribeOptions::builder().build())
                    .await.unwrap().run_id().to_owned();
                let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events().await.unwrap();
                let start=events.iter().find_map(|event|match &event.attributes {
                    Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(a),
                    _=>None,
                }).unwrap();
                let run:OperationDagRunV6=serde_json::from_slice(
                    &start.input.as_ref().unwrap().payloads[0].data).unwrap();
                assert_eq!(run.plan.hash,receipt.plan_hash);
                assert_eq!(run.plan.scope.run_id,web_id.to_string());
                let parent=TemporalExecutionIdentityV4 {
                    workflow_id:operation_dag_parent_workflow_id_v2(&web_id.to_string()),
                    run_id:parent_run,
                };
                let artifact=operation_protocol::ArtifactId::from("produced:probe:output");
                for project in ["availability","latency"] {
                    let instance=operation_protocol::OperationInstanceId::from(project);
                    let validation_id=owner_validation_child_workflow_id_v1(&parent,&run.plan.hash,&instance);
                    let validation=client.get_workflow_handle::<UntypedWorkflow>(validation_id);
                    let validation_history=validation.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                        .to_json().await.unwrap();
                    let decoded:temporalio_common::protos::temporal::api::history::v1::History=
                        serde_json::from_slice(&validation_history).unwrap();
                    let Some(Attributes::WorkflowExecutionStartedEventAttributes(start))=&decoded.events[0].attributes
                        else {panic!("expected projection validation Start")};
                    let request:OwnerValidationRequestV1=serde_json::from_slice(
                        &start.input.as_ref().unwrap().payloads[0].data).unwrap();
                    request.verify_against_run(&run).unwrap();
                    assert_eq!(request.parent,parent);
                    assert_eq!(request.instance,instance);
                    assert_eq!(request.operation,projection_op);
                    assert_eq!(request.produced_input_ports,BTreeSet::from([PortId::from("observation")]));
                    assert!(scheduled_temporal_activities(&validation_history).is_empty());
                    let result:OwnerValidationResultV1=validation.get_result(WorkflowGetResultOptions::default())
                        .await.unwrap().to_value(&PayloadConverter::serde_json());
                    result.verify_success(&request).unwrap();

                    let expected=&receipt.owner_results[&instance];
                    let child=client.get_workflow_handle::<UntypedWorkflow>(
                        owner_child_workflow_id_v2(&expected.dispatch_execution_key));
                    let execution_history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                        .to_json().await.unwrap();
                    let decoded:temporalio_common::protos::temporal::api::history::v1::History=
                        serde_json::from_slice(&execution_history).unwrap();
                    let Some(Attributes::WorkflowExecutionStartedEventAttributes(start))=&decoded.events[0].attributes
                        else {panic!("expected projection execution Start")};
                    let invocation:OwnerInvocationV1=serde_json::from_slice(
                        &start.input.as_ref().unwrap().payloads[0].data).unwrap();
                    assert_eq!(invocation.parent,parent);
                    assert_eq!(invocation.checked_dispatch.operation,projection_op);
                    assert_eq!(invocation.checked_dispatch.instance,instance);
                    assert_eq!(invocation.checked_dispatch.execution_key,expected.dispatch_execution_key);
                    assert_eq!(invocation.checked_dispatch.plan_hash,receipt.plan_hash);
                    let bound=&invocation.bound_inputs[&PortId::from("observation")];
                    assert_eq!(bound.artifact_id,artifact);
                    assert_eq!(bound.artifact,receipt.artifacts[&artifact]);
                    assert_eq!(bound.produced_evidence.as_ref(),Some(&receipt.produced_evidence[&artifact]));
                    let actual:OwnerResultV1=child.get_result(WorkflowGetResultOptions::default())
                        .await.unwrap().to_value(&PayloadConverter::serde_json());
                    assert_eq!(canonical_owner_result_hash(&actual).unwrap(),
                        canonical_owner_result_hash(expected).unwrap());
                    let output=operation_protocol::ArtifactId::from(format!("produced:{project}:output").as_str());
                    assert_eq!(actual.outputs[&PortId::from("output")],receipt.artifacts[&output]);
                    for history in [validation_history,execution_history] {
                        fs::write(&files.history,history).unwrap();
                        let replay=Command::new(&seo_bin).arg("--replay-history").arg(&files.history)
                            .env("WORKER_BUILD_ID",&build)
                            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
                            .env_remove("DATABASE_URL").env_remove("WEB_OWNER_DATABASE_URL")
                            .env_remove("PG_EFFECT_WORKER_DATABASE_URL")
                            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
                        assert!(replay.status.success(),"HTTPS projection {project} replay: {}",String::from_utf8_lossy(&replay.stderr));
                        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS"));
                    }
                }
                gate_a_pg_evidence(&projection_op,"composed_child_history_result_readback");
                gate_a_pg_evidence(&projection_op,"validate_only_readback_and_replay");
                gate_a_pg_evidence(&projection_op,"execution_replay_after_typed_fixture_checks");
            }).await;
            eprintln!("CI_NATIVE_HTTPS_MONITORING_COMPOSITION=PASS one_probe two_projections two_confirmed_pg_receipts both_projection_replays no_grant");
        }
    }
    for role in [monitoring_writer,monitoring_reader] {
        assert!(sqlx::query("SELECT * FROM monitoring.series_observations_v1").fetch_all(&pool_for(role)).await.is_err());
        assert!(sqlx::query("DELETE FROM monitoring.series_observations_v1").execute(&pool_for(role)).await.is_err());
    }
    assert!(sqlx::query("UPDATE monitoring.series_observations_v1 SET stored_at_utc_seconds=1").execute(&pg.pool).await.is_err());
    eprintln!("CI_TEMPORAL_MONITORING_ATOMIC_WRITE_SCOPED_QUERY_CONFLICT_BOTH_REPLAYS=PASS");
    eprintln!("CI_INSTALLED_POLICY_MONITORING=PASS no_approval_no_grant atomic_receipt scoped_query conflict refusal");
    let counts:(i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM pipeline.cms_review_receipts_v1),
            (SELECT count(*) FROM site.cms_approval_decisions),
            (SELECT count(*) FROM site.seo_hitl_tasks WHERE tenant_id=$1 AND queue_state='resolved')")
        .bind(tenant).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(counts,(2,1,1));
    let live:(String,String)=sqlx::query_as("SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key='native-cms-page'")
        .fetch_one(&pg.pool).await.unwrap();
    assert_eq!(live,("native-cms-live".into(),"published".into()));
    assert!(sqlx::query("SELECT * FROM pipeline.cms_review_receipts_v1").fetch_all(&writer_pg).await.is_err());
    let publishing_counts:(i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM pipeline.publishing_owner_results_v1),
            (SELECT count(*) FROM pipeline.publishing_release_admissions_v1),
            (SELECT count(*) FROM pipeline.publishing_delivery_attempts_v1)")
        .fetch_one(&pg.pool).await.unwrap();
    assert_eq!(publishing_counts,(if public_browser {4} else {2},0,0));
    assert!(sqlx::query("SELECT * FROM pipeline.publishing_owner_results_v1").fetch_all(&pool_for(publishing_writer)).await.is_err());
    eprintln!("CI_TEMPORAL_BROWSER_INDEPENDENT_OBSERVATION_AND_AUTHORITY=PASS");
    eprintln!("CI_TEMPORAL_PG_CMS_INDEPENDENT_REVIEW_SELECTION=PASS");
}
