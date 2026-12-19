// Actual native installed-policy Start, independent SQL authorities and exact server
// History. No legacy SEO runtime, no provider calls, and no fabricated result.
#[tokio::test]
#[serial]
async fn pg_v3_site_plan_native_commit_and_stale_snapshot() {
    Box::pin(verify_site_plan_native(SitePlanAcceptance::Site)).await;
}

#[tokio::test]
#[serial]
async fn pg_v3_native_site_workspace_and_delivery() {
    Box::pin(verify_site_plan_native(SitePlanAcceptance::Workspace)).await;
}

#[tokio::test]
#[serial]
async fn pg_v3_mixed_site_planning_and_sources() {
    Box::pin(verify_site_plan_native(SitePlanAcceptance::Mixed)).await;
}

#[tokio::test]
#[serial]
async fn pg_v3_site_vector_receipts() {
    Box::pin(verify_site_plan_native(SitePlanAcceptance::VectorReceipts)).await;
}

#[derive(Clone, Copy)]
enum SitePlanAcceptance {
    Site,
    Workspace,
    Mixed,
    VectorReceipts,
}

// All tests use the same installed-policy fixture, not a second runtime.
async fn verify_site_plan_native(acceptance: SitePlanAcceptance) {
    async fn signed_call(
        pool:&sqlx::PgPool,address:std::net::SocketAddr,key:&str,
        action:operation_protocol::signed_native_mcp_v1::NativeMcpAction,request_id:&str,payload:serde_json::Value,
    )->serde_json::Value {
        use operation_protocol::signed_native_mcp_v1::SignedNativeMcpCommandV1;
        let issued=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap().as_secs() as i64;
        let mut command=SignedNativeMcpCommandV1 {
            schema_revision:1,request_id:request_id.into(),
            issuer:"https://ci-native-issuer.example.test".into(),
            resource:"https://ci-native-mcp.example.test/mcp".into(),
            subject:"ci-native-principal".into(),action,
            issued_at_unix_seconds:issued,expires_at_unix_seconds:issued+30,
            nonce:Uuid::new_v4().to_string(),payload_json:payload.to_string(),
            payload_sha256_hex:String::new(),signature_hex:String::new(),
        };
        command.payload_sha256_hex=sqlx::query_scalar(
            "SELECT encode(public.digest(convert_to($1,'UTF8'),'sha256'),'hex')")
            .bind(&command.payload_json).fetch_one(pool).await.unwrap();
        let message=format!(
            "site-architect-native-mcp-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            command.request_id,command.issuer,command.resource,command.subject,
            action.as_str(),issued,issued+30,command.nonce,command.payload_sha256_hex);
        command.signature_hex=sqlx::query_scalar(
            "SELECT encode(public.hmac(convert_to($1,'UTF8'),decode($2,'hex'),'sha256'),'hex')")
            .bind(message).bind(key).fetch_one(pool).await.unwrap();
        let body=serde_json::to_vec(&command).unwrap();
        let wire=tokio::task::spawn_blocking(move || {
            use std::io::{Read,Write};
            let mut socket=std::net::TcpStream::connect_timeout(&address,Duration::from_secs(5)).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(50))).unwrap();
            socket.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
            write!(socket,"POST /v1/site-architect/command HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
            socket.write_all(&body).unwrap();
            let mut response=Vec::new();
            socket.take(2*1024*1024).read_to_end(&mut response).unwrap();
            let end=response.windows(4).position(|w|w==b"\r\n\r\n").unwrap();
            let headers=std::str::from_utf8(&response[..end]).unwrap();
            assert_eq!(headers.lines().next().unwrap().split_whitespace().nth(1),Some("200"));
            serde_json::from_slice::<serde_json::Value>(&response[end+4..]).unwrap()
        }).await.unwrap();
        assert_eq!(wire["action"],action.as_str());
        assert_eq!(wire["request_id"],request_id);
        wire
    }
    use editorial_core::operation_owner_schema_json::{descriptor, owner_schema, WireRole};
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, owner_content_hash, AdmittedArtifactV1,
        ArtifactBinding, ArtifactSchema, ContractCatalog, ExecutionPlan, ExternalArtifact,
        Operation, OperationDagReceiptV1, OperationDagRunV6, OperationNode, OwnerCommandWireV1,
        OwnerPureOperation, PinnedOwnerRouteV1, PlanHash, RunScope, TrustedRouteCatalog,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
        OPERATION_DAG_RUN_SCHEMA_REVISION_V6, PLAN_SCHEMA_REVISION,
    };
    use planning_contracts::{
        reconcile::ReconcileSite, CommitSitePlan, IaBuildOutputV1, LinkPlanOutputV1,
        PlannedPageV1, PlanningScopeV1, SitePlanCommitFailureV1, SitePlanReceiptV1,
        SiteReconcileInputV1, SiteSnapshotV1,
    };
    use planning_contracts::site_state::{ReadSiteOverview, SiteOverviewQuery, SiteOverview, ReadSiteState, SiteStateRequestV1, SiteStateSnapshotV1};
    use planning_contracts::page_route::{CommitPageRoute,ReadPageRoute,PageRouteSelectorV1,PageRouteCommitV1,PageRouteActionV1,PageRouteStateV1,PageRouteReceiptV1};
    use planning_contracts::site_inventory::{ReadSiteInventory,SiteInventoryRequestV1,SiteInventoryPageV1};
    use planning_contracts::site_plan_read::{ReadSitePlan,SitePlanReadV1};
    use planning_contracts::site_identity::{CreateSiteProject, EditSiteProject, SiteIdentitySpec, SiteSettingsPatch, SiteSnapshot};
    use planning_contracts::site_project::{CommitSiteProject, ListSiteProjects, SiteProjectCommitV1, SiteProjectListV1, SiteProjectV1, SiteProjectReceiptV1, SiteProjectPageV1, CommitSiteTopic, CommitSiteTopicV2, TopicRevisionPatch, SiteTopicRevision, ListSiteTopics, SiteTopicCommitV1, SiteTopicListV1, SiteTopicV1, SiteTopicReceiptV1, SiteTopicPageV1};
    use truth_domain::observation_contract::{
        CandidateStatusV1, EvidenceKindV1, EvidenceStateV1, KnowledgeEvidencePageV1,
        KnowledgeEvidenceQueryV1, ObservationFailureV1, ObservationPageV1, ObservationScopeV1,
        QueryKnowledgeEvidence, RecordedRuleStatusV1,
    };
    use truth_domain::knowledge_model::{
        CardinalityV1, KnowledgeSchemaV1, KnowledgeScopeV1, KnowledgeValueTypeV1, PredicateSpecV1,
    };
    use truth_domain::authored_source::{ImportAuthoredSource, ImportSuppliedOffice, ImportSuppliedPdf};
    use truth_domain::source_catalog::ReadSourceCatalog;
    use truth_domain::vector_rerank::PrepareSourceRerank;
    use truth_domain::vector_similarity::{ReadSourceMatrix,SourceMatrixReadV1,SourceMatrixReadResultV1};
    use postgres_store::knowledge_graph::{PrepareKnowledgeGraph,PrepareKnowledgeGraphV1,PreparePageInventory,PreparePageInventoryV1,PrepareTopicGraph,PrepareSiteGraph,PrepareSiteGraphV1,CompareGraphRevisions,CompareGraphRevisionsV1,GraphRevisionPairV1,GraphRevisionComparisonV1,
        GraphSnapshotV1,GraphCorpusV1,GraphNodeKindV1,GraphRelationV1};
    use postgres_store::knowledge_graph::stage4::{CompareGraphRevisionsV2, PrepareSiteGraphV2};
    use truth_domain::vector_sources::{PrepareSourceEmbeddings,ReviewSourceSearch};
    use truth_domain::source_search_review::{ReviewSourceSearchV2, ReviewedSourceSearchV2};
    use truth_domain::source_policy::{CommitSourcePolicy,ReadSourcePolicy};
    use truth_domain::knowledge_candidate_store::{CommitKnowledgeCandidate,ReadKnowledgeCandidate,RecordCandidateExpertDecision,QueryExpertDecisions,AssessKnowledgeAdmissibility,CommitVerifiedKnowledge};
    use truth_domain::verified_knowledge_read::{ReadVerifiedKnowledge,SearchVerifiedKnowledge};
    use truth_domain::research_questions::{CommitResearchQuestion,QueryResearchQuestions};
    use truth_domain::source_fragment_decisions::{RecordSourceFragmentDecision,ReadSourceFragmentDecision};
    use truth_domain::knowledge_entities::{
        AuthoredEntityV1, CommitEntityDictionary, EntityDictionaryCommitRequestV1,
        EntityDictionaryCommitResultV1, EntityDictionaryReadRequestV1, EntityDictionaryReadResultV1,
        EntityDictionaryV1, EntityLookupStatusV1, EntityLookupV1, ReadEntityDictionary,
    };
    use truth_domain::knowledge_schema_store::{
        CommitKnowledgeSchema, KnowledgeSchemaCommitReceiptV1, KnowledgeSchemaCommitRequestV1,
        KnowledgeSchemaFailureV1, KnowledgeSchemaReadRequestV1, KnowledgeSchemaReadResultV1,
        KnowledgeSchemaVersionV1, ReadKnowledgeSchema,
    };
    use std::{collections::{BTreeMap, BTreeSet}, io::Write, os::unix::fs::{DirBuilderExt, OpenOptionsExt}};
    use temporalio_client::WorkflowDescribeOptions;
    use temporalio_common::data_converters::{PayloadConverter, RawValue};

    assert_eq!(env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(env::var("ALEGRIA_CI_ROOT_CATALOG_INSTALL_OK").as_deref(), Ok("true"));
    let build = env::var("GITHUB_SHA").expect("exact-source CI binary");
    let worker_bin = pg_v3_effect_worker_binary();
    let parent_bin = PathBuf::from(env::var_os("INTEGRATION_EFFECT_DAG_WORKER_BIN").unwrap());
    let export = Command::new(&worker_bin).arg("--export-site-plan-commit-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(export.status.success(),"site plan catalog export failed");
    let mut document: serde_json::Value=serde_json::from_slice(&export.stdout).unwrap();
    let contract=CommitSitePlan::contract();
    let schema=owner_schema::<CommitSitePlan>(descriptor::<SitePlanCommitFailureV1>(
        &ArtifactSchema {id:"planning.site_plan_commit_failure".into(),revision:1},
        WireRole::SerializeFailure,
    ).unwrap()).unwrap();
    assert_eq!(document["entries"].as_array().unwrap().len(),1);
    let entry=&document["entries"][0];
    assert_eq!(entry["contract"],serde_json::to_value(&contract).unwrap());
    assert_eq!(entry["owner_schema"],serde_json::to_value(&schema).unwrap());
    let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
    assert_eq!(route.build_id,build);
    let read_export=Command::new(&worker_bin).arg("--export-site-knowledge-reads-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(read_export.status.success(),"observation catalog export failed");
    let read_doc:serde_json::Value=serde_json::from_slice(&read_export.stdout).unwrap();
    let mut observation_routes=Vec::new();
    let read_contracts=[ReadSiteState::contract(),QueryKnowledgeEvidence::contract(),ReadSiteOverview::contract()];
    assert_eq!(read_doc["entries"].as_array().unwrap().len(),read_contracts.len());
    for contract in &read_contracts {
        let entry=read_doc["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(contract).unwrap()).unwrap();
        let failure=descriptor::<ObservationFailureV1>(
            &ArtifactSchema {id:"observation.failure".into(),revision:1}, WireRole::SerializeFailure
        ).unwrap();
        let schema=if contract.reference==ReadSiteState::contract().reference {
            owner_schema::<ReadSiteState>(failure).unwrap()
        } else if contract.reference==ReadSiteOverview::contract().reference {
            owner_schema::<ReadSiteOverview>(failure).unwrap()
        } else { owner_schema::<QueryKnowledgeEvidence>(failure).unwrap() };
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schema).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        observation_routes.push((contract.clone(),route));
        document["entries"].as_array_mut().unwrap().push(entry.clone());
    }

    let schema_export=Command::new(&worker_bin).arg("--export-knowledge-schema-catalog")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(schema_export.status.success(),"knowledge schema catalog export failed");
    let schema_doc:serde_json::Value=serde_json::from_slice(&schema_export.stdout).unwrap();
    // Independently specify the authored-CMS contracts and exact DTO
    // descriptors. Do not trust the exported worker catalog as its own oracle.
    use editorial_core::cms_content::{
        CmsContentWriteV1,CmsContentReceiptV1,CmsContentReadV1,CmsContentStateV1,
        CmsContentFailureV1,
        CmsContentHistoryV1,CmsContentHistoryPageV1,CmsContentReviewV1,CmsContentReviewReceiptV1,
        CmsContentCompareV1,CmsContentComparisonV1,CmsContentReviewHistoryV1,
        CmsContentReviewHistoryPageV1,CmsContentApprovedRequestV1,CmsContentApprovedV1,
    };
    use editorial_core::cms_content::batch::{ContentBatch,BatchReceipt,RequestReview,ReviewDecision,EditorialReceipt};
    macro_rules! expected_cms {
        ($name:literal,$input_schema:literal,$output_schema:literal,$input:ty,$output:ty) => {
            expected_cms!($name,$input_schema,$output_schema,$input,$output,1,$name)
        };
        ($name:literal,$input_schema:literal,$output_schema:literal,$input:ty,$output:ty,$revision:literal,$effect:literal) => {{
            struct Expected;
            impl Operation for Expected {
                type Input=$input;
                type Output=$output;
                type Failure=CmsContentFailureV1;
                fn contract() -> operation_protocol::OperationContract {
                    let mut contract=truth_domain::verified_support_contract::contract(
                        concat!("cms.content.",$name),"postgres_store",
                        &[("input",concat!("cms.content.",$input_schema))],
                        ("output",concat!("cms.content.",$output_schema)),
                        Some(concat!("postgres.cms.content.",$effect)),
                    );
                    contract.reference.revision=$revision;
                    contract
                }
            }
            let failure=descriptor::<CmsContentFailureV1>(
                &ArtifactSchema {id:"cms.content.failure".into(),revision:1},
                WireRole::SerializeFailure,
            ).unwrap();
            (Expected::contract(),owner_schema::<Expected>(failure).unwrap())
        }};
    }
    use editorial_core::cms_content::{batch::{ContentHistory,ReviewHistory},compare::{SavedPair,ContentDiff}};
    let cms_contracts=[
        expected_cms!("history","history_request","history_with_origins",CmsContentHistoryV1,ContentHistory,2,"history"),
        expected_cms!("review_history","review_history_request","history_with_contexts",CmsContentReviewHistoryV1,ReviewHistory,2,"review_history"),
        expected_cms!("compare_saved","saved_pair","diff",SavedPair,ContentDiff,1,"compare_saved"),
        expected_cms!("commit","batch","batch_receipt",ContentBatch,BatchReceipt,2,"commit_v2"),
        expected_cms!("request_review","assessment","editorial_receipt",RequestReview,EditorialReceipt,1,"request_review"),
        expected_cms!("review","decision","editorial_receipt",ReviewDecision,EditorialReceipt,2,"review_v2"),
        expected_cms!("commit","commit_request","receipt",CmsContentWriteV1,CmsContentReceiptV1),
        expected_cms!("read","read_request","state",CmsContentReadV1,CmsContentStateV1),
        expected_cms!("history","history_request","history_page",CmsContentHistoryV1,CmsContentHistoryPageV1),
        expected_cms!("review","review_request","review_receipt",CmsContentReviewV1,CmsContentReviewReceiptV1),
        expected_cms!("compare","compare_request","comparison",CmsContentCompareV1,CmsContentComparisonV1),
        expected_cms!("review_history","review_history_request","review_history_page",CmsContentReviewHistoryV1,CmsContentReviewHistoryPageV1),
        expected_cms!("approved","approved_request","approved_revision",CmsContentApprovedRequestV1,CmsContentApprovedV1),
    ];
    use editorial_core::site_design::{
        DesignFailureV1, SiteDesignCommitV1, SiteDesignRevisionV1, SiteDesignReadV1,
        SiteDesignStateV1, SiteDesignHistoryV1, SiteDesignHistoryPageV1,
    };
    macro_rules! expected_design {
        ($name:literal,$input_schema:literal,$output_schema:literal,$input:ty,$output:ty) => {
            expected_design!($name,$input_schema,$output_schema,$input,$output,1,$name)
        };
        ($name:literal,$input_schema:literal,$output_schema:literal,$input:ty,$output:ty,$revision:literal,$effect:literal) => {{
            struct Expected;
            impl Operation for Expected {
                type Input=$input;
                type Output=$output;
                type Failure=DesignFailureV1;
                fn contract() -> operation_protocol::OperationContract {
                    let mut op=truth_domain::verified_support_contract::contract(
                        concat!("design.site_spec.",$name),"postgres_store",
                        &[("input",concat!("design.site_spec.",$input_schema))],
                        ("output",concat!("design.site_spec.",$output_schema)),
                        Some(concat!("postgres.design.site_spec.",$effect)),
                    );
                    op.reference.revision=$revision;
                    op
                }
            }
            let failure=descriptor::<DesignFailureV1>(
                &ArtifactSchema {id:"design.site_spec.storage_failure".into(),revision:1},
                WireRole::SerializeFailure,
            ).unwrap();
            (Expected::contract(),owner_schema::<Expected>(failure).unwrap())
        }};
    }
    use editorial_core::design_assignments::{DesignAssignmentPatch,DesignRevision,DesignQuery,DesignView};
    let design_contracts=[
        expected_design!("commit","patch","assigned_revision",DesignAssignmentPatch,DesignRevision,2,"commit_v2"),
        expected_design!("resolve","query","view",DesignQuery,DesignView),
        expected_design!("commit","commit_request","revision",SiteDesignCommitV1,SiteDesignRevisionV1),
        expected_design!("read","read_request","state",SiteDesignReadV1,SiteDesignStateV1),
        expected_design!("history","history_request","history_page",SiteDesignHistoryV1,SiteDesignHistoryPageV1),
    ];
    use editorial_core::media_library::{
        MediaAssetDraftV1, MediaLibraryFailureV1, MediaLibraryReceiptV1, MediaLibraryReadV1,
        MediaLibraryStateV1, MediaLibraryListV1, MediaLibraryPageV1, MediaUsageRequestV1, MediaUsagePageV1,
    };
    use editorial_core::media_library::versions::*;
    macro_rules! expected_media {
        ($name:literal,$input_schema:literal,$output_schema:literal,$input:ty,$output:ty) => {expected_media!($name,$input_schema,$output_schema,$input,$output,1,$name)};
        ($name:literal,$input_schema:literal,$output_schema:literal,$input:ty,$output:ty,$revision:literal,$effect:literal) => {{
            struct Expected;
            impl Operation for Expected {
                type Input=$input;
                type Output=$output;
                type Failure=MediaLibraryFailureV1;
                fn contract() -> operation_protocol::OperationContract {
                    let mut op=truth_domain::verified_support_contract::contract(
                        concat!("media.library.",$name),"postgres_store",
                        &[("input",concat!("media.library.",$input_schema))],
                        ("output",concat!("media.library.",$output_schema)),
                        Some(concat!("postgres.media.library.",$effect)),
                    );
                    op.reference.revision=$revision;
                    op
                }
            }
            let failure=descriptor::<MediaLibraryFailureV1>(
                &ArtifactSchema {id:"media.library.failure".into(),revision:1},
                WireRole::SerializeFailure,
            ).unwrap();
            (Expected::contract(),owner_schema::<Expected>(failure).unwrap())
        }};
    }
    let media_contracts=[
        expected_media!("usage","version_query","placement_page",AssetVersionQuery,AssetUsagePage,2,"usage_v2"),
        expected_media!("list","filter","asset_page",MediaLibraryFilter,AssetPage,2,"list_v2"),
        expected_media!("commit","registration","version_ref",AuthorizedMediaRegistration,AssetVersionRef,2,"commit_v2"),
        expected_media!("commit","commit_request","revision",MediaAssetDraftV1,MediaLibraryReceiptV1),
        expected_media!("read","read_request","state",MediaLibraryReadV1,MediaLibraryStateV1),
        expected_media!("list","list_request","page",MediaLibraryListV1,MediaLibraryPageV1),
        expected_media!("usage","usage_request","usage_page",MediaUsageRequestV1,MediaUsagePageV1),
    ];
    use truth_domain::knowledge_editions::*;
    use planning_contracts::site_architecture::{CommitPlanV2, CommitRouteV2, ReadPlanV2, ReadInventoryV2};
    use planning_contracts::site_plan_upload::UploadSitePlan;
    let knowledge_contracts=[
        UploadSitePlan::contract(),
        CommitPlanV2::contract(),CommitRouteV2::contract(),ReadPlanV2::contract(),ReadInventoryV2::contract(),
        SaveSchema::contract(),SaveDictionary::contract(),ImportMaterial::contract(),SavePolicy::contract(),SaveCandidate::contract(),SaveExpertDecision::contract(),SaveQuestion::contract(),SaveVerified::contract(),BrowseEvidence::contract(),BrowseKnowledge::contract(),BrowseQuestions::contract(),
        ReviewSourceSearchV2::contract(),
        CreateSiteProject::contract(),EditSiteProject::contract(),
        CommitSiteTopic::contract(),CommitSiteTopicV2::contract(),ListSiteTopics::contract(),CommitSiteProject::contract(),ListSiteProjects::contract(),ReadSitePlan::contract(),ReadSiteInventory::contract(),CommitPageRoute::contract(),ReadPageRoute::contract(),CommitKnowledgeSchema::contract(),ReadKnowledgeSchema::contract(),
        CommitEntityDictionary::contract(),ReadEntityDictionary::contract(),
        ImportAuthoredSource::contract(),ImportSuppliedPdf::contract(),ImportSuppliedOffice::contract(),ReadSourceCatalog::contract(),PrepareSourceEmbeddings::contract(),PrepareSourceRerank::contract(),ReviewSourceSearch::contract(),ReadSourceMatrix::contract(),PrepareKnowledgeGraph::contract(),PreparePageInventory::contract(),PrepareTopicGraph::contract(),PrepareSiteGraph::contract(),CompareGraphRevisions::contract(),PrepareSiteGraphV2::contract(),CompareGraphRevisionsV2::contract(),
        CommitSourcePolicy::contract(),ReadSourcePolicy::contract(),CommitKnowledgeCandidate::contract(),ReadKnowledgeCandidate::contract(),RecordCandidateExpertDecision::contract(),QueryExpertDecisions::contract(),AssessKnowledgeAdmissibility::contract(),CommitVerifiedKnowledge::contract(),ReadVerifiedKnowledge::contract(),SearchVerifiedKnowledge::contract(),CommitResearchQuestion::contract(),QueryResearchQuestions::contract(),RecordSourceFragmentDecision::contract(),ReadSourceFragmentDecision::contract()];
    use editorial_core::astro_snapshot::pinned::{DraftSelection,SnapshotFailure};
    struct ExpectedSnapshot;
    impl Operation for ExpectedSnapshot {
        type Input=DraftSelection;
        type Output=editorial_core::astro_snapshot::pinned::SnapshotRef;
        type Failure=SnapshotFailure;
        fn contract() -> operation_protocol::OperationContract {
            editorial_core::publishing_contracts::publishing_contract(
                "publishing.snapshot.read","postgres_store",
                &[("input","publishing.snapshot.selection")],
                ("output","publishing.snapshot.pinned"),
                Some("postgres.publishing.snapshot.read"),
            )
        }
    }
    let snapshot_contracts=[(
        ExpectedSnapshot::contract(),
        owner_schema::<ExpectedSnapshot>(descriptor::<SnapshotFailure>(
            &ArtifactSchema {id:"publishing.snapshot.failure".into(),revision:1},
            WireRole::SerializeFailure,
        ).unwrap()).unwrap(),
    )];
    assert_eq!(schema_doc["entries"].as_array().unwrap().len(),
        knowledge_contracts.len()+cms_contracts.len()+design_contracts.len()
        +media_contracts.len()+snapshot_contracts.len());
    for (contract,schema) in snapshot_contracts {
        let entry=schema_doc["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&contract).unwrap()).unwrap();
        assert_eq!(entry["native_effect_admission"],"local_policy_v1");
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schema).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        observation_routes.push((contract,route));
        document["entries"].as_array_mut().unwrap().push(entry.clone());
    }
    for contract in knowledge_contracts {
        let entry=schema_doc["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&contract).unwrap()).unwrap();
        let failure=descriptor::<KnowledgeSchemaFailureV1>(
            &ArtifactSchema {id:"knowledge.schema_store.failure".into(),revision:1}, WireRole::SerializeFailure
        ).unwrap();
        let schema=if contract.reference==SaveSchema::contract().reference {
            owner_schema::<SaveSchema>(failure).unwrap()
        } else if contract.reference==SaveDictionary::contract().reference {
            owner_schema::<SaveDictionary>(failure).unwrap()
        } else if contract.reference==ImportMaterial::contract().reference {
            owner_schema::<ImportMaterial>(failure).unwrap()
        } else if contract.reference==SavePolicy::contract().reference {
            owner_schema::<SavePolicy>(failure).unwrap()
        } else if contract.reference==SaveCandidate::contract().reference {
            owner_schema::<SaveCandidate>(failure).unwrap()
        } else if contract.reference==SaveExpertDecision::contract().reference {
            owner_schema::<SaveExpertDecision>(failure).unwrap()
        } else if contract.reference==SaveQuestion::contract().reference {
            owner_schema::<SaveQuestion>(failure).unwrap()
        } else if contract.reference==SaveVerified::contract().reference {
            owner_schema::<SaveVerified>(failure).unwrap()
        } else if contract.reference==BrowseEvidence::contract().reference {
            owner_schema::<BrowseEvidence>(failure).unwrap()
        } else if contract.reference==BrowseKnowledge::contract().reference {
            owner_schema::<BrowseKnowledge>(failure).unwrap()
        } else if contract.reference==BrowseQuestions::contract().reference {
            owner_schema::<BrowseQuestions>(failure).unwrap()
        } else if contract.reference==CommitSiteTopic::contract().reference {
            owner_schema::<CommitSiteTopic>(failure).unwrap()
        } else if contract.reference==UploadSitePlan::contract().reference {
            owner_schema::<UploadSitePlan>(failure).unwrap()
        } else if contract.reference==CommitPlanV2::contract().reference {
            owner_schema::<CommitPlanV2>(failure).unwrap()
        } else if contract.reference==CommitRouteV2::contract().reference {
            owner_schema::<CommitRouteV2>(failure).unwrap()
        } else if contract.reference==ReadPlanV2::contract().reference {
            owner_schema::<ReadPlanV2>(failure).unwrap()
        } else if contract.reference==ReadInventoryV2::contract().reference {
            owner_schema::<ReadInventoryV2>(failure).unwrap()
        } else if contract.reference==CommitSiteTopicV2::contract().reference {
            owner_schema::<CommitSiteTopicV2>(failure).unwrap()
        } else if contract.reference==ListSiteTopics::contract().reference {
            owner_schema::<ListSiteTopics>(failure).unwrap()
        } else if contract.reference==CreateSiteProject::contract().reference {
            owner_schema::<CreateSiteProject>(failure).unwrap()
        } else if contract.reference==EditSiteProject::contract().reference {
            owner_schema::<EditSiteProject>(failure).unwrap()
        } else if contract.reference==CommitSiteProject::contract().reference {
            owner_schema::<CommitSiteProject>(failure).unwrap()
        } else if contract.reference==ListSiteProjects::contract().reference {
            owner_schema::<ListSiteProjects>(failure).unwrap()
        } else if contract.reference==CommitPageRoute::contract().reference {
            owner_schema::<CommitPageRoute>(failure).unwrap()
        } else if contract.reference==ReadPageRoute::contract().reference {
            owner_schema::<ReadPageRoute>(failure).unwrap()
        } else if contract.reference==ReadSiteInventory::contract().reference {
            owner_schema::<ReadSiteInventory>(failure).unwrap()
        } else if contract.reference==ReadSitePlan::contract().reference {
            owner_schema::<ReadSitePlan>(failure).unwrap()
        } else if contract.reference==CommitKnowledgeSchema::contract().reference {
            owner_schema::<CommitKnowledgeSchema>(failure).unwrap()
        } else if contract.reference==ReadKnowledgeSchema::contract().reference {
            owner_schema::<ReadKnowledgeSchema>(failure).unwrap()
        } else if contract.reference==CommitEntityDictionary::contract().reference {
            owner_schema::<CommitEntityDictionary>(failure).unwrap()
        } else if contract.reference==ReadEntityDictionary::contract().reference {
            owner_schema::<ReadEntityDictionary>(failure).unwrap()
        } else if contract.reference==ImportAuthoredSource::contract().reference {
            owner_schema::<ImportAuthoredSource>(failure).unwrap()
        } else if contract.reference==ImportSuppliedPdf::contract().reference {
            owner_schema::<ImportSuppliedPdf>(failure).unwrap()
        } else if contract.reference==ImportSuppliedOffice::contract().reference {
            owner_schema::<ImportSuppliedOffice>(failure).unwrap()
        } else if contract.reference==ReadSourceCatalog::contract().reference {
            owner_schema::<ReadSourceCatalog>(failure).unwrap()
        } else if contract.reference==PrepareSourceEmbeddings::contract().reference {
            owner_schema::<PrepareSourceEmbeddings>(failure).unwrap()
        } else if contract.reference==PrepareSourceRerank::contract().reference {
            owner_schema::<PrepareSourceRerank>(failure).unwrap()
        } else if contract.reference==ReviewSourceSearch::contract().reference {
            owner_schema::<ReviewSourceSearch>(failure).unwrap()
        } else if contract.reference==ReviewSourceSearchV2::contract().reference {
            owner_schema::<ReviewSourceSearchV2>(failure).unwrap()
        } else if contract.reference==ReadSourceMatrix::contract().reference {
            owner_schema::<ReadSourceMatrix>(failure).unwrap()
        } else if contract.reference==PrepareKnowledgeGraph::contract().reference {
            owner_schema::<PrepareKnowledgeGraph>(failure).unwrap()
        } else if contract.reference==PreparePageInventory::contract().reference {
            owner_schema::<PreparePageInventory>(failure).unwrap()
        } else if contract.reference==PrepareTopicGraph::contract().reference {
            owner_schema::<PrepareTopicGraph>(failure).unwrap()
        } else if contract.reference==PrepareSiteGraph::contract().reference {
            owner_schema::<PrepareSiteGraph>(failure).unwrap()
        } else if contract.reference==CompareGraphRevisions::contract().reference {
            owner_schema::<CompareGraphRevisions>(failure).unwrap()
        } else if contract.reference==PrepareSiteGraphV2::contract().reference {
            owner_schema::<PrepareSiteGraphV2>(failure).unwrap()
        } else if contract.reference==CompareGraphRevisionsV2::contract().reference {
            owner_schema::<CompareGraphRevisionsV2>(failure).unwrap()
        } else if contract.reference==CommitSourcePolicy::contract().reference {
            owner_schema::<CommitSourcePolicy>(failure).unwrap()
        } else if contract.reference==ReadSourcePolicy::contract().reference {
            owner_schema::<ReadSourcePolicy>(failure).unwrap()
        } else if contract.reference==CommitKnowledgeCandidate::contract().reference {
            owner_schema::<CommitKnowledgeCandidate>(failure).unwrap()
        } else if contract.reference==ReadKnowledgeCandidate::contract().reference {
            owner_schema::<ReadKnowledgeCandidate>(failure).unwrap()
        } else if contract.reference==RecordCandidateExpertDecision::contract().reference {
            owner_schema::<RecordCandidateExpertDecision>(failure).unwrap()
        } else if contract.reference==QueryExpertDecisions::contract().reference {
            owner_schema::<QueryExpertDecisions>(failure).unwrap()
        } else if contract.reference==AssessKnowledgeAdmissibility::contract().reference {
            owner_schema::<AssessKnowledgeAdmissibility>(failure).unwrap()
        } else if contract.reference==CommitVerifiedKnowledge::contract().reference {
            owner_schema::<CommitVerifiedKnowledge>(failure).unwrap()
        } else if contract.reference==ReadVerifiedKnowledge::contract().reference {
            owner_schema::<ReadVerifiedKnowledge>(failure).unwrap()
        } else if contract.reference==SearchVerifiedKnowledge::contract().reference {
            owner_schema::<SearchVerifiedKnowledge>(failure).unwrap()
        } else if contract.reference==CommitResearchQuestion::contract().reference {
            owner_schema::<CommitResearchQuestion>(failure).unwrap()
        } else if contract.reference==QueryResearchQuestions::contract().reference {
            owner_schema::<QueryResearchQuestions>(failure).unwrap()
        } else if contract.reference==RecordSourceFragmentDecision::contract().reference {
            owner_schema::<RecordSourceFragmentDecision>(failure).unwrap()
        } else {
            assert_eq!(contract.reference,ReadSourceFragmentDecision::contract().reference);
            owner_schema::<ReadSourceFragmentDecision>(failure).unwrap()
        };
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schema).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        observation_routes.push((contract,route));
        document["entries"].as_array_mut().unwrap().push(entry.clone());
    }

    let cms_count = cms_contracts.len();
    for (contract,schema) in cms_contracts {
        let entry=schema_doc["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&contract).unwrap()).unwrap_or_else(||
            panic!("missing exact CMS contract {:?}",contract.reference));
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schema).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        observation_routes.push((contract,route));
        document["entries"].as_array_mut().unwrap().push(entry.clone());
    }
    eprintln!("CI_NATIVE_CMS_CATALOG=PASS exact_contracts={cms_count} dto_schemas pinned_routes");
    for (contract,schema) in design_contracts {
        let entry=schema_doc["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&contract).unwrap()).unwrap();
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schema).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        observation_routes.push((contract,route));
        document["entries"].as_array_mut().unwrap().push(entry.clone());
    }
    eprintln!("CI_NATIVE_DESIGN_CATALOG=PASS five_exact_contracts dto_schemas pinned_routes");
    for (contract,schema) in media_contracts {
        let entry=schema_doc["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&contract).unwrap()).unwrap();
        assert_eq!(entry["owner_schema"],serde_json::to_value(&schema).unwrap());
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        observation_routes.push((contract,route));
        document["entries"].as_array_mut().unwrap().push(entry.clone());
    }
    eprintln!("CI_NATIVE_MEDIA_LIBRARY_CATALOG=PASS seven_exact_contracts dto_schemas pinned_routes");

    // The publication owner is the only physical file writer. Its complete
    // pinned catalogue is required by the production worker at startup.
    let publishing_bin=PathBuf::from(env::var_os("INTEGRATION_PUBLISHING_OWNER_BIN")
        .expect("exact-source Publishing owner binary must be supplied by CI"));
    let publishing_export=Command::new(&publishing_bin)
        .args(["--publishing-owner","--export-trusted-catalog-v3"])
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(publishing_export.status.success(),"publication catalog export failed");
    let publishing_document:serde_json::Value=serde_json::from_slice(&publishing_export.stdout).unwrap();
    let publication_entries=publishing_document["entries"].as_array().unwrap();
    let mut local_publication=std::collections::BTreeSet::from([
        ("media.asset.inspect",2),("media.asset.materialize",2),
        ("media.asset.rendition",1),("media.asset.rendition",2),
        ("publishing.astro.build",1),("publishing.preview.build",1),
        ("publishing.preview.read",1),("publishing.preview.read",2),
        ("quality.browser.observe_private",1),("publishing.release.prepare",1),
        ("publishing.release.check_astro",1),("publishing.release.deliver_astro",1),
        ("publishing.release.verify_astro",1),
    ]);
    assert_eq!(publication_entries.len(),local_publication.len()+1);
    for entry in publication_entries {
        let reference=&entry["contract"]["reference"];
        let key=(reference["id"].as_str().unwrap(),reference["revision"].as_u64().unwrap());
        let local=local_publication.remove(&key);
        if !local { assert_eq!(key,("quality.browser.observe",1)); }
        assert_eq!(entry.get("native_effect_admission").and_then(serde_json::Value::as_str),
            if local {Some("local_policy_v1")} else {None});
    }
    assert!(local_publication.is_empty());
    document["entries"].as_array_mut().unwrap()
        .extend(publication_entries.iter().cloned());

    let vector_bin=PathBuf::from(env::var_os("INTEGRATION_KNOWLEDGE_VECTOR_OWNER_BIN").unwrap());
    let vector_export=Command::new(&vector_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(vector_export.status.success(),"native vector catalog export");
    let vector_document:serde_json::Value=serde_json::from_slice(&vector_export.stdout).unwrap();
    document["entries"].as_array_mut().unwrap()
        .extend(vector_document["entries"].as_array().unwrap().iter().cloned());

    use projection_contracts::graph::{
        MaterializeGraphProjection,ReadGraphNeighborhood,AnalyzeGraphImpact,
        AnalyzeGraphPageRank,AnalyzeGraphCommunities,AnalyzeGraphSimilarity,DiscoverGraphLinkCandidates,
    };
    use planning_contracts::author::{AuthorSitePlan,AuthoredIntentV1,AuthoredPageKindV1,
        PageEditV1,PageReferenceV1,SitePlanEditsV1};
    let author_bin=parent_bin.with_file_name("temporal_seo_steps_pure");
    let author_export=Command::new(&author_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(author_export.status.success(),"native pure planning catalog export failed");
    let author_document:serde_json::Value=serde_json::from_slice(&author_export.stdout).unwrap();
    let author_contract=AuthorSitePlan::contract();
    let author_entry=author_document["entries"].as_array().unwrap().iter().find(|entry|
        entry["contract"]==serde_json::to_value(&author_contract).unwrap()).unwrap();
    let author_route:PinnedOwnerRouteV1=serde_json::from_value(author_entry["route"].clone()).unwrap();
    let author_schema:operation_protocol::PinnedOwnerOperationSchemaV3=
        serde_json::from_value(author_entry["owner_schema"].clone()).unwrap();
    author_schema.validate(&author_contract).unwrap();
    assert_eq!(author_route.build_id,build);
    assert_eq!(author_route.task_queue,"alegria-seo-steps-pure-owner-v1");
    document["entries"].as_array_mut().unwrap().push(author_entry.clone());
    observation_routes.push((author_contract,author_route));
    for operation in ["publishing.rebuild_impact.detect","planning.links.recommend"] {
        let entry=author_document["entries"].as_array().unwrap().iter().find(|entry|
            entry["contract"]["reference"]["id"]==operation && entry["contract"]["reference"]["revision"]==2
        ).unwrap();
        let contract:operation_protocol::OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
        assert_eq!(contract.idempotency,operation_protocol::IdempotencyPolicy::Pure);
        assert!(contract.effects.is_empty());
        observation_routes.push((contract,serde_json::from_value(entry["route"].clone()).unwrap()));
        document["entries"].as_array_mut().unwrap().push(entry.clone());
    }
    let graph_bin=PathBuf::from(env::var_os("INTEGRATION_GRAPH_OWNER_BIN").unwrap());
    let graph_export=Command::new(&graph_bin).arg("--export-trusted-catalog-v3")
        .env("WORKER_BUILD_ID",&build).output().unwrap();
    assert!(graph_export.status.success(),"native graph catalog export failed");
    let graph_document:serde_json::Value=serde_json::from_slice(&graph_export.stdout).unwrap();
    let graph_entries=graph_document["entries"].as_array().unwrap();
    let graph_contracts=[MaterializeGraphProjection::contract(),ReadGraphNeighborhood::contract(),
        projection_contracts::graph::stage4::ReadGraphNeighborhoodV2::contract(),
        AnalyzeGraphImpact::contract(),AnalyzeGraphPageRank::contract(),AnalyzeGraphCommunities::contract(),
        AnalyzeGraphSimilarity::contract(),DiscoverGraphLinkCandidates::contract()];
    assert_eq!(graph_entries.len(),graph_contracts.len());
    for contract in graph_contracts {
        let entry=graph_entries.iter().find(|e|e["contract"]==serde_json::to_value(&contract).unwrap()).unwrap();
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        assert_eq!(route.build_id,build);
        assert_eq!(route.task_queue,"alegria-graph-owner-v1");
        let schema:operation_protocol::PinnedOwnerOperationSchemaV3=
            serde_json::from_value(entry["owner_schema"].clone()).unwrap();
        schema.validate(&contract).unwrap();
        observation_routes.push((contract,route));
        document["entries"].as_array_mut().unwrap().push(entry.clone());
    }
    let pg = PostgresHarness::start().await.unwrap();
    for migration in [
        include_str!("../../../../../db/migrations/20261125_0017_qdrant_mixed_owner_v2.sql"),
        include_str!("../../../../../db/migrations/20261125_0018_pg_generic_owner_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0019_qdrant_generic_owner_v3.sql"),
        include_str!("../../../../../db/migrations/20261125_0020_operation_dag_run_governance_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0021_pg_vector_projection_v1.sql"),
        include_str!("../../../../../db/migrations/20261125_0022_pg_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261125_0023_qdrant_owner_v2_admission.sql"),
        include_str!("../../../../../db/migrations/20261127_0001_dataforseo_owner_v1_admission.sql"),
        include_str!("../../../../../db/migrations/20261127_0002_operation_dag_external_source_attestation_v1.sql"),
        include_str!("../../../../../db/migrations/20261127_0003_operation_dag_one_step_request_grants_v1.sql"),
        include_str!("../../../../../db/migrations/20261130_0004_ex02_pure_one_step_grant_v1.sql"),
        include_str!("../../../../../db/migrations/20261203_0001_truth_source_policy_confirmation.sql"),
        include_str!("../../../../../db/migrations/20261203_0002_truth_run_context_observation.sql"),
        include_str!("../../../../../db/migrations/20261203_0003_manual_editorial_native_task_ownership.sql"),
        include_str!("../../../../../db/migrations/20261203_0004_manual_editorial_native_completion.sql"),
        include_str!("../../../../../db/migrations/20261203_0005_manual_editorial_native_read.sql"),
        include_str!("../../../../../db/migrations/20261203_0006_editorial_generation_at_most_once.sql"),
        include_str!("../../../../../db/migrations/20261203_0007_editorial_generation_native_read.sql"),
        include_str!("../../../../../db/migrations/20261203_0008_editorial_evidence_observation.sql"),
        include_str!("../../../../../db/migrations/20261203_0009_editorial_generation_evidence_issuance.sql"),
        include_str!("../../../../../db/migrations/20261203_0011_web_owner_effect_fence.sql"),
        include_str!("../../../../../db/migrations/20261204_0003_raw_source_capture_read.sql"),
        include_str!("../../../../../db/migrations/20261204_0008_native_site_plan_commit.sql"),
        include_str!("../../../../../db/migrations/20261204_0010_knowledge_vector_at_most_once.sql"),
        include_str!("../../../../../db/migrations/20261204_0013_native_cms_review_transactions.sql"),
        include_str!("../../../../../db/migrations/20261204_0014_native_cms_exact_admission.sql"),
        include_str!("../../../../../db/migrations/20261204_0015_native_publishing_admission.sql"),
        include_str!("../../../../../db/migrations/20261204_0016_native_publishing_owner.sql"),
        include_str!("../../../../../db/migrations/20261206_0003_native_site_knowledge_observations.sql"),
        include_str!("../../../../../db/migrations/20261206_0004_site_knowledge_exact_start.sql"),
        include_str!("../../../../../db/migrations/20261206_0005_native_media_owner.sql"),
        include_str!("../../../../../db/migrations/20261206_0006_native_browser_observation.sql"),
        include_str!("../../../../../db/migrations/20261206_0007_browser_live_egress_authority.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&pg.pool).await.unwrap();
    }

    let tenant = "planning-tenant";
    let context = "planning-context";
    let business = "plan_business";
    let governance = "plan_governance";
    let writer = "plan_writer";
    let foreign = "plan_foreign";
    let password = "disposable_planning_test_password";
    let approval = "plan_approval";
    let issuer = "plan_issuer";
    let reserver = "plan_reserver";
    let reader="plan_observation_reader";
    let foreign_reader="plan_observation_foreign";
    let schema_writer="plan_schema_writer";
    let schema_reader="plan_schema_reader";
    let schema_foreign="plan_schema_foreign";
    let policy_start="plan_policy_start";
    let vector_owner="plan_vector_owner";
    let graph_owner="plan_graph_owner";
    let web_owner="plan_web_owner";
    let raw_owner="plan_raw_owner";
    let publication_owner="plan_publication_owner";
    for role in [business, governance, writer, foreign, approval, issuer, reserver,reader,foreign_reader,
        schema_writer,schema_reader,schema_foreign,policy_start,vector_owner,graph_owner,web_owner,raw_owner,publication_owner] {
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
            .bind(if role == foreign || role == foreign_reader || role == schema_foreign { "foreign-tenant" } else { tenant })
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
         GRANT EXECUTE ON FUNCTION pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text),
             pipeline.finish_site_plan_commit_v1(uuid,bytea,integer,integer,integer,text[]) TO {writer},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_site_state_for_run_v1(uuid,text,text,text,text,text,bytea,bytea),
             pipeline.read_knowledge_evidence_for_run_v1(uuid,text,text,text,text,text,bytea,bytea)
             TO {reader},{foreign_reader};
         GRANT USAGE ON SCHEMA site,monitoring,system TO {writer};
         GRANT SELECT ON site.site_scopes,site.keyword_clusters,site.cms_pages TO {writer};
         GRANT INSERT ON site.keyword_clusters TO {writer};
         GRANT UPDATE(dominant_intent,reason_payload,reason_version,status,updated_at)
             ON site.keyword_clusters TO {writer};
         GRANT INSERT(scope_signature,market,locale,country_code,visa_type,applicant_profile,page_count,status,last_reconciled_at)
             ON site.site_scopes TO {writer};
         GRANT UPDATE(market,locale,country_code,visa_type,applicant_profile,page_count,status,last_reconciled_at,updated_at)
             ON site.site_scopes TO {writer};
         GRANT SELECT,INSERT,UPDATE ON site.page_blueprints,site.page_nodes,
             site.link_recommendations,site.cannibalization_conflicts,site.navigation_trees,
             site.silo_groups,monitoring.seo_rebuild_dependencies,system.sync_outbox TO {writer};
         GRANT SELECT,INSERT,UPDATE,DELETE ON site.navigation_items TO {writer};"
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
    let reader_pg=pool_for(reader);
    let foreign_reader_pg=pool_for(foreign_reader);
    let schema_writer_pg=pool_for(schema_writer);
    let schema_reader_pg=pool_for(schema_reader);
    let schema_foreign_pg=pool_for(schema_foreign);
    let policy_start_pg=pool_for(policy_start);
    let vector_owner_pg=pool_for(vector_owner);
    let web_owner_pg=pool_for(web_owner);
    let raw_owner_pg=pool_for(raw_owner);
    assert!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM site.page_nodes")
        .fetch_one(&reader_pg).await.is_err());
    assert!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM extracted.rule_candidates")
        .fetch_one(&reader_pg).await.is_err());

    let scope = PlanningScopeV1::Visa(planning_contracts::VisaPlanningScopeV1 {
        market: "planning-site".into(),
        locale: "ru-RU".into(),
        country_code: "ES".into(),
        visa_type: "tourist".into(),
        applicant_profile: "standard".into(),
        raw_scope_tuple: None,
        scope_signature: None,
    });
    let signature = scope.signature().unwrap();
    let PlanningScopeV1::Visa(visa) = &scope else { unreachable!() };
    sqlx::query("INSERT INTO kb.visa_contexts(context_key,country_code,visa_family,citizenship_code) VALUES ($1,'ES','tourist','BY')")
        .bind(context).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES ($1,$2)")
        .bind(context).bind(tenant).execute(&pg.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO site.site_scopes(scope_signature,market,locale,country_code,visa_type,applicant_profile,context_key)
         VALUES($1,$2,$3,$4,$5,$6,$7)"
    ).bind(&signature).bind(&visa.market).bind(&visa.locale)
        .bind(&visa.country_code).bind(&visa.visa_type).bind(&visa.applicant_profile)
        .bind(context).execute(&pg.pool).await.unwrap();
    // The existing authority already accepts generic contexts. Preserve
    // both visa and non-visa bindings when adding the topic provisioning guard.
    sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES('ci-existing-generic-context',$1)")
        .bind(tenant).execute(&pg.pool).await.unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261207_0004_subject_context_ownership.sql"
    ))
    .execute(&pg.pool)
    .await
    .unwrap();
    for existing in [context, "ci-existing-generic-context"] {
        let owner: String = sqlx::query_scalar(
            "SELECT tenant_id FROM pipeline.tenant_context_ownership WHERE context_key=$1",
        )
        .bind(existing)
        .fetch_one(&pg.pool)
        .await
        .unwrap();
        assert_eq!(owner, tenant);
    }
    let topic = truth_domain::site_scope::TopicContextIdentity::new("furniture-shop", "warranty")
        .unwrap();
    let foreign_topic =
        truth_domain::site_scope::TopicContextIdentity::new("foreign-shop", "warranty").unwrap();
    for (key, owner) in [
        (topic.context_key(), tenant),
        (foreign_topic.context_key(), "foreign-tenant"),
        ("site|furniture-shop", tenant),
        ("topic|furniture-shop|materials", tenant),
    ] {
        sqlx::query(
            "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
             VALUES($1,$2)",
        )
        .bind(key)
        .bind(owner)
        .execute(&pg.pool)
        .await
        .unwrap();
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM kb.visa_contexts WHERE context_key=$1)",
        )
        .bind(key)
        .fetch_one(&pg.pool)
        .await
        .unwrap());
    }
    assert!(sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
         VALUES('topic|bad|',$1)",
    )
    .bind(tenant)
    .execute(&pg.pool)
    .await
    .is_err());
    // Even an accidental INSERT grant cannot let a normal business issuer
    // manufacture its own topic identity. Revoke the test-only grant before
    // exercising the real independent one-step flow below.
    sqlx::raw_sql(
        "GRANT INSERT ON pipeline.tenant_context_ownership TO plan_business",
    )
    .execute(&pg.pool)
    .await
    .unwrap();
    assert!(sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id)
         VALUES('topic|unauthorized|warranty',$1)",
    )
    .bind(tenant)
    .execute(&business_pg)
    .await
    .is_err());
    sqlx::raw_sql(
        "REVOKE INSERT ON pipeline.tenant_context_ownership FROM plan_business",
    )
    .execute(&pg.pool)
    .await
    .unwrap();
    for (key, allowed) in [
        (topic.context_key(), true),
        (foreign_topic.context_key(), false),
        ("topic|unregistered|warranty", false),
    ] {
        let run_id = Uuid::new_v4();
        let parent = operation_dag_parent_workflow_id_v2(&run_id.to_string());
        let issued = sqlx::query(
            "INSERT INTO pipeline.operation_dag_business_runs_v1
             (run_id,tenant_id,context_key,plan_hash,parent_workflow_id,expires_at)
             VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')",
        )
        .bind(run_id)
        .bind(tenant)
        .bind(key)
        .bind("a".repeat(64))
        .bind(parent)
        .execute(&business_pg)
        .await;
        assert_eq!(issued.is_ok(), allowed, "topic business authority: {key}");
    }
    // Upgrade the populated site-scope table, then provision a real topic
    // binding as DBA. No kb.visa_contexts placeholder is used.
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261207_0005_site_scope_subject_identity.sql"
    ))
    .execute(&pg.pool)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../../db/migrations/20261207_0006_keyword_cluster_identity.sql"
    ))
    .execute(&pg.pool)
    .await
    .unwrap();
    let topic_scope = PlanningScopeV1::Topic(planning_contracts::TopicPlanningScopeV1 {
        market: "furniture".into(),
        locale: "en-gb".into(),
        site_key: "furniture-shop".into(),
        topic_key: "warranty".into(),
        raw_scope_tuple: None,
        scope_signature: None,
    });
    let topic_signature = topic_scope.signature().unwrap();
    let migrated_visa: (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT subject_kind,visa_context_key,topic_context_key FROM site.site_scopes
         WHERE scope_signature=$1",
    )
    .bind(&signature)
    .fetch_one(&pg.pool)
    .await
    .unwrap();
    assert_eq!(migrated_visa, ("visa".into(), Some(context.into()), None));
    // A generic ownership binding alone does not satisfy the visa subtype.
    assert!(sqlx::query(
        "INSERT INTO site.site_scopes(scope_signature,market,locale,context_key)
         VALUES('ci-invalid-visa-scope','furniture','en-gb','ci-existing-generic-context')",
    )
    .execute(&pg.pool)
    .await
    .is_err());
    for (key, site_key) in [
        (topic.context_key(), "foreign-shop"),
        (context, "furniture-shop"),
        ("topic|unregistered|warranty", "unregistered"),
    ] {
        assert!(sqlx::query(
            "INSERT INTO site.site_scopes
             (scope_signature,market,locale,subject_kind,site_key,topic_key,context_key)
             VALUES($1,'furniture','en-gb','topic',$2,'warranty',$3)",
        )
        .bind(&topic_signature)
        .bind(site_key)
        .bind(key)
        .execute(&pg.pool)
        .await
        .is_err());
    }
    sqlx::query(
        "INSERT INTO site.site_scopes
         (scope_signature,market,locale,subject_kind,site_key,topic_key,context_key)
         VALUES($1,'furniture','en-gb','topic','furniture-shop','warranty',$2)",
    )
    .bind(&topic_signature)
    .bind(topic.context_key())
    .execute(&pg.pool)
    .await
    .unwrap();
    // Populate the old market-wide menu with another tenant's site.
    // The migration must preserve its visible row and isolate the group.
    let foreign_scope = PlanningScopeV1::Topic(planning_contracts::TopicPlanningScopeV1 {
        market: "furniture".into(), locale: "en-gb".into(),
        site_key: "foreign-shop".into(), topic_key: "warranty".into(),
        raw_scope_tuple: None, scope_signature: None,
    });
    let foreign_signature = foreign_scope.signature().unwrap();
    sqlx::query(
        "INSERT INTO site.site_scopes
         (scope_signature,market,locale,subject_kind,site_key,topic_key,context_key,page_count)
         VALUES($1,'furniture','en-gb','topic','foreign-shop','warranty',$2,1)",
    ).bind(&foreign_signature).bind(foreign_topic.context_key())
        .execute(&pg.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO site.page_nodes(page_node_key,scope_signature,page_type_key,dominant_intent,
         canonical_slug,canonical_url_path,lifecycle_state,menu_group)
         VALUES('ci-foreign-nav-page',$1,'hub_page','informational','warranty',
         '/foreign-shop/warranty/','planned','topic:warranty')",
    ).bind(&foreign_signature).execute(&pg.pool).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO site.navigation_trees(navigation_tree_key,market,locale)
         VALUES('ci-legacy-shared-menu','furniture','en-gb');
         INSERT INTO site.silo_groups(silo_group_key,group_type,label)
         VALUES('ci-legacy-shared-group','directory','Topic Warranty');",
    ).execute(&pg.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO site.navigation_items(navigation_item_key,navigation_tree_key,silo_group_key,
         page_node_key,scope_signature,item_type,label,url_path)
         VALUES('ci-foreign-nav-item','ci-legacy-shared-menu','ci-legacy-shared-group',
         'ci-foreign-nav-page',$1,'page','Foreign warranty','/foreign-shop/warranty/')",
    ).bind(&foreign_signature).execute(&pg.pool).await.unwrap();
    for (name,migration) in [
        ("20261207_0003_monitoring_observations.sql",include_str!("../../../../../db/migrations/20261207_0003_monitoring_observations.sql")),
        ("20261207_0007_navigation_scope_identity.sql",include_str!("../../../../../db/migrations/20261207_0007_navigation_scope_identity.sql")),
        ("20261207_0008_navigation_scope_admission.sql",include_str!("../../../../../db/migrations/20261207_0008_navigation_scope_admission.sql")),
        ("20261207_0009_authored_knowledge_schema.sql",include_str!("../../../../../db/migrations/20261207_0009_authored_knowledge_schema.sql")),
        ("20261207_0010_knowledge_schema_start_admission.sql",include_str!("../../../../../db/migrations/20261207_0010_knowledge_schema_start_admission.sql")),
        ("20261208_0001_installed_execution_policy.sql",include_str!("../../../../../db/migrations/20261208_0001_installed_execution_policy.sql")),
        ("20261208_0003_authored_entity_dictionary.sql",include_str!("../../../../../db/migrations/20261208_0003_authored_entity_dictionary.sql")),
        ("20261208_0004_authored_source_snapshots.sql",include_str!("../../../../../db/migrations/20261208_0004_authored_source_snapshots.sql")),
        ("20261208_0005_source_policy_revisions.sql",include_str!("../../../../../db/migrations/20261208_0005_source_policy_revisions.sql")),
        ("20261208_0006_knowledge_candidate_revisions.sql",include_str!("../../../../../db/migrations/20261208_0006_knowledge_candidate_revisions.sql")),
        ("20261208_0007_candidate_expert_decisions.sql",include_str!("../../../../../db/migrations/20261208_0007_candidate_expert_decisions.sql")),
        ("20261208_0008_knowledge_admissibility.sql",include_str!("../../../../../db/migrations/20261208_0008_knowledge_admissibility.sql")),
        ("20261208_0009_verified_knowledge.sql",include_str!("../../../../../db/migrations/20261208_0009_verified_knowledge.sql")),
        ("20261208_0010_verified_knowledge_read.sql",include_str!("../../../../../db/migrations/20261208_0010_verified_knowledge_read.sql")),
        ("20261208_0011_research_questions.sql",include_str!("../../../../../db/migrations/20261208_0011_research_questions.sql")),
        ("20261208_0012_source_fragment_decisions.sql",include_str!("../../../../../db/migrations/20261208_0012_source_fragment_decisions.sql")),
        ("20261208_0013_produced_input_history.sql",include_str!("../../../../../db/migrations/20261208_0013_produced_input_history.sql")),
        ("20261208_0014_native_voyage_paid_dispatch.sql",include_str!("../../../../../db/migrations/20261208_0014_native_voyage_paid_dispatch.sql")),
        ("20261208_0015_native_source_vector_search.sql",include_str!("../../../../../db/migrations/20261208_0015_native_source_vector_search.sql")),
        ("20261208_0016_prepare_source_embeddings.sql",include_str!("../../../../../db/migrations/20261208_0016_prepare_source_embeddings.sql")),
        ("20261208_0017_native_source_vector_index.sql",include_str!("../../../../../db/migrations/20261208_0017_native_source_vector_index.sql")),
        ("20261209_0001_source_matrix_receipts.sql",include_str!("../../../../../db/migrations/20261209_0001_source_matrix_receipts.sql")),
        ("20261209_0002_knowledge_graph_history.sql",include_str!("../../../../../db/migrations/20261209_0002_knowledge_graph_history.sql")),
        ("20261209_0003_published_graph_evidence.sql",include_str!("../../../../../db/migrations/20261209_0003_published_graph_evidence.sql")),
        ("20261210_0001_site_state_business_identity.sql",include_str!("../../../../../db/migrations/20261210_0001_site_state_business_identity.sql")),
        ("20261210_0002_site_projects.sql",include_str!("../../../../../db/migrations/20261210_0002_site_projects.sql")),
        ("20261210_0003_site_topics_workspace_policy.sql",include_str!("../../../../../db/migrations/20261210_0003_site_topics_workspace_policy.sql")),
        ("20261210_0004_workspace_knowledge_lineage.sql",include_str!("../../../../../db/migrations/20261210_0004_workspace_knowledge_lineage.sql")),
        ("20261210_0005_workspace_vector_dispatch.sql",include_str!("../../../../../db/migrations/20261210_0005_workspace_vector_dispatch.sql")),
        ("20261210_0006_workspace_raw_source_lineage.sql",include_str!("../../../../../db/migrations/20261210_0006_workspace_raw_source_lineage.sql")),
        ("20261210_0007_site_plan_snapshot_projection.sql",include_str!("../../../../../db/migrations/20261210_0007_site_plan_snapshot_projection.sql")),
        ("20261210_0008_site_plan_read.sql",include_str!("../../../../../db/migrations/20261210_0008_site_plan_read.sql")),
        ("20261210_0009_site_plan_installed_policy.sql",include_str!("../../../../../db/migrations/20261210_0009_site_plan_installed_policy.sql")),
        ("20261210_0010_site_inventory.sql",include_str!("../../../../../db/migrations/20261210_0010_site_inventory.sql")),
        ("20261210_0011_site_url_namespace.sql",include_str!("../../../../../db/migrations/20261210_0011_site_url_namespace.sql")),
        ("20261210_0012_page_route_plan.sql",include_str!("../../../../../db/migrations/20261210_0012_page_route_plan.sql")),
        ("20261210_0013_authored_cms_revisions.sql",include_str!("../../../../../db/migrations/20261210_0013_authored_cms_revisions.sql")),
        ("20261210_0014_site_design_revisions.sql",include_str!("../../../../../db/migrations/20261210_0014_site_design_revisions.sql")),
        ("20261210_0015_media_library.sql",include_str!("../../../../../db/migrations/20261210_0015_media_library.sql")),
        ("20261210_0016_media_revision_bindings.sql",include_str!("../../../../../db/migrations/20261210_0016_media_revision_bindings.sql")),
        ("20261210_0017_media_usage.sql",include_str!("../../../../../db/migrations/20261210_0017_media_usage.sql")),
        ("20261211_0001_site_media_installed_policy.sql",include_str!("../../../../../db/migrations/20261211_0001_site_media_installed_policy.sql")),
        ("20261211_0002_publication_dispatch_ledger.sql",include_str!("../../../../../db/migrations/20261211_0002_publication_dispatch_ledger.sql")),
        ("20261211_0003_image_rendition.sql",include_str!("../../../../../db/migrations/20261211_0003_image_rendition.sql")),
        ("20261211_0004_astro_snapshot.sql",include_str!("../../../../../db/migrations/20261211_0004_astro_snapshot.sql")),
        ("20261211_0005_astro_preview_policy.sql",include_str!("../../../../../db/migrations/20261211_0005_astro_preview_policy.sql")),
        ("20261211_0006_astro_release_preflight.sql",include_str!("../../../../../db/migrations/20261211_0006_astro_release_preflight.sql")),
        ("20261211_0007_astro_site_admission.sql",include_str!("../../../../../db/migrations/20261211_0007_astro_site_admission.sql")),
        ("20261211_0008_astro_site_finalization.sql",include_str!("../../../../../db/migrations/20261211_0008_astro_site_finalization.sql")),
        ("20261211_0009_astro_release_artifact_identity.sql",include_str!("../../../../../db/migrations/20261211_0009_astro_release_artifact_identity.sql")),
        ("20261211_0010_retire_page_publication.sql",include_str!("../../../../../db/migrations/20261211_0010_retire_page_publication.sql")),
        ("20261213_0015_supplied_pdf_import.sql",include_str!("../../../../../db/migrations/20261213_0015_supplied_pdf_import.sql")),
        ("20261213_0017_supplied_office_import.sql",include_str!("../../../../../db/migrations/20261213_0017_supplied_office_import.sql")),
        ("20261215_0001_astro_media_binding_shape.sql",include_str!("../../../../../db/migrations/20261215_0001_astro_media_binding_shape.sql")),
        ("20261215_0002_astro_approval_identity.sql",include_str!("../../../../../db/migrations/20261215_0002_astro_approval_identity.sql")),
        ("20261216_0001_authored_graph_evidence.sql",include_str!("../../../../../db/migrations/20261216_0001_authored_graph_evidence.sql")),
        ("20261216_0002_stored_graph_transport.sql",include_str!("../../../../../db/migrations/20261216_0002_stored_graph_transport.sql")),
        ("20261217_0001_knowledge_editions.sql",include_str!("../../../../../db/migrations/20261217_0001_knowledge_editions.sql")),
        ("20261217_0002_knowledge_windows.sql",include_str!("../../../../../db/migrations/20261217_0002_knowledge_windows.sql")),
        ("20261217_0003_knowledge_edition_lineage.sql",include_str!("../../../../../db/migrations/20261217_0003_knowledge_edition_lineage.sql")),
        ("20261217_0004_edition_revision_keys.sql",include_str!("../../../../../db/migrations/20261217_0004_edition_revision_keys.sql")),
        ("20261217_0005_graph_policy_edition.sql",include_str!("../../../../../db/migrations/20261217_0005_graph_policy_edition.sql")),
        ("20261217_0006_claim_edition_keys.sql",include_str!("../../../../../db/migrations/20261217_0006_claim_edition_keys.sql")),
        ("20261217_0009_knowledge_window_integrity.sql",include_str!("../../../../../db/migrations/20261217_0009_knowledge_window_integrity.sql")),
        ("20261217_0010_verified_review.sql",include_str!("../../../../../db/migrations/20261217_0010_verified_review.sql")),
        ("20261217_0012_verified_window_capacity.sql",include_str!("../../../../../db/migrations/20261217_0012_verified_window_capacity.sql")),
        ("20261217_0013_site_work_overview.sql",include_str!("../../../../../db/migrations/20261217_0013_site_work_overview.sql")),
        ("20261217_0014_stage3_retrieval.sql",include_str!("../../../../../db/migrations/20261217_0014_stage3_retrieval.sql")),
        ("20261217_0015_stage3_search_scope.sql",include_str!("../../../../../db/migrations/20261217_0015_stage3_search_scope.sql")),
        ("20261213_0014_monitoring_revision_association.sql",include_str!("../../../../../db/migrations/20261213_0014_monitoring_revision_association.sql")),
        ("20261218_0001_stage4_graph_reads.sql",include_str!("../../../../../db/migrations/20261218_0001_stage4_graph_reads.sql")),
        ("20261218_0002_graph_workspace_lineage.sql",include_str!("../../../../../db/migrations/20261218_0002_graph_workspace_lineage.sql")),
        ("20261219_0001_site_identity.sql",include_str!("../../../../../db/migrations/20261219_0001_site_identity.sql")),
        ("20261219_0002_topic_revision_patch.sql",include_str!("../../../../../db/migrations/20261219_0002_topic_revision_patch.sql")),
        ("20261219_0003_site_architecture.sql",include_str!("../../../../../db/migrations/20261219_0003_site_architecture.sql")),
        ("20261219_0004_authored_batches.sql",include_str!("../../../../../db/migrations/20261219_0004_authored_batches.sql")),
        ("20261219_0006_site_plan_upload.sql",include_str!("../../../../../db/migrations/20261219_0006_site_plan_upload.sql")),
        ("20261219_0007_design_assignments.sql",include_str!("../../../../../db/migrations/20261219_0007_design_assignments.sql")),
        ("20261219_0008_media_versions.sql",include_str!("../../../../../db/migrations/20261219_0008_media_versions.sql")),
        ("20261219_0009_private_astro.sql",include_str!("../../../../../db/migrations/20261219_0009_private_astro.sql")),
        ("20261219_0010_astro_incremental.sql",include_str!("../../../../../db/migrations/20261219_0010_astro_incremental.sql")),
        ("20261219_0011_astro_preview_plan.sql",include_str!("../../../../../db/migrations/20261219_0011_astro_preview_plan.sql")),
    ] {
        if name == "20261217_0004_edition_revision_keys.sql" {
            // Exercise a populated upgrade, then apply the same migration
            // normally to the empty database for all native scenarios.
            let mut lineage = pg.pool.begin().await.unwrap();
            let upgrade = migration.split_once("\nBEGIN;\n").unwrap().1
                .trim_end().strip_suffix("COMMIT;").unwrap();
            for statement in [
                include_str!("knowledge_edition_lineage.sql"),
                upgrade,
                include_str!("knowledge_edition_writes.sql"),
                include_str!("../../../../../db/migrations/20261217_0005_graph_policy_edition.sql")
                    .split_once("\nBEGIN;\n").unwrap().1.trim_end().strip_suffix("COMMIT;").unwrap(),
                include_str!("../../../../../db/migrations/20261217_0006_claim_edition_keys.sql")
                    .split_once("\nBEGIN;\n").unwrap().1.trim_end().strip_suffix("COMMIT;").unwrap(),
                include_str!("knowledge_claim_editions.sql"),
                include_str!("../../../../../db/migrations/20261217_0009_knowledge_window_integrity.sql")
                    .split_once("\nBEGIN;\n").unwrap().1.trim_end().strip_suffix("COMMIT;").unwrap(),
                include_str!("knowledge_window_integrity.sql"),
                include_str!("../../../../../db/migrations/20261217_0010_verified_review.sql")
                    .split_once("\nBEGIN;\n").unwrap().1.trim_end().strip_suffix("COMMIT;").unwrap(),
                include_str!("verified_review.sql"),
                include_str!("../../../../../db/migrations/20261217_0012_verified_window_capacity.sql")
                    .split_once("\nBEGIN;\n").unwrap().1.trim_end().strip_suffix("COMMIT;").unwrap(),
                include_str!("../../../../../db/migrations/20261217_0013_site_work_overview.sql")
                    .split_once("\nBEGIN;\n").unwrap().1.trim_end().strip_suffix("COMMIT;").unwrap(),
                include_str!("verified_review_capacity.sql"),
                include_str!("site_overview.sql"),
                "SET CONSTRAINTS ALL IMMEDIATE",
            ] {
                sqlx::raw_sql(statement).execute(&mut *lineage).await.unwrap();
            }
            lineage.rollback().await.unwrap();
        }
        sqlx::raw_sql(migration).execute(&pg.pool).await
            .unwrap_or_else(|error| panic!("migration {name} failed: {error:?}"));
    }
    // Two independent reads may be seconds apart. Only the current
    // evaluation clock can vary, and only while the source remains fresh.
    let identity_sql = "SELECT pipeline.astro_approval_identity_v1($1)";
    let approval_sample = |evaluated: i64, observed: i64, revision: i64| serde_json::json!([{
        "decision": {"revision": revision},
        "evidence": [{"material": {"knowledge": {"current_admission": {
            "evaluated_at_utc_seconds": evaluated,
            "basis": {"observed_at_utc_seconds": observed},
            "policy": {"policy": {"freshness_ttl_days": 1}}
        }}}}]
    }]);
    let identity = sqlx::query_scalar::<_,serde_json::Value>(identity_sql)
        .bind(approval_sample(101,100,1)).fetch_one(&pg.pool).await.unwrap();
    for (sample, same) in [
        (approval_sample(86499,100,1),true),
        (approval_sample(102,101,1),false),
        (approval_sample(102,100,2),false),
    ] {
        let other = sqlx::query_scalar::<_,serde_json::Value>(identity_sql)
            .bind(sample).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(identity == other,same);
    }
    for evaluated in [99,86500] {
        let err = sqlx::query_scalar::<_,serde_json::Value>(identity_sql)
            .bind(approval_sample(evaluated,100,1)).fetch_one(&pg.pool).await.unwrap_err();
        assert_eq!(err.as_database_error().unwrap().code().as_deref(),Some("AV005"));
    }
    let retired_writers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
         WHERE n.nspname='pipeline' AND p.proname IN (
           'record_publishing_admission_v1','finalize_publishing_release_v1',
           'require_publishing_rollback_v1','reserve_publishing_rollback_v1',
           'record_publishing_rollback_v1')")
        .fetch_one(&pg.pool).await.unwrap();
    assert_eq!(retired_writers,0);
    let lock_retained: bool = sqlx::query_scalar(
        "SELECT to_regprocedure('pipeline.lock_publishing_cms_state_v1(text,text)') IS NOT NULL")
        .fetch_one(&pg.pool).await.unwrap();
    assert!(lock_retained,"Astro finalization requires the shared CMS row lock");
    let site_writers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
         WHERE n.nspname='pipeline' AND p.proname IN (
           'record_astro_publishing_admission_v1','reserve_publishing_delivery_v1',
           'record_publishing_delivery_v1','record_publishing_verification_v1',
           'finalize_astro_publishing_release_v1')")
        .fetch_one(&pg.pool).await.unwrap();
    assert_eq!(site_writers,5);
    eprintln!("CI_ASTRO_ONLY_PUBLICATION_WRITERS=PASS exact_migration");
    // Disposable fixture grants only. Production role provisioning remains explicit.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.prepare_site_plan_commit_v1(uuid,text,text,text,bytea,bytea,text) TO {writer},{foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_site_identity_for_run_v1(uuid,text,text,text,text,text,bytea,bytea) TO {reader},{foreign_reader};
         GRANT EXECUTE ON FUNCTION pipeline.site_plan_snapshot_rows_v1(text) TO {writer};
         GRANT EXECUTE ON FUNCTION pipeline.begin_publishing_owner_v1(uuid,text,text,text,bytea,text,jsonb),
             pipeline.confirm_publishing_owner_v1(uuid,text,uuid,bytea) TO {publication_owner};
         GRANT EXECUTE ON FUNCTION pipeline.commit_media_library_v2(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.list_media_library_v2(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_media_usage_v2(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.commit_media_library_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_media_library_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.list_media_library_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_media_usage_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.commit_site_design_v2(uuid,text,bytea,bytea,text,text,jsonb) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.pin_astro_snapshot_v1(uuid,text,bytea,bytea,text,text,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.resolve_site_design_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.commit_site_design_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_site_design_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.list_site_design_history_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.commit_cms_content_v2(uuid,text,bytea,bytea,text,text,jsonb) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.request_cms_review_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.review_cms_content_v2(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.commit_cms_content_v1(uuid,text,bytea,bytea,text,text,boolean,jsonb) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_cms_content_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.list_cms_content_history_v2(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.list_cms_content_review_history_v2(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.compare_saved_content_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.list_cms_content_history_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.review_cms_content_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_cms_content_comparison_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.list_cms_content_review_history_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.select_cms_authored_approved_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.commit_page_route_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_page_route_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_site_inventory_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.read_site_plan_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.begin_web_owner_effect_v1(uuid,text,text,text,text,text,text,bytea,bytea),
             pipeline.confirm_web_owner_effect_v1(text,uuid,bytea) TO {web_owner};
         GRANT EXECUTE ON FUNCTION pipeline.read_raw_source_capture_v1(uuid,text,text,text,bytea,bytea),
             pipeline.record_raw_source_registration_v1(uuid,text,text,text,text,text,bytea,bytea,bigint) TO {raw_owner};
         GRANT USAGE ON SCHEMA raw TO {raw_owner};
         GRANT INSERT,SELECT ON raw.pages,raw.sections TO {raw_owner};
         GRANT USAGE ON SEQUENCE raw.pages_id_seq,raw.sections_id_seq TO {raw_owner};
         GRANT EXECUTE ON FUNCTION pipeline.commit_site_topic_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.commit_site_plan_v2(uuid,text,bytea,bytea,text,text,jsonb) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.upload_site_plan_v1(uuid,text,bytea,bytea,text,text,jsonb) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.commit_page_route_v2(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_site_plan_v2(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.read_site_inventory_v2(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.commit_site_topic_v2(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.list_site_topics_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.create_site_project_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.commit_site_project_v2(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.commit_site_project_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.list_site_projects_v1(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.commit_knowledge_schema_v2(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_schema_v2(uuid,text,bytea,bytea,text) TO {schema_reader},{schema_foreign};
         GRANT EXECUTE ON FUNCTION pipeline.write_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text,text,boolean) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.import_authored_source_v1(uuid,text,bytea,bytea,text,text,text,integer),
             pipeline.import_supplied_pdf_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer),
             pipeline.import_supplied_office_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_source_catalog_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.prepare_source_embeddings_v1(uuid,text,bytea,bytea,text),
             pipeline.prepare_source_rerank_v1(uuid,text,bytea,bytea,text),
             pipeline.review_source_search_v1(uuid,text,bytea,bytea,text),
             pipeline.review_source_search_v2(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.commit_source_policy_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_source_policy_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.write_knowledge_candidate_v1(uuid,text,bytea,bytea,text,text,boolean) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_candidate_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.record_candidate_expert_decision_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.query_candidate_expert_decisions_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_admissibility_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.write_verified_knowledge_v1(uuid,text,bytea,bytea,text,text,boolean) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_verified_knowledge_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.search_verified_knowledge_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.commit_research_question_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.query_research_questions_v1(uuid,text,bytea,bytea,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.read_knowledge_window_v2(uuid,text,bytea,bytea,text,text) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.record_source_fragment_decision_v1(uuid,text,bytea,bytea,text,text) TO {schema_writer};
         GRANT EXECUTE ON FUNCTION pipeline.read_source_fragment_decision_v1(uuid,text,bytea,bytea,text),
             pipeline.read_source_matrix_revision_v1(uuid,text,bytea,bytea,text),
             pipeline.prepare_knowledge_graph_history_v1(uuid,text,bytea,bytea,text),
             pipeline.prepare_page_inventory_graph_v1(uuid,text,bytea,bytea,text),
             pipeline.prepare_topic_graph_v1(uuid,text,bytea,bytea,text),
             pipeline.prepare_site_graph_v1(uuid,text,bytea,bytea,text),
             pipeline.read_graph_revision_pair_v1(uuid,text,bytea,bytea,text),
             pipeline.knowledge_graph_receipt_v1(uuid,text,bytea,bytea,text,text,bytea) TO {schema_reader};
         GRANT EXECUTE ON FUNCTION pipeline.authorize_site_architect_local_run_v1(uuid,text,text,bytea) TO {policy_start};
         GRANT EXECUTE ON FUNCTION pipeline.verify_site_architect_local_start_v1(uuid,text,text,bytea) TO {policy_start};
         GRANT EXECUTE ON FUNCTION
             pipeline.begin_knowledge_vector_v1(uuid,text,text,text,bytea,bytea,text,text),
             pipeline.confirm_knowledge_vector_v1(uuid,uuid,text,bytea,bigint[],bigint[],bigint),
             pipeline.read_knowledge_vector_admission_v1(uuid,text,bytea,bytea),
             pipeline.read_knowledge_vector_receipt_v1(uuid,text,text,text),
             pipeline.begin_knowledge_rerank_v1(uuid,text,text,text,text,bytea,bytea,boolean),
             pipeline.confirm_knowledge_rerank_v1(uuid,text,uuid,text,bytea,bigint,bigint),
             pipeline.begin_knowledge_multimodal_v1(uuid,text,text,text,text,bytea,bytea,bytea,jsonb,boolean),
             pipeline.confirm_knowledge_multimodal_v1(uuid,text,uuid,text,jsonb,bigint),
             pipeline.authorize_multimodal_read_v1(uuid,text,bytea,text,bytea),
             pipeline.authorize_multimodal_search_v1(uuid,text,bytea,text,bytea,bytea),
             pipeline.authorize_scoped_multimodal_search_v2(uuid,text,bytea,bytea,text),
             pipeline.authorize_scoped_entity_vectors_v2(uuid,text,bytea,bytea,text),
             pipeline.begin_knowledge_embedding_v2(uuid,text,text,text,text,bytea,bytea,text,boolean,jsonb),
             pipeline.confirm_knowledge_embedding_v2(uuid,text,uuid,text,text,bigint,bigint,bytea),
             pipeline.find_knowledge_embedding_reuse_v1(uuid,text,bytea,text,bytea,jsonb),
             pipeline.authorize_source_vector_search_v1(uuid,text,bytea,text,text,bytea),
             pipeline.authorize_source_text_search_v1(uuid,text,bytea,bytea,text),
             pipeline.source_vector_scope_v1(uuid,text,bytea,text,text,bytea,boolean),
             pipeline.source_text_scope_v1(uuid,text,bytea,bytea,text),
             pipeline.authorize_source_discovery_v1(uuid,text,bytea,bytea,text),
             pipeline.authorize_source_matrix_v1(uuid,text,bytea,bytea,text),
             pipeline.load_source_matrix_receipt_v1(uuid,text,bytea,bytea,text,text),
             pipeline.record_source_matrix_receipt_v1(uuid,text,bytea,bytea,text,text,bytea),
             pipeline.authorize_source_vector_index_v1(uuid,text,bytea,text,text,bytea),
             pipeline.authorize_embedding_read_v1(uuid,text,bytea,text,text,bytea) TO {vector_owner};"
    ))).execute(&pg.pool).await.unwrap();
    // Prove the two grouped logins retain exact, mutually exclusive
    // function capabilities. Neither gets direct table access.
    for (signature,write) in [
        ("pipeline.commit_site_topic_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.commit_site_plan_v2(uuid,text,bytea,bytea,text,text,jsonb)",true),
        ("pipeline.upload_site_plan_v1(uuid,text,bytea,bytea,text,text,jsonb)",true),
        ("pipeline.commit_page_route_v2(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.read_site_plan_v2(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_site_inventory_v2(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_site_topic_v2(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.list_site_topics_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.create_site_project_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.commit_site_project_v2(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.commit_site_project_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.list_site_projects_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_site_plan_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_site_inventory_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_media_library_v2(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.list_media_library_v2(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_media_usage_v2(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_media_library_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.read_media_library_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.list_media_library_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_media_usage_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_site_design_v2(uuid,text,bytea,bytea,text,text,jsonb)",true),
        ("pipeline.pin_astro_snapshot_v1(uuid,text,bytea,bytea,text,text,text)",false),
        ("pipeline.resolve_site_design_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_site_design_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.read_site_design_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.list_site_design_history_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_cms_content_v2(uuid,text,bytea,bytea,text,text,jsonb)",true),
        ("pipeline.request_cms_review_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.review_cms_content_v2(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.commit_cms_content_v1(uuid,text,bytea,bytea,text,text,boolean,jsonb)",true),
        ("pipeline.read_cms_content_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.list_cms_content_history_v2(uuid,text,bytea,bytea,text)",false),
        ("pipeline.list_cms_content_review_history_v2(uuid,text,bytea,bytea,text)",false),
        ("pipeline.compare_saved_content_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.list_cms_content_history_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.review_cms_content_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.read_cms_content_comparison_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.list_cms_content_review_history_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.select_cms_authored_approved_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_page_route_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.read_page_route_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_knowledge_schema_v2(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.read_knowledge_schema_v2(uuid,text,bytea,bytea,text)",false),
        ("pipeline.write_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text,text,boolean)",true),
        ("pipeline.read_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.import_authored_source_v1(uuid,text,bytea,bytea,text,text,text,integer)",true),
        ("pipeline.import_supplied_pdf_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer)",true),
        ("pipeline.import_supplied_office_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer)",true),
        ("pipeline.read_source_catalog_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.prepare_source_embeddings_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.prepare_source_rerank_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.review_source_search_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_source_policy_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.read_source_policy_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.write_knowledge_candidate_v1(uuid,text,bytea,bytea,text,text,boolean)",true),
        ("pipeline.read_knowledge_candidate_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.record_candidate_expert_decision_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.query_candidate_expert_decisions_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_knowledge_admissibility_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.write_verified_knowledge_v1(uuid,text,bytea,bytea,text,text,boolean)",true),
        ("pipeline.read_verified_knowledge_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.search_verified_knowledge_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.commit_research_question_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.query_research_questions_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_knowledge_window_v2(uuid,text,bytea,bytea,text,text)",false),
        ("pipeline.record_source_fragment_decision_v1(uuid,text,bytea,bytea,text,text)",true),
        ("pipeline.read_source_fragment_decision_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_source_matrix_revision_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.prepare_knowledge_graph_history_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.prepare_page_inventory_graph_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.prepare_topic_graph_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.prepare_site_graph_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.read_graph_revision_pair_v1(uuid,text,bytea,bytea,text)",false),
        ("pipeline.knowledge_graph_receipt_v1(uuid,text,bytea,bytea,text,text,bytea)",false),
    ] {
        for (pool,expected) in [(&schema_writer_pg,write),(&schema_reader_pg,!write)] {
            let actual:bool=sqlx::query_scalar("SELECT has_function_privilege(current_user,$1,'EXECUTE')")
                .bind(signature).fetch_one(pool).await.unwrap();
            assert_eq!(actual,expected,"capability separation: {signature}");
        }
    }
    for table in ["kb.knowledge_entity_dictionary_revisions_v1","kb.authored_source_snapshots_v1",
        "kb.source_policy_revisions_v1","kb.knowledge_candidate_revisions_v1",
        "kb.candidate_expert_decisions_v1","kb.verified_knowledge_revisions_v1",
        "kb.research_question_revisions_v1","kb.source_fragment_decision_revisions_v1"] {
        // Resolve the relation through the fixture administrator. A missing
        // schema USAGE is intentionally not granted to the owner logins.
        let oid:sqlx::postgres::types::Oid=sqlx::query_scalar("SELECT $1::regclass::oid")
            .bind(table).fetch_one(&pg.pool).await.unwrap();
        for pool in [&schema_writer_pg,&schema_reader_pg] {
            let access:bool=sqlx::query_scalar(
                "SELECT has_any_column_privilege(current_user,$1,'SELECT,INSERT,UPDATE')
                   OR has_table_privilege(current_user,$1,'DELETE,TRUNCATE')")
                .bind(oid).fetch_one(pool).await.unwrap();
            assert!(!access,"direct table access: {table}");
        }
    }
    for pool in [&schema_writer_pg,&schema_reader_pg,&schema_foreign_pg,&policy_start_pg] {
        assert!(sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
            .bind("site|unadmitted-direct-insert").bind(tenant).execute(pool).await.is_err());
        assert!(sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
            .bind("topic|furniture-shop|unadmitted-direct-insert").bind(tenant).execute(pool).await.is_err());
    }
    eprintln!("CI_KNOWLEDGE_GROUPED_CAPABILITIES=PASS two_logins exact_functions no_direct_tables");
    // The full first-site DAG needs six effect dispatches: project, topic,
    // plan read, commit, persisted plan read and inventory. Authoring is pure.
    // Only the disposable workspace fixture has this budget; installed defaults stay unchanged.
    let workspace="workspace|ci-sites";
    sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
        .bind(workspace).bind(tenant).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
        (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds,max_voyage_run_cost_micros)
        VALUES($1::name,$2,$3,'ci-native-principal',1,ARRAY['publication.media.inspect','publication.media.materialize','publication.media.rendition','publication.preview.build','publication.preview.read','publication.browser.observe_private','publication.release.prepare','publication.release.check_astro','publication.deliver','publication.readback','postgres.site_state.read','postgres.site.project.create','postgres.site.project.edit','postgres.site.project.commit','postgres.site.project.list','postgres.site.topic.commit','postgres.site.topic.edit','postgres.site_plan.commit_v2','postgres.page_route.commit_v2','postgres.site_plan.read_v2','postgres.site_inventory.read_v2','postgres.site.topic.list','postgres.knowledge.schema.read','postgres.knowledge.schema.commit','postgres.evidence.authored_source.import','postgres.evidence.sources.read','postgres.knowledge.research_question.commit','postgres.knowledge.research_questions.query','knowledge.embeddings.compute','knowledge.rerank','knowledge.multimodal.compute','web.public_page.fetch_and_persist','evidence.raw_source.register','postgres.site_plan.read','postgres.site_plan.commit','postgres.site_inventory.read','postgres.page_route.commit','postgres.page_route.read','postgres.media.library.commit','postgres.media.library.read','postgres.media.library.list','postgres.media.library.usage','postgres.design.site_spec.commit','postgres.design.site_spec.read','postgres.design.site_spec.history','postgres.cms.content.commit_v2','postgres.cms.content.request_review','postgres.cms.content.review_v2','postgres.cms.content.commit','postgres.cms.content.read','postgres.cms.content.history','postgres.cms.content.review','postgres.cms.content.compare','postgres.cms.content.review_history','postgres.cms.content.approved'],524288,6,600,0)")
        .bind(policy_start).bind(workspace).bind(tenant).execute(&pg.pool).await.unwrap();
    for owned_context in [context,topic.context_key(),"site|furniture-shop"] {
        sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
            (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds,max_voyage_run_cost_micros)
            VALUES($1::name,$2,$3,'ci-native-principal',1,ARRAY['postgres.knowledge.schema.commit','postgres.knowledge.schema.read','postgres.site_state.read','postgres.site_plan.read','postgres.site_plan.commit','postgres.site_inventory.read','postgres.page_route.commit','postgres.page_route.read','postgres.media.library.commit','postgres.media.library.read','postgres.media.library.list','postgres.media.library.usage','postgres.design.site_spec.commit','postgres.design.site_spec.read','postgres.design.site_spec.history','postgres.design.site_spec.resolve','postgres.cms.content.commit','postgres.cms.content.read','postgres.cms.content.history','postgres.cms.content.review','postgres.cms.content.compare','postgres.cms.content.review_history','postgres.cms.content.approved','postgres.knowledge_evidence.read','postgres.knowledge.entities.commit','postgres.knowledge.entities.read','postgres.evidence.authored_source.import','postgres.evidence.sources.read','postgres.evidence.sources.prepare_embeddings','postgres.evidence.sources.prepare_rerank','postgres.evidence.sources.review_search','postgres.evidence.source_policy.commit','postgres.evidence.source_policy.read','postgres.knowledge.candidate.commit','postgres.knowledge.candidate.read','postgres.knowledge.expert_decision.record','postgres.knowledge.expert_decisions.query','postgres.knowledge.admissibility.assess','postgres.knowledge.verified.commit','postgres.knowledge.verified.read','postgres.knowledge.verified.search','postgres.knowledge.research_question.commit','postgres.knowledge.research_questions.query','postgres.knowledge.source_fragment_decision.record','postgres.knowledge.source_fragment_decision.read','knowledge.embeddings.compute','knowledge.rerank','knowledge.multimodal.compute','qdrant.knowledge.multimodal.read','qdrant.knowledge.multimodal.search','qdrant.knowledge.vector_candidates.search','qdrant.knowledge.embeddings.read','qdrant.knowledge.source_vectors.index','qdrant.knowledge.source_vectors.search','qdrant.knowledge.source_text.search','qdrant.knowledge.source_vectors.discover','qdrant.knowledge.source_vectors.analyze','postgres.knowledge.semantic_analysis.read','postgres.graph.knowledge_history.prepare','postgres.graph.page_inventory.prepare','postgres.graph.topic.prepare','postgres.graph.site.prepare','postgres.graph.revisions.compare','neo4j.graph.projection.materialize','neo4j.graph.neighborhood.read','neo4j.graph.impact.analyze','neo4j.graph.pagerank.analyze','neo4j.graph.communities.analyze','neo4j.graph.similarity.analyze','neo4j.graph.links.discover'],524288,5,600,100)")
            .bind(policy_start).bind(owned_context).bind(tenant).execute(&pg.pool).await.unwrap();
    }
    assert!(sqlx::query("UPDATE pipeline.site_architect_execution_policies_v1 SET revision=2")
        .execute(&policy_start_pg).await.is_err());
    assert!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pipeline.operation_dag_business_runs_v1")
        .fetch_one(&policy_start_pg).await.is_err());
    for pool in [&schema_writer_pg,&schema_reader_pg,&schema_foreign_pg] {
        assert!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM kb.knowledge_schema_revisions_v1")
            .fetch_one(pool).await.is_err());
    }
    let foreign_navigation: (String,String,String) = sqlx::query_as(
        "SELECT i.navigation_tree_key,i.label,g.scope_signature
         FROM site.navigation_items i JOIN site.silo_groups g USING(silo_group_key)
         WHERE i.navigation_item_key='ci-foreign-nav-item'",
    ).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(foreign_navigation,(
        format!("navigation_scope:{foreign_signature}"),"Foreign warranty".into(),foreign_signature.clone()));
    assert_eq!(sqlx::query_scalar::<_,String>(
        "SELECT status FROM site.navigation_trees WHERE navigation_tree_key='ci-legacy-shared-menu'")
        .fetch_one(&pg.pool).await.unwrap(),"superseded");
    assert!(sqlx::query(
        "UPDATE site.navigation_items SET scope_signature=$1 WHERE navigation_item_key='ci-foreign-nav-item'")
        .bind(&topic_signature).execute(&pg.pool).await.is_err());
    assert!(sqlx::query("UPDATE site.site_scopes SET market='other' WHERE scope_signature=$1")
        .bind(&topic_signature)
        .execute(&writer_pg)
        .await
        .is_err());
    assert!(sqlx::query(
        "UPDATE site.site_scopes SET country_code='ES' WHERE scope_signature=$1"
    )
    .bind(&topic_signature)
    .execute(&writer_pg)
    .await
    .is_err());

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
          VALUES ($1::name,$2,$3,'ci-planning-principal','ci-plan-v1',$4::jsonb)",approval),
        ("INSERT INTO pipeline.operation_dag_one_step_start_principals_v1
          (role_name,context_key,tenant_id,principal_id,policy_id,max_limits)
          VALUES ($1::name,$2,$3,'ci-planning-principal','ci-plan-v1',$4::jsonb)",reserver),
    ] {
        for owned_context in [context, topic.context_key()] {
            sqlx::query(query).bind(role).bind(owned_context).bind(tenant).bind(&limits)
                .execute(&pg.pool).await.unwrap();
        }
    }
    // The caller supplies independent typed plan data, not a mandatory
    // preceding IA Workflow. The canonical reconciliation creates required links.
    let page = |key: &str, slug: &str, path: &str, kind: &str, parent: &str,
                depth:u32, family:&str| PlannedPageV1 {
        page_node_key:key.into(),scope_signature:signature.clone(),
        keyword_cluster_key:String::new(),blueprint_key:String::new(),
        page_type_key:kind.into(),dominant_intent:"informational".into(),
        canonical_slug:slug.into(),canonical_url_path:path.into(),
        lifecycle_state:"planned".into(),parent_page_node_key:parent.into(),
        hierarchy_depth:depth,menu_group:"visa:es".into(),
        breadcrumb_policy:"path_segments".into(),canonical_url_family:family.into(),
    };
    let tree=IaBuildOutputV1 {
        keyword_clusters: Vec::new(),
        page_nodes:vec![
            page("ci-country","spain","/ru/visas/spain/","country_hub_page","",2,"visa_country_silo"),
            page("ci-visa","tourist","/ru/visas/spain/tourist/","hub_page","ci-country",3,"visa_type_silo"),
        ],
        page_blueprints:Vec::new(),cannibalization_conflicts:Vec::new(),
    };
    let changes=ReconcileSite::evaluate(&SiteReconcileInputV1 {
        tree,links:LinkPlanOutputV1 {links:Vec::new()},
        current:SiteSnapshotV1 {scope,tree:IaBuildOutputV1 {
            keyword_clusters: Vec::new(),
            page_nodes:Vec::new(),page_blueprints:Vec::new(),cannibalization_conflicts:Vec::new(),
        },links:LinkPlanOutputV1 {links:Vec::new()},published_page_keys:Vec::new()},
    }).unwrap();
    assert_eq!(changes.tree.page_nodes.len(),2);
    assert_eq!(changes.links.links.len(),2);
    let changes_bytes=serde_json::to_vec(&changes).unwrap();
    // Independently supplied explicit non-visa tree. The commit does not
    // require a preceding IA run or invented keyword-cluster evidence.
    let mut topic_tree = changes.tree.clone();
    topic_tree.page_nodes = [
        ("ci-topic-root", "warranty", "/en-gb/furniture-shop/warranty/", "", "hub_page", 1, "topic_silo"),
        ("ci-topic-care", "care", "/en-gb/furniture-shop/warranty/care/", "ci-topic-root", "detail_page", 2, "topic_leaf"),
    ].into_iter().map(|(key, slug, path, parent, kind, depth, family)| PlannedPageV1 {
        page_node_key:key.into(),scope_signature:topic_signature.clone(),
        keyword_cluster_key:String::new(),blueprint_key:String::new(),
        page_type_key:kind.into(),dominant_intent:"informational".into(),
        canonical_slug:slug.into(),canonical_url_path:path.into(),
        lifecycle_state:"planned".into(),parent_page_node_key:parent.into(),
        hierarchy_depth:depth,menu_group:"topic:warranty".into(),
        breadcrumb_policy:"path_segments".into(),canonical_url_family:family.into(),
    }).collect();
    topic_tree.keyword_clusters = vec![planning_contracts::OpportunityKeywordClusterV1 {
        cluster_key: "ci-topic-warranty-care".into(),
        scope_signature: topic_signature.clone(),
        seed_keyword: "furniture care".into(),
        dominant_intent: "informational".into(),
        status: "candidate".into(),
        cluster_version: 1,
        reason_code: "ci_supplied_candidate".into(),
        topic_keys: vec!["care".into()],
        triple_refs: Vec::new(),
        graph_confidence: 0.6,
        support_refs: Vec::new(),
    }];
    topic_tree.page_nodes[1].keyword_cluster_key = "ci-topic-warranty-care".into();
    let topic_changes = ReconcileSite::evaluate(&SiteReconcileInputV1 {
        tree: topic_tree, links: LinkPlanOutputV1 { links: Vec::new() },
        current: SiteSnapshotV1 {
            scope: topic_scope.clone(), tree: IaBuildOutputV1 {
                keyword_clusters: Vec::new(),
                page_nodes: Vec::new(), page_blueprints: Vec::new(),
                cannibalization_conflicts: Vec::new(),
            },
            links: LinkPlanOutputV1 { links: Vec::new() }, published_page_keys: Vec::new(),
        },
    }).unwrap();
    assert_eq!(topic_changes.links.links.len(), 2);
    let topic_changes_bytes = serde_json::to_vec(&topic_changes).unwrap();
    let marker=Uuid::new_v4().simple().to_string();
    let writer_url=pg.database_url.replacen(
        "postgres://postgres:postgres_password@",
        &format!("postgres://{writer}:{password}@"),1,
    );
    let reader_url=pg.database_url.replacen(
        "postgres://postgres:postgres_password@",
        &format!("postgres://{reader}:{password}@"),1,
    );
    struct Files {catalog:PathBuf,dsn:PathBuf,reader_dsn:PathBuf,schema_writer_dsn:PathBuf,
        schema_reader_dsn:PathBuf,policy_dsn:PathBuf,native_key:PathBuf,source:PathBuf,history:PathBuf,
        publication_dsn:PathBuf,media_root:PathBuf}
    impl Drop for Files {
        fn drop(&mut self) {
            let _=Command::new("sudo").args(["rm","-f","--"]).arg(&self.catalog).status();
            for path in [&self.dsn,&self.reader_dsn,&self.schema_writer_dsn,&self.schema_reader_dsn,&self.policy_dsn,&self.native_key,&self.source,&self.history,&self.publication_dsn] { let _=fs::remove_file(path); }
            let _=fs::remove_dir_all(&self.media_root);
        }
    }
    let files=Files {
        catalog:PathBuf::from(format!("/etc/alegria/ci-site-plan-{marker}.json")),
        dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-site-plan-{marker}.dsn")),
        reader_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-observation-{marker}.dsn")),
        schema_writer_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-schema-write-{marker}.dsn")),
        schema_reader_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-schema-read-{marker}.dsn")),
        policy_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-native-policy-{marker}.dsn")),
        native_key:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-native-key-{marker}.hex")),
        source:env::temp_dir().join(format!("ci-site-plan-{marker}.json")),
        history:env::temp_dir().join(format!("ci-site-plan-{marker}.history")),
        publication_dsn:PathBuf::from(env::var_os("HOME").unwrap()).join(format!(".ci-publication-{marker}.dsn")),
        media_root:env::temp_dir().join(format!("ci-site-media-{marker}")),
    };
    fs::write(&files.source,serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(Command::new("sudo").args(["install","-o","root","-g","root","-m","0644"])
        .arg(&files.source).arg(&files.catalog).status().unwrap().success());
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&files.dsn).unwrap().write_all(writer_url.as_bytes()).unwrap();
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&files.reader_dsn).unwrap().write_all(reader_url.as_bytes()).unwrap();
    for (role,path) in [(schema_writer,&files.schema_writer_dsn),(schema_reader,&files.schema_reader_dsn),(policy_start,&files.policy_dsn),(publication_owner,&files.publication_dsn)] {
        let url=pg.database_url.replacen("postgres://postgres:postgres_password@",
            &format!("postgres://{role}:{password}@"),1);
        fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
            .open(path).unwrap().write_all(url.as_bytes()).unwrap();
    }
    fs::DirBuilder::new().mode(0o700).create(&files.media_root).unwrap();
    let (effect_pool,effect_url)=pg_v3_unprivileged_effect_identity_for_tenant(&pg,tenant).await;
    let effect_role:String=sqlx::query_scalar("SELECT session_user::text").fetch_one(&effect_pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "GRANT EXECUTE ON FUNCTION pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb) TO {effect_role};"
    ))).execute(&pg.pool).await.unwrap();
    for pool in [&schema_writer_pg,&schema_reader_pg,&schema_foreign_pg,&policy_start_pg] {
        assert!(!sqlx::query_scalar::<_,bool>("SELECT has_function_privilege(current_user,$1,'EXECUTE')")
            .bind("pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)")
            .fetch_one(pool).await.unwrap());
    }
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=temporal_start");
    let temporal=Box::pin(TemporalHarness::start()).await.unwrap();
    eprintln!("CI_SITE_PLAN_PHASE_END=temporal_start");
    let mut parent_process=ChildGuard {child:Command::new(&parent_bin)
        .env("ALLOW_OPERATION_DAG_V2_WITH_OWNER_VALIDATION","true")
        .env("TEMPORAL_ORCHESTRATOR_TASK_QUEUE",OPERATION_DAG_PARENT_QUEUE_V2)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let mut owner_process=ChildGuard {child:Command::new(&worker_bin)
        .env("ALEGRIA_ENABLE_PG_EFFECT_V3","true").env("ALEGRIA_ENABLE_PG_OWNER_V1","true")
        .env("PG_EFFECT_WORKER_DATABASE_URL",&effect_url)
        .env("PG_SITE_PLAN_WRITER_DATABASE_URL_FILE",&files.dsn)
        .env("PG_SCOPED_OBSERVATION_READER_DATABASE_URL_FILE",&files.reader_dsn)
        .env("PG_KNOWLEDGE_WRITER_DATABASE_URL_FILE",&files.schema_writer_dsn)
        .env("PG_KNOWLEDGE_READER_DATABASE_URL_FILE",&files.schema_reader_dsn)
        .env("SEO_STATIC_RELEASE_ROOT",&files.media_root)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let _author_process=ChildGuard {child:Command::new(&author_bin)
        .env("ALEGRIA_ENABLE_SEO_STEPS_PURE_OWNER_V1","true")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let client=connect_client(&temporal.temporal_url,format!("ci-site-plan-{marker}"),&temporal.namespace)
        .await.unwrap();
    if matches!(acceptance, SitePlanAcceptance::Mixed) {
        use operation_protocol::signed_native_mcp_v1::NativeMcpAction;
        use serde_json::{json, Value};
        use std::{io::BufRead, process::Stdio};
        use truth_domain::authored_source::{AuthoredSourceImportV1, AuthoredSourceReceiptV1};
        use truth_domain::source_catalog::{
            SourceCatalogReadV1, SourceCatalogSelectionV1, SourceCatalogReadResultV1,
        };
        let key = "ab".repeat(32);
        fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
            .open(&files.native_key).unwrap().write_all(key.as_bytes()).unwrap();
        let mut workspace_http = ChildGuard { child: Command::new(parent_bin.with_file_name("temporal_orchestrator_native_policy"))
            .arg("--serve-native-mcp")
            .env("ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE", "true")
            .env("SITE_ARCHITECT_DIRECT_PURE_TENANT_ID", tenant)
            .env("SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID", Uuid::new_v4().to_string())
            .env("SITE_ARCHITECT_NATIVE_MCP_SUBJECT", "ci-native-principal")
            .env("SITE_ARCHITECT_NATIVE_POLICY_CONTEXT", workspace)
            .env("SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE", &files.policy_dsn)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", &files.catalog)
            .env("TEMPORAL_URL", &temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE", &temporal.namespace)
            .env("ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP", "true")
            .env("SITE_ARCHITECT_NATIVE_MCP_ISSUER", "https://ci-native-issuer.example.test")
            .env("SITE_ARCHITECT_NATIVE_MCP_RESOURCE", "https://ci-native-mcp.example.test/mcp")
            .env("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE", &files.native_key)
            .env("SITE_ARCHITECT_NATIVE_MCP_BIND", "127.0.0.1:0")
            .env_remove("DATABASE_URL").stdout(Stdio::piped()).spawn().unwrap() };
        let stdout = workspace_http.child.stdout.take().unwrap();
        let line = timeout(Duration::from_secs(10), tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            std::io::BufReader::new(stdout).read_line(&mut line).unwrap();
            line
        })).await.unwrap().unwrap();
        let address: std::net::SocketAddr = line.trim_end()
            .strip_prefix("NATIVE_MCP_LISTENING=").unwrap().parse().unwrap();
        assert!(address.ip().is_loopback());
        let step = |id: &str, operation: operation_protocol::OperationRef, input: Value, after: Vec<&str>| {
            json!({"id":id,"operation":operation,"inputs":{"input":{"kind":"literal","value":input}},"after":after})
        };
        // Exercise the same signed workspace entry point without provisioning
        // any topic, schema or planning scope through test SQL.
        Box::pin(crate::mixed_site::verify(
            tenant,
            serde_json::from_str(include_str!("../../../../../../examples/green-card-ru/project.json")).unwrap(),
            serde_json::from_str(include_str!("../../../../../../examples/green-card-ru/topics.json")).unwrap(),
            [
                serde_json::from_str(include_str!("../../../../../../examples/green-card-ru/create.json")).unwrap(),
                serde_json::from_str(include_str!("../../../../../../examples/green-card-ru/housing.json")).unwrap(),
                serde_json::from_str(include_str!("../../../../../../examples/green-card-ru/revise.json")).unwrap(),
            ],
            async |edit: crate::mixed_site::Edit| {
                let mut steps = Vec::new();
                let mut after = Vec::new();
                if let Some(project) = edit.project {
                    steps.push(step("site", CommitSiteProject::contract().reference, json!(project), after));
                    after = vec!["site"];
                }
                if let Some(topic) = edit.topic {
                    steps.push(step("topic", CommitSiteTopic::contract().reference, json!(topic), after));
                    after = vec!["topic"];
                }
                steps.push(step("read", ReadSitePlan::contract().reference, json!(edit.read), after));
                steps.push(json!({"id":"author","operation":AuthorSitePlan::contract().reference,
                    "inputs":{"current":{"kind":"produced","step":"read","port":"output"},
                        "edits":{"kind":"literal","value":edit.edits}},"after":[]}));
                steps.push(json!({"id":"save","operation":CommitSitePlan::contract().reference,
                    "inputs":{"changes":{"kind":"produced","step":"author","port":"changes"}},"after":[]}));
                steps.push(step("persisted", ReadSitePlan::contract().reference,
                    json!(edit.read), vec!["save"]));
                steps.push(step("inventory", ReadSiteInventory::contract().reference,
                    json!(edit.inventory), vec!["save"]));
                let id = Uuid::new_v4().to_string();
                let accepted = signed_call(&pg.pool,address,&key,NativeMcpAction::ExecuteDag,
                    &id,json!({"steps":steps})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle = client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&id));
                let completed = timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                let observed = signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&id,json!({})).await;
                let receipt: OperationDagReceiptV1 = completed
                    .unwrap_or_else(|e| panic!("mixed site: {e:?} {:?}", observed["result"]["failures"]))
                    .to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                assert_eq!(receipt.order.len(),steps.len());
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"], true);
                assert_eq!(observed["result"]["receipt"], json!(receipt));
                (
                    serde_json::from_slice(&receipt.artifacts[&"produced:read:output".into()].payload).unwrap(),
                    serde_json::from_slice(&receipt.artifacts[&"produced:save:receipt".into()].payload).unwrap(),
                    serde_json::from_slice(&receipt.artifacts[&"produced:persisted:output".into()].payload).unwrap(),
                    serde_json::from_slice(&receipt.artifacts[&"produced:inventory:output".into()].payload).unwrap(),
                )
            },
        )).await;
        eprintln!("CI_NATIVE_MIXED_SITE=PASS topics=2 locales=1 pages=8 stable_move independent_inventory persisted_topic_readback");
        Box::pin(async {
            let materials: [AuthoredSourceImportV1; 2] = serde_json::from_str(include_str!(
                "../../../../../../examples/green-card-ru/sources.json"
            )).unwrap();
            assert_ne!(materials[0].scope.topic_key, materials[1].scope.topic_key);
            for material in &materials {
                assert_eq!(material.scope.tenant_id, tenant);
                assert_eq!(material.scope.site_key, "moving-to-us");
                let catalog = SourceCatalogReadV1 {
                    scope: material.scope.clone(),
                    selection: SourceCatalogSelectionV1::ListSnapshots {
                        source_key: None, filter: None, after: None, limit: 10,
                    },
                };
                let fragment = material.section(0).unwrap();
                let exact = SourceCatalogReadV1 {
                    scope: material.scope.clone(),
                    selection: SourceCatalogSelectionV1::ExactSection {
                        reference: fragment.source.clone(),
                    },
                };
                let id = Uuid::new_v4().to_string();
                let accepted = signed_call(&pg.pool, address, &key, NativeMcpAction::ExecuteDag,
                    &id, json!({"steps":[
                        step("source", ImportAuthoredSource::contract().reference, json!(material), vec![]),
                        step("catalog", ReadSourceCatalog::contract().reference, json!(catalog), vec!["source"]),
                        step("section", ReadSourceCatalog::contract().reference, json!(exact), vec!["source"])
                    ]})).await;
                assert_eq!(accepted["status"], "accepted", "{accepted}");
                let handle = client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&id));
                let completed = timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt: OperationDagReceiptV1 = completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client, &receipt)).await;
                let saved: AuthoredSourceReceiptV1 = serde_json::from_slice(
                    &receipt.artifacts[&"produced:source:output".into()].payload).unwrap();
                assert_eq!(saved.source, material.summary());
                let listing: SourceCatalogReadResultV1 = serde_json::from_slice(
                    &receipt.artifacts[&"produced:catalog:output".into()].payload).unwrap();
                let SourceCatalogReadResultV1::Listed { sources, next_after: None } = listing else {
                    panic!("expected one topic-local snapshot");
                };
                assert_eq!(sources.len(), 1);
                let result: SourceCatalogReadResultV1 = serde_json::from_slice(
                    &receipt.artifacts[&"produced:section:output".into()].payload).unwrap();
                let SourceCatalogReadResultV1::Found {
                    source, section, section_content_hash, next_section: None,
                } = result else { panic!("expected the imported excerpt") };
                // Freshness is assessed at each independent read, not stored in the snapshot.
                let mut listed = sources.into_iter().next().unwrap();
                assert!(source.assessment.assessed_at_utc_seconds >= source.recorded_at_utc_seconds);
                assert!(listed.assessment.assessed_at_utc_seconds >= listed.recorded_at_utc_seconds);
                listed.assessment.assessed_at_utc_seconds = source.assessment.assessed_at_utc_seconds;
                assert_eq!(source, listed);
                assert_eq!(section, fragment);
                assert_eq!(section_content_hash, blake3::hash(section.text.as_bytes()).to_hex().to_string());
                let observed = signed_call(&pg.pool, address, &key, NativeMcpAction::GetRun, &id, json!({})).await;
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"], true);
            }
        }).await;
        eprintln!("CI_NATIVE_MIXED_SOURCES=PASS topics=2 excerpts=2 exact_readback independent_catalogs");
        // No Astro or browser process was required for this signed DAG.
        eprintln!("CI_NATIVE_MIXED_SITE_INDEPENDENT=PASS no_browser_or_astro");
        return;
    }
    let mut catalog=ContractCatalog::default();
    catalog.register_contract(contract.clone()).unwrap();
    let mut routes=TrustedRouteCatalog::default();
    routes.register(contract.clone(),route).unwrap();
    for (contract,route) in observation_routes {
        catalog.register_contract(contract.clone()).unwrap();
        routes.register(contract,route).unwrap();
    }
    let schema_scope=KnowledgeScopeV1 {tenant_id:tenant.into(),site_key:"furniture-shop".into(),topic_key:"warranty".into()};
    // The workspace zero-budget assertions also require the real tariff rows.
    // Seed these shared prerequisites without running vector acceptance twice.
    sqlx::query("INSERT INTO pipeline.site_architect_voyage_tariffs_v1
        (model,token_limit,rate_micros_per_million) VALUES('voyage-4',100,1000000)")
        .execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.site_architect_voyage_tariffs_v1
        (model,token_limit,rate_micros_per_million) VALUES('rerank-3',100,1000000)")
        .execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO pipeline.site_architect_voyage_tariffs_v1
        (model,token_limit,rate_micros_per_million,max_text_tokens,max_image_pixels,
         max_video_pixels,pixel_rate)
        VALUES('voyage-multimodal-3.5',100,1000000,40,20000,30000,1000000)")
        .execute(&pg.pool).await.unwrap();
    if matches!(acceptance, SitePlanAcceptance::VectorReceipts) {
    // Real SQL ledger fixture. Only a synthetic result digest and usage are supplied;
    // no Voyage key, provider HTTP call or live acceptance is involved.
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=vector_receipts");
    Box::pin(async {
        use truth_domain::vector_embedding_contract::{
            ComputeEmbeddings,EmbeddingRequestV1,EmbeddingCorpusV1,EmbeddingTextV1,
            EmbeddingProfileV1,EmbeddingModelV1,EmbeddingDimensionV1,EmbeddingModeV1,
            EmbeddedItemV1,EmbeddingSetV1,EmbeddingReferenceV1,ReadEmbeddingResult,
        };
        use operation_protocol::compile_unadmitted_inline_step_v1;
        let exported=&vector_document;
        let contract=ComputeEmbeddings::contract();
        let entry=exported["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&contract).unwrap()).unwrap();
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        let mut vector_routes=TrustedRouteCatalog::default();
        vector_routes.register(contract.clone(),route).unwrap();
        for signature in [
            "pipeline.begin_knowledge_embedding_v2(uuid,text,text,text,text,bytea,bytea,text,boolean,jsonb)",
            "pipeline.confirm_knowledge_embedding_v2(uuid,text,uuid,text,text,bigint,bigint,bytea)",
            "pipeline.find_knowledge_embedding_reuse_v1(uuid,text,bytea,text,bytea,jsonb)",
            "pipeline.begin_knowledge_rerank_v1(uuid,text,text,text,text,bytea,bytea,boolean)",
            "pipeline.confirm_knowledge_rerank_v1(uuid,text,uuid,text,bytea,bigint,bigint)",
            "pipeline.authorize_source_text_search_v1(uuid,text,bytea,bytea,text)",
            "pipeline.source_vector_scope_v1(uuid,text,bytea,text,text,bytea,boolean)",
            "pipeline.source_text_scope_v1(uuid,text,bytea,bytea,text)",
            "pipeline.authorize_multimodal_read_v1(uuid,text,bytea,text,bytea)",
            "pipeline.authorize_multimodal_search_v1(uuid,text,bytea,text,bytea,bytea)",
            "pipeline.authorize_source_discovery_v1(uuid,text,bytea,bytea,text)",
            "pipeline.authorize_source_matrix_v1(uuid,text,bytea,bytea,text)",
            "pipeline.load_source_matrix_receipt_v1(uuid,text,bytea,bytea,text,text)",
            "pipeline.record_source_matrix_receipt_v1(uuid,text,bytea,bytea,text,text,bytea)",
        ] {
            for (pool,expected) in [(&vector_owner_pg,true),(&schema_reader_pg,false),
                (&policy_start_pg,false)] {
                let allowed:bool=sqlx::query_scalar("SELECT has_function_privilege(current_user,$1,'EXECUTE')")
                    .bind(signature).fetch_one(pool).await.unwrap();
                assert_eq!(allowed,expected);
            }
        }
        assert!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pipeline.knowledge_vector_paid_dispatches_v2")
            .fetch_one(&vector_owner_pg).await.is_err());
        let request=|text:&str| EmbeddingRequestV1 {
            scope:schema_scope.clone(),
            profile:EmbeddingProfileV1 {model:EmbeddingModelV1::Voyage4,
                dimension:EmbeddingDimensionV1::D256,mode:EmbeddingModeV1::Query},
            corpus:EmbeddingCorpusV1::Text {items:vec![EmbeddingTextV1 {
                key:"query".into(),text:text.into(),source:None,
            }]},
        };
        let request_a=request("table warranty");
        let request_b=request("different warranty");
        let request_c=request("third warranty");
        let input_a=serde_json::to_vec(&request_a).unwrap();
        let input_b=serde_json::to_vec(&request_b).unwrap();
        let input_c=serde_json::to_vec(&request_c).unwrap();
        let mut partial=request_a.clone();
        let EmbeddingCorpusV1::Text {items}=&mut partial.corpus else {unreachable!()};
        items[0].key="renamed".into();
        items.push(EmbeddingTextV1 {key:"new".into(),text:"new material".into(),source:None});
        let input_partial=serde_json::to_vec(&partial).unwrap();
        let mut renamed=request_a.clone();
        let EmbeddingCorpusV1::Text {items}=&mut renamed.corpus else {unreachable!()};
        items[0].key="free-rename".into();
        let input_renamed=serde_json::to_vec(&renamed).unwrap();
        let mut missing=partial.clone();
        let EmbeddingCorpusV1::Text {items}=&mut missing.corpus else {unreachable!()};
        items.remove(0);
        let mut incompatible=request_a.clone();
        incompatible.profile.dimension=EmbeddingDimensionV1::D512;
        let input_incompatible=serde_json::to_vec(&incompatible).unwrap();
        let mut overlap=request_b.clone();
        let EmbeddingCorpusV1::Text {items}=&mut overlap.corpus else {unreachable!()};
        items[0].key="different-key".into();
        items.push(EmbeddingTextV1 {key:"other".into(),text:"other material".into(),source:None});
        items.reverse();
        let input_overlap=serde_json::to_vec(&overlap).unwrap();
        let mut overlap_other_profile=overlap.clone();
        overlap_other_profile.profile.dimension=EmbeddingDimensionV1::D512;
        let input_overlap_other_profile=serde_json::to_vec(&overlap_other_profile).unwrap();
        let mut vector=vec![0.0;256];vector[0]=1.0;
        let result=EmbeddingSetV1 {
            scope:request_a.scope.clone(),profile:request_a.profile,
            items:vec![EmbeddedItemV1 {identity:request_a.identities(tenant).unwrap().remove(0),vector}],
        };
        let result_hash=truth_domain::vector_embedding_contract::embedding_result_sha256(
            &result.canonical_bytes(tenant).unwrap());
        let mut origin=None;
        let mut send_count=0;
        for (case,input,can_send,expected) in [
            ("unavailable",&input_a,false,"transport_unavailable"),
            ("first",&input_a,true,"started"),
            ("reuse",&input_a,false,"reused"),
            ("partial_lookup",&input_partial,false,"transport_unavailable"),
            ("free_rename",&input_renamed,false,"started"),
            ("mixed_paid",&input_partial,true,"started"),
            ("incompatible_profile",&input_incompatible,false,"transport_unavailable"),
            ("uncertain",&input_b,true,"started"),
            ("uncertain_again",&input_b,true,"prior_unconfirmed"),
            ("uncertain_overlap",&input_overlap,true,"prior_unconfirmed"),
            ("overlap_other_profile",&input_overlap_other_profile,false,"transport_unavailable"),
            ("other",&input_c,false,"transport_unavailable"),
        ] {
            let run=Uuid::new_v4();
            let parent_run=Uuid::new_v4().to_string();
            let child_run=Uuid::new_v4().to_string();
            let dispatch=blake3::hash(run.as_bytes()).to_hex().to_string();
            let (plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
                &run.to_string(),&contract.reference,input).unwrap();
            let instance=plan.plan.nodes[0].instance.as_str();
            let parent=serde_json::to_vec(&plan).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run).bind(topic.context_key()).bind("ci-native-principal")
                .bind(&parent).fetch_one(&policy_start_pg).await.unwrap());
            // Only the admitted bytes may open a reservation.
            let bad=if input==&input_a {&input_b} else {&input_a};
            assert!(sqlx::query("SELECT * FROM pipeline.begin_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                .bind(run).bind(instance).bind(&parent_run).bind(&child_run).bind(&dispatch)
                .bind(&parent).bind(bad).bind("voyage-4").bind(true)
                .bind(sqlx::types::Json(serde_json::from_slice::<serde_json::Value>(bad).unwrap()))
                .execute(&vector_owner_pg).await.is_err());
            let request:EmbeddingRequestV1=serde_json::from_slice(input).unwrap();
            let identities=serde_json::to_value(request.identities(tenant).unwrap()).unwrap();
            let lookup=|bytes:&Vec<u8>| sqlx::query_scalar::<_,serde_json::Value>(
                "SELECT pipeline.find_knowledge_embedding_reuse_v1($1,$2,$3,$4,$5,$6)")
                .bind(run).bind(&parent_run).bind(&parent).bind(instance)
                .bind(bytes.clone()).bind(sqlx::types::Json(identities.clone()));
            assert!(lookup(bad).fetch_all(&vector_owner_pg).await.is_err());
            let mut reuse_tx=vector_owner_pg.begin().await.unwrap();
            let found=lookup(input).fetch_all(&mut *reuse_tx).await.unwrap();
            let expects_match=matches!(case,"reuse"|"partial_lookup"|"free_rename"|"mixed_paid");
            assert_eq!(found.len(),if expects_match {1} else {0},"{case}");
            if expects_match {
                assert_eq!(found[0]["origin"].as_str(),origin.as_deref());
                assert_eq!(found[0]["result_sha256"].as_str(),Some(result_hash.as_str()));
            }
            let paid=match case {
                "free_rename"=>None,
                "mixed_paid"=>Some(&missing),
                _=>Some(&request),
            };
            let begin=|| sqlx::query_as::<_,(String,Option<Uuid>,Option<String>,Option<String>,
                Option<i64>,Option<i64>,i64,i64,i64,Option<String>,Option<serde_json::Value>)>(
                "SELECT * FROM pipeline.begin_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                .bind(run).bind(instance).bind(&parent_run).bind(&child_run).bind(&dispatch)
                .bind(&parent).bind(input).bind("voyage-4").bind(can_send)
                .bind(paid.map(sqlx::types::Json));
            let row=begin().fetch_one(&mut *reuse_tx).await.unwrap();
            reuse_tx.commit().await.unwrap();
            assert_eq!(row.0,expected,"{case}");
            match case {
                "first"=>{
                    send_count+=1;
                    assert_eq!(row.6,100);
                    let nonce=row.1.unwrap();
                    assert_eq!(begin().fetch_one(&vector_owner_pg).await.unwrap().0,"uncertain");
                    let manifest=EmbeddingReferenceV1::from_result(
                        input,&result,&dispatch,tenant).unwrap();
                    let manifest_bytes=serde_json::to_vec(&manifest).unwrap();
                    let confirm=|cost:i64,bytes:Vec<u8>| sqlx::query_scalar::<_,String>(
                        "SELECT pipeline.confirm_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8)")
                        .bind(run).bind(instance).bind(nonce).bind(&dispatch)
                        .bind(&result_hash).bind(10_i64).bind(cost).bind(bytes);
                    assert!(confirm(11,manifest_bytes.clone()).fetch_one(&vector_owner_pg).await.is_err());
                    let mut with_vector=serde_json::to_value(&manifest).unwrap();
                    with_vector["items"][0]["vector"]=serde_json::json!([1.0,0.0]);
                    assert!(confirm(10,serde_json::to_vec(&with_vector).unwrap())
                        .fetch_one(&vector_owner_pg).await.is_err());
                    let hash=confirm(10,manifest_bytes.clone()).fetch_one(&vector_owner_pg).await.unwrap();
                    assert_eq!(confirm(10,manifest_bytes).fetch_one(&vector_owner_pg).await.unwrap(),hash);
                    let confirmed=begin().fetch_one(&vector_owner_pg).await.unwrap();
                    assert_eq!(confirmed.0,"confirmed");
                    assert_eq!(confirmed.2.as_ref(),Some(&dispatch));
                    assert_eq!(confirmed.3.as_ref(),Some(&hash));
                    assert_eq!(confirmed.5,Some(10));
                    origin=Some(dispatch.clone());
                }
                "reuse"=>{
                    assert!(row.1.is_none());
                    assert_eq!(row.2,origin);
                    assert_eq!(row.3.as_ref(),Some(&result_hash));
                    assert_eq!(row.4,Some(0));
                    assert_eq!(row.5,Some(0));
                    assert_eq!(row.6,0);
                    assert_eq!(row.9,origin);
                    assert_eq!(begin().fetch_one(&vector_owner_pg).await.unwrap().0,"reused");
                }
                "free_rename"|"mixed_paid"=>{
                    let is_paid=case=="mixed_paid";
                    if is_paid {send_count+=1;}
                    assert_eq!(row.6,if is_paid {100} else {0});
                    let nonce=row.1.unwrap();
                    assert!(row.10.is_none());
                    let mut logical=EmbeddingSetV1 {
                        scope:request.scope.clone(),profile:request.profile,
                        items:request.identities(tenant).unwrap().into_iter()
                            .map(|identity|EmbeddedItemV1 {identity,vector:result.items[0].vector.clone()})
                            .collect(),
                    };
                    let prior:EmbeddingReferenceV1=serde_json::from_value(found[0].clone()).unwrap();
                    let mut points=prior.points.clone();
                    if is_paid {
                        logical.items[1].vector=vec![0.0;256];
                        logical.items[1].vector[1]=1.0;
                        points.push(truth_domain::vector_embedding_contract::EmbeddingPointAddressV1 {
                            origin:dispatch.clone(),ordinal:1,
                        });
                    }
                    let manifest=EmbeddingReferenceV1::from_addressed_result(
                        input,&logical,&dispatch,points,tenant).unwrap();
                    let bytes=serde_json::to_vec(&manifest).unwrap();
                    let tokens=if is_paid {5_i64} else {0_i64};
                    let confirm=|used:i64,cost:i64| sqlx::query_scalar::<_,String>(
                        "SELECT pipeline.confirm_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8)")
                        .bind(run).bind(instance).bind(nonce).bind(&dispatch)
                        .bind(&manifest.result_sha256).bind(used).bind(cost).bind(&bytes);
                    assert!(confirm(if is_paid {0} else {1},if is_paid {0} else {1})
                        .fetch_one(&vector_owner_pg).await.is_err());
                    assert_eq!(confirm(tokens,tokens).fetch_one(&vector_owner_pg).await.unwrap(),
                        manifest.result_sha256);
                    let replay=begin().fetch_one(&vector_owner_pg).await.unwrap();
                    assert_eq!(replay.0,"confirmed");
                    assert_eq!(replay.4,Some(tokens));
                    assert_eq!(replay.5,Some(tokens));
                    assert_eq!(replay.10,Some(serde_json::to_value(&manifest).unwrap()));
                }
                "uncertain"=>{
                    send_count+=1;
                    assert!(row.1.is_some());
                    assert_eq!(begin().fetch_one(&vector_owner_pg).await.unwrap().0,"uncertain");
                }
                _=>{
                    assert!(row.1.is_none() && row.2.is_none());
                    assert_eq!(row.6,0);
                }
            }
        }
        // A later independent run admits only an exact reference backed by
        // the confirmed receipt. No coordinates or source text enter this SQL path.
        let reference=EmbeddingReferenceV1::from_result(
            &input_a,&result,origin.as_ref().unwrap(),tenant).unwrap();
        let discovery_target=reference.clone();
        let embedding_fixture_reference=reference.clone();
        let embedding_fixture_result=result.clone();
        let embedding_compute_contract=contract.clone();
        let read=ReadEmbeddingResult::contract();
        let embedding_read_contract=read.clone();
        let index=truth_domain::vector_sources::IndexSourceVectors::contract();
        for contract in [&read,&index] {
            let entry=exported["entries"].as_array().unwrap().iter().find(|e|
                e["contract"]==serde_json::to_value(contract).unwrap()).unwrap();
            let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
            vector_routes.register(contract.clone(),route).unwrap();
        }
        let mut wrong_hash=reference.clone();wrong_hash.result_sha256="b".repeat(64);
        let mut wrong_origin=reference.clone();wrong_origin.origin="c".repeat(64);
        let mut wrong_input=reference.clone();wrong_input.request_sha256="d".repeat(64);
        let mut wrong_scope=reference.clone();wrong_scope.scope.topic_key="other".into();
        let mut wrong_items=reference.clone();wrong_items.items[0].text_hash="e".repeat(64);
        for (case,reference,contract,allowed) in [
            ("read",reference.clone(),&read,true),
            ("wrong_hash",wrong_hash,&read,false),
            ("wrong_origin",wrong_origin,&read,false),
            ("wrong_input",wrong_input,&read,false),
            ("wrong_scope",wrong_scope,&read,false),
            ("wrong_items",wrong_items,&read,false),
            ("unprepared_source",reference.clone(),&index,false),
        ] {
            let payload=serde_json::to_vec(&reference).unwrap();
            let run=Uuid::new_v4();
            let parent_run=Uuid::new_v4().to_string();
            let (plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
                &run.to_string(),&contract.reference,&payload).unwrap();
            let instance=plan.plan.nodes[0].instance.as_str();
            let parent=serde_json::to_vec(&plan).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run).bind(topic.context_key()).bind("ci-native-principal")
                .bind(&parent).fetch_one(&policy_start_pg).await.unwrap());
            let sql=if contract.reference==read.reference {
                "SELECT pipeline.authorize_embedding_read_v1($1,$2,$3,$4,$5,$6)"
            } else {
                "SELECT pipeline.authorize_source_vector_index_v1($1,$2,$3,$4,$5,$6)"
            };
            let admitted=sqlx::query(sql).bind(run).bind(&parent_run)
                .bind(&parent).bind(instance).bind(topic.context_key()).bind(&payload)
                .execute(&vector_owner_pg).await;
            assert_eq!(admitted.is_ok(),allowed,"reference admission {case}: {admitted:?}");
        }
        assert_eq!(send_count,3);
        let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT count(*),
            count(*) FILTER(WHERE reused_from_dispatch_key IS NOT NULL),
            count(*) FILTER(WHERE confirmed_at IS NULL),
            coalesce(sum(coalesce(actual_cost,reserved_cost)),0)::bigint
            FROM pipeline.knowledge_vector_paid_dispatches_v2")
            .fetch_one(&pg.pool).await.unwrap();
        assert_eq!(counts,(5,1,1,115));
        let payload_columns:i64=sqlx::query_scalar("SELECT count(*) FROM information_schema.columns
            WHERE table_schema='pipeline' AND table_name='knowledge_vector_paid_dispatches_v2'
              AND column_name NOT IN ('reference_manifest','input_units','paid_units','ranking_bytes')
              AND (data_type IN ('bytea','json','jsonb','ARRAY') OR column_name IN ('input_bytes','result_bytes'))")
            .fetch_one(&pg.pool).await.unwrap();
        assert_eq!(payload_columns,0);
        let invalid_units:i64=sqlx::query_scalar("SELECT count(*)
            FROM pipeline.knowledge_vector_paid_dispatches_v2 a,
                 unnest(a.input_units) unit_hash
            WHERE unit_hash IS NULL OR unit_hash !~ '^[0-9a-f]{64}$'")
            .fetch_one(&pg.pool).await.unwrap();
        assert_eq!(invalid_units,0);
        let manifests:Vec<serde_json::Value>=sqlx::query_scalar("SELECT reference_manifest
            FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE reference_manifest IS NOT NULL")
            .fetch_all(&pg.pool).await.unwrap();
        assert_eq!(manifests.len(),3);
        assert!(manifests.contains(&serde_json::to_value(&reference).unwrap()));
        gate_a_pg_evidence(&contract.reference,"sql_policy_fixture_no_temporal");
        gate_a_pg_evidence(&read.reference,"sql_policy_fixture_no_temporal");
        gate_a_pg_evidence(&index.reference,"sql_policy_fixture_no_temporal");
        eprintln!("CI_VOYAGE_LEDGER_SQL=PASS exact_input one_send immutable_receipt zero_cost_reuse zero_call_rename mixed_paid_subset uncertain_blocks_resend overlapping_units_denied no_provider");

        use truth_domain::vector_rerank::{RerankDocuments,RerankRequestV1,RerankDocumentV1,RerankModelV1};
        let rerank_contract=RerankDocuments::contract();
        let entry=exported["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&rerank_contract).unwrap()).unwrap();
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        vector_routes.register(rerank_contract.clone(),route).unwrap();
        let rank_request=RerankRequestV1 {
            scope:schema_scope.clone(),model:RerankModelV1::Rerank3,query:"warranty".into(),
            documents:vec![
                RerankDocumentV1 {key:"manual".into(),text:"Two years warranty".into(),source:None},
                RerankDocumentV1 {key:"other".into(),text:"Color oak".into(),source:None},
            ],
        };
        let mut rank_unknown=rank_request.clone();rank_unknown.query="material".into();
        let input_rank=serde_json::to_vec(&rank_request).unwrap();
        let input_unknown=serde_json::to_vec(&rank_unknown).unwrap();
        let ranking=rank_request.rank(&[(0,0.9),(1,0.1)],tenant).unwrap();
        let result=serde_json::to_vec(&ranking).unwrap();
        let hash=truth_domain::vector_embedding_contract::embedding_result_sha256(&result);
        let mut origin=None;
        for (case,input,can_send,expected) in [
            ("no_transport",&input_rank,false,"transport_unavailable"),
            ("first",&input_rank,true,"started"),
            ("reuse",&input_rank,false,"reused"),
            ("unknown",&input_unknown,true,"started"),
            ("unknown_again",&input_unknown,true,"prior_unconfirmed"),
        ] {
            let run=Uuid::new_v4();
            let parent_run=Uuid::new_v4().to_string();
            let child_run=Uuid::new_v4().to_string();
            let dispatch=blake3::hash(run.as_bytes()).to_hex().to_string();
            let (plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
                &run.to_string(),&rerank_contract.reference,input).unwrap();
            let instance=plan.plan.nodes[0].instance.as_str();
            let parent=serde_json::to_vec(&plan).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run).bind(topic.context_key()).bind("ci-native-principal")
                .bind(&parent).fetch_one(&policy_start_pg).await.unwrap());
            let bad=if input==&input_rank {&input_unknown} else {&input_rank};
            let begin=|bytes:&Vec<u8>| sqlx::query_as::<_,(String,Option<Uuid>,Option<Vec<u8>>,
                Option<String>,Option<i64>,Option<i64>,i64,i64,i64,Option<String>)>(
                "SELECT * FROM pipeline.begin_knowledge_rerank_v1($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(run).bind(instance).bind(&parent_run).bind(&child_run).bind(&dispatch)
                .bind(&parent).bind(bytes.clone()).bind(can_send);
            assert!(begin(bad).fetch_one(&vector_owner_pg).await.is_err());
            let row=begin(input).fetch_one(&vector_owner_pg).await.unwrap();
            assert_eq!(row.0,expected,"rerank {case}");
            match case {
                "first"=>{
                    let nonce=row.1.unwrap();
                    assert_eq!(row.6,100);
                    assert_eq!(begin(input).fetch_one(&vector_owner_pg).await.unwrap().0,"uncertain");
                    let confirm=|bytes:Vec<u8>,cost:i64| sqlx::query_scalar::<_,String>(
                        "SELECT pipeline.confirm_knowledge_rerank_v1($1,$2,$3,$4,$5,$6,$7)")
                        .bind(run).bind(instance).bind(nonce).bind(&dispatch).bind(bytes)
                        .bind(7_i64).bind(cost);
                    assert!(confirm(result.clone(),8).fetch_one(&vector_owner_pg).await.is_err());
                    let mut with_text=serde_json::to_value(&ranking).unwrap();
                    with_text["ranked"][0]["text"]=serde_json::json!("must not persist input text");
                    assert!(confirm(serde_json::to_vec(&with_text).unwrap(),7)
                        .fetch_one(&vector_owner_pg).await.is_err());
                    assert_eq!(confirm(result.clone(),7).fetch_one(&vector_owner_pg).await.unwrap(),hash);
                    assert_eq!(confirm(result.clone(),7).fetch_one(&vector_owner_pg).await.unwrap(),hash);
                    let replay=begin(input).fetch_one(&vector_owner_pg).await.unwrap();
                    assert_eq!(replay.0,"confirmed");
                    assert_eq!(replay.2.as_ref(),Some(&result));
                    assert_eq!(replay.3.as_ref(),Some(&hash));
                    assert_eq!(replay.4,Some(7));
                    origin=Some(dispatch.clone());
                }
                "reuse"=>{
                    assert!(row.1.is_none());
                    assert_eq!(row.2.as_ref(),Some(&result));
                    assert_eq!(row.3.as_ref(),Some(&hash));
                    assert_eq!(row.4,Some(0));
                    assert_eq!(row.5,Some(0));
                    assert_eq!(row.6,0);
                    assert_eq!(row.9,origin);
                }
                "unknown"=>{
                    assert!(row.1.is_some());
                    assert_eq!(begin(input).fetch_one(&vector_owner_pg).await.unwrap().0,"uncertain");
                }
                _=>assert!(row.1.is_none() && row.2.is_none()),
            }
        }
        let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT count(*),
            count(*) FILTER(WHERE reused_from_dispatch_key IS NOT NULL),
            count(*) FILTER(WHERE confirmed_at IS NULL),
            coalesce(sum(coalesce(actual_cost,reserved_cost)),0)::bigint
            FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE operation_id='knowledge.rerank'")
            .fetch_one(&pg.pool).await.unwrap();
        assert_eq!(counts,(3,1,1,107));
        gate_a_pg_evidence(&rerank_contract.reference,"sql_policy_fixture_no_temporal");
        let rerank_fixture_origin=origin.unwrap();
        eprintln!("CI_VOYAGE_RERANK_SQL=PASS exact_input one_send immutable_receipt zero_cost_reuse unknown_blocks_resend no_provider");

        // Real SQL policy/ledger fixture using exported worker contracts.
        // Provider vectors and counters remain synthetic here.
        use truth_domain::vector_multimodal::{
            ComputeMultimodal,MultimodalContentV1,MultimodalItemV1,MultimodalMediaFormatV1,
            MultimodalMediaRefV1,MultimodalModelV1,MultimodalProfileV1,MultimodalRequestV1,
            MultimodalReferenceV1,MultimodalUsageV1,ReadMultimodal,SearchMultimodal,
            MultimodalSearchPolicyV1,MultimodalSelectionV1,
        };
        let mm_contract=ComputeMultimodal::contract();
        let mm_entry=exported["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&mm_contract).unwrap()).unwrap();
        let mm_route:PinnedOwnerRouteV1=serde_json::from_value(mm_entry["route"].clone()).unwrap();
        vector_routes.register(mm_contract.clone(),mm_route).unwrap();
        let mm_request=MultimodalRequestV1 {
            scope:schema_scope.clone(),
            profile:MultimodalProfileV1 {
                model:MultimodalModelV1::VoyageMultimodal35,
                dimension:EmbeddingDimensionV1::D1024,mode:EmbeddingModeV1::Document,
            },
            items:vec![MultimodalItemV1 {key:"oak-photo".into(),content:vec![
                MultimodalContentV1::Text {text:"Oak".into()},
                MultimodalContentV1::Media {asset:MultimodalMediaRefV1 {
                    content_hash:"a".repeat(64),byte_length:128,format:MultimodalMediaFormatV1::Png,
                }},
            ]}],
        };
        let mut mm_unknown=mm_request.clone();
        mm_unknown.items[0].content[0]=MultimodalContentV1::Text {text:"Walnut".into()};
        let mut mm_renamed=mm_unknown.clone();
        mm_renamed.items[0].key="renamed-photo".into();
        let mut first_manifest=None;
        let mut query_manifest=None;
        let mut mm_query=mm_request.clone();
        mm_query.profile.mode=EmbeddingModeV1::Query;
        mm_query.items[0].content.truncate(1);
        for (case,request,can_send,expected) in [
            ("no_transport",&mm_request,false,"transport_unavailable"),
            ("first",&mm_request,true,"started"),
            ("reuse",&mm_request,false,"reused"),
            ("unknown",&mm_unknown,true,"started"),
            ("unknown_renamed",&mm_renamed,true,"prior_unconfirmed"),
            ("query",&mm_query,true,"started"),
        ] {
            let input=serde_json::to_vec(request).unwrap();
            let identities=serde_json::to_value(request.identities(tenant).unwrap()).unwrap();
            let run=Uuid::new_v4();
            let parent_run=Uuid::new_v4().to_string();
            let child_run=Uuid::new_v4().to_string();
            let dispatch=blake3::hash(run.as_bytes()).to_hex().to_string();
            let (plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
                &run.to_string(),&mm_contract.reference,&input).unwrap();
            let instance=plan.plan.nodes[0].instance.as_str();
            let parent=serde_json::to_vec(&plan).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run).bind(topic.context_key()).bind("ci-native-principal")
                .bind(&parent).fetch_one(&policy_start_pg).await.unwrap());
            let begin=|ids:serde_json::Value| sqlx::query_as::<_,(String,Option<Uuid>,Option<serde_json::Value>,
                Option<String>,Option<i64>,Option<i64>,i64,i64,i64,i64,i64,i64,i64,Option<String>)>(
                "SELECT * FROM pipeline.begin_knowledge_multimodal_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                .bind(run).bind(instance).bind(&parent_run).bind(&child_run).bind(&dispatch)
                .bind(&parent).bind(&input).bind(&input).bind(ids).bind(can_send);
            assert!(begin(serde_json::json!([])).fetch_one(&vector_owner_pg).await.is_err());
            let row=begin(identities.clone()).fetch_one(&vector_owner_pg).await.unwrap();
            assert_eq!(row.0,expected,"multimodal {case}");
            match case {
                "first"=>{
                    assert_eq!(row.6,90);
                    let nonce=row.1.unwrap();
                    assert_eq!(begin(identities.clone()).fetch_one(&vector_owner_pg).await.unwrap().0,"uncertain");
                    let mut vector=vec![0.0;1024];vector[0]=1.0;
                    let manifest=MultimodalReferenceV1::from_result(request,&dispatch,&[vector],
                        MultimodalUsageV1 {text_tokens:4,image_pixels:560,video_pixels:0,total_tokens:5},tenant).unwrap();
                    let value=serde_json::to_value(&manifest).unwrap();
                    let confirm=|value:serde_json::Value,cost:i64| sqlx::query_scalar::<_,String>(
                        "SELECT pipeline.confirm_knowledge_multimodal_v1($1,$2,$3,$4,$5,$6)")
                        .bind(run).bind(instance).bind(nonce).bind(&dispatch).bind(value).bind(cost);
                    assert!(confirm(value.clone(),6).fetch_one(&vector_owner_pg).await.is_err());
                    let mut forged=value.clone();
                    forged["items"][0]["parts"][1]["asset"]["content_hash"]=serde_json::json!("b".repeat(64));
                    assert!(confirm(forged,5).fetch_one(&vector_owner_pg).await.is_err());
                    let mut over=value.clone();
                    over["usage"]["image_pixels"]=serde_json::json!(20001);
                    assert!(confirm(over,25).fetch_one(&vector_owner_pg).await.is_err());
                    assert_eq!(confirm(value.clone(),5).fetch_one(&vector_owner_pg).await.unwrap(),manifest.result_sha256);
                    assert_eq!(confirm(value.clone(),5).fetch_one(&vector_owner_pg).await.unwrap(),manifest.result_sha256);
                    let replay=begin(identities).fetch_one(&vector_owner_pg).await.unwrap();
                    assert_eq!(replay.0,"confirmed");
                    assert_eq!(replay.2.as_ref(),Some(&value));
                    assert_eq!(replay.4,Some(5));
                    first_manifest=Some(value);
                }
                "query"=>{
                    let nonce=row.1.unwrap();
                    assert_eq!(row.6,90);
                    let mut vector=vec![0.0;1024];vector[0]=1.0;
                    let manifest=MultimodalReferenceV1::from_result(request,&dispatch,&[vector],
                        MultimodalUsageV1 {text_tokens:4,image_pixels:0,video_pixels:0,total_tokens:4},tenant).unwrap();
                    let value=serde_json::to_value(&manifest).unwrap();
                    assert_eq!(sqlx::query_scalar::<_,String>(
                        "SELECT pipeline.confirm_knowledge_multimodal_v1($1,$2,$3,$4,$5,$6)")
                        .bind(run).bind(instance).bind(nonce).bind(&dispatch).bind(&value).bind(4_i64)
                        .fetch_one(&vector_owner_pg).await.unwrap(),manifest.result_sha256);
                    query_manifest=Some(value);
                }
                "reuse"=>{
                    assert!(row.1.is_none());
                    assert_eq!(row.2.as_ref(),first_manifest.as_ref());
                    assert_eq!((row.4,row.5,row.6),(Some(0),Some(0),0));
                }
                "unknown"=>{
                    assert!(row.1.is_some());
                    assert_eq!(begin(identities).fetch_one(&vector_owner_pg).await.unwrap().0,"uncertain");
                }
                _=>assert!(row.1.is_none() && row.2.is_none()),
            }
        }
        let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT count(*),
            count(*) FILTER(WHERE reused_from_dispatch_key IS NOT NULL),
            count(*) FILTER(WHERE confirmed_at IS NULL),
            coalesce(sum(coalesce(actual_cost,reserved_cost)),0)::bigint
            FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE operation_id='knowledge.multimodal.compute'")
            .fetch_one(&pg.pool).await.unwrap();
        assert_eq!(counts,(4,1,1,99));
        eprintln!("CI_VOYAGE_MULTIMODAL_SQL=PASS mixed_tariff exact_manifest zero_cost_reuse unknown_overlap no_provider");

        let document_manifest=first_manifest.unwrap();
        let query_manifest=query_manifest.unwrap();
        let mm_read=ReadMultimodal::contract();
        let mm_search=SearchMultimodal::contract();
        for contract in [&mm_read,&mm_search] {
            let entry=exported["entries"].as_array().unwrap().iter().find(|e|
                e["contract"]==serde_json::to_value(contract).unwrap()).unwrap();
            let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
            vector_routes.register(contract.clone(),route).unwrap();
        }
        let mut forged=document_manifest.clone();
        forged["result_sha256"]=serde_json::json!("c".repeat(64));
        for (manifest,allowed) in [(&document_manifest,true),(&forged,false)] {
            let input=serde_json::to_vec(manifest).unwrap();
            let run=Uuid::new_v4();
            let parent_run=Uuid::new_v4().to_string();
            let (plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
                &run.to_string(),&mm_read.reference,&input).unwrap();
            let instance=plan.plan.nodes[0].instance.as_str();
            let parent=serde_json::to_vec(&plan).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run).bind(topic.context_key()).bind("ci-native-principal")
                .bind(&parent).fetch_one(&policy_start_pg).await.unwrap());
            let actual=sqlx::query("SELECT pipeline.authorize_multimodal_read_v1($1,$2,$3,$4,$5)")
                .bind(run).bind(&parent_run).bind(&parent).bind(instance).bind(&input)
                .execute(&vector_owner_pg).await;
            assert_eq!(actual.is_ok(),allowed,"multimodal read receipt {actual:?}");
        }
        let policy=MultimodalSearchPolicyV1 {selection:MultimodalSelectionV1::Image,limit:10};
        let query_bytes=serde_json::to_vec(&query_manifest).unwrap();
        let policy_bytes=serde_json::to_vec(&policy).unwrap();
        let run_id=Uuid::new_v4();
        let run_scope=RunScope {tenant_id:tenant.into(),run_id:run_id.to_string()};
        let mut mm_catalog=ContractCatalog::default();
        mm_catalog.register_contract(mm_search.clone()).unwrap();
        let query_schema=mm_search.inputs[&"query".into()].clone();
        let policy_schema=mm_search.inputs[&"policy".into()].clone();
        let plan=ExecutionPlan {
            schema_revision:PLAN_SCHEMA_REVISION,scope:run_scope.clone(),
            allowed_effects:mm_search.effects.clone(),
            external_artifacts:BTreeMap::from([
                ("query".into(),ExternalArtifact {schema:query_schema.clone(),scope:run_scope.clone(),provenance:"ci-mm-query".into()}),
                ("policy".into(),ExternalArtifact {schema:policy_schema.clone(),scope:run_scope.clone(),provenance:"ci-mm-policy".into()}),
            ]),
            pinned_contracts:Vec::new(),
            nodes:vec![OperationNode {instance:"search".into(),operation:mm_search.reference.clone(),
                inputs:BTreeMap::from([
                    ("query".into(),ArtifactBinding::External {artifact:"query".into()}),
                    ("policy".into(),ArtifactBinding::External {artifact:"policy".into()}),
                ]),
                outputs:BTreeMap::from([("output".into(),"result".into())]),
                after:BTreeSet::new(),permitted_effects:mm_search.effects.clone()}],
            hash:PlanHash(String::new()),
        }.seal(&mm_catalog).unwrap();
        let run=OperationDagRunV6 {
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            admitted:BTreeMap::from([
                ("query".into(),AdmittedArtifactV1 {schema:query_schema,scope:run_scope.clone(),
                    provenance:"ci-mm-query".into(),payload:query_bytes.clone()}),
                ("policy".into(),AdmittedArtifactV1 {schema:policy_schema,scope:run_scope,
                    provenance:"ci-mm-policy".into(),payload:policy_bytes.clone()}),
            ]),
            owner_commands:BTreeMap::from([("search".into(),OwnerCommandWireV1 {
                operation:mm_search.reference.clone(),owner:mm_search.owner.clone(),
                contract_hash:mm_search.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
            })]),
            pinned_routes:vector_routes.trusted_snapshot_for([&mm_search.reference]).unwrap(),plan,
        };
        let parent=serde_json::to_vec(&run).unwrap();
        let parent_run=Uuid::new_v4().to_string();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run_id).bind(topic.context_key()).bind("ci-native-principal")
            .bind(&parent).fetch_one(&policy_start_pg).await.unwrap());
        let search=|query:Vec<u8>,policy:Vec<u8>| sqlx::query_scalar::<_,serde_json::Value>(
            "SELECT pipeline.authorize_multimodal_search_v1($1,$2,$3,$4,$5,$6)")
            .bind(run_id).bind(&parent_run).bind(&parent).bind("search").bind(query).bind(policy);
        assert!(search(query_bytes.clone(),br#"{"selection":"video","limit":10}"#.to_vec())
            .fetch_all(&vector_owner_pg).await.is_err());
        assert!(search(serde_json::to_vec(&document_manifest).unwrap(),policy_bytes.clone())
            .fetch_all(&vector_owner_pg).await.is_err());
        let found=search(query_bytes,policy_bytes).fetch_all(&vector_owner_pg).await.unwrap();
        assert_eq!(found,vec![document_manifest.clone()]);
        let paid:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=$1")
            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(paid,0);
        eprintln!("CI_MULTIMODAL_READ_SEARCH_SQL=PASS exact_receipt exact_query_policy confirmed_document_corpus no_paid_dispatch");

        // Synthetic provider result, real installed-policy SQL receipt fence.
        // Confirm a new exact peer manifest, then exercise immutable matrix
        // storage and an independent Temporal PG reader.
        use truth_domain::vector_similarity::{AnalyzeSourceMatrix,SourceMatrixRequestV1,SimilarityPolicyV1};
        let mut peer=request_a.clone();peer.profile.mode=EmbeddingModeV1::Peer;
        peer.corpus=EmbeddingCorpusV1::Text {items:vec![
            EmbeddingTextV1 {key:"peer-a".into(),text:"oak table peer receipt".into(),source:None},
            EmbeddingTextV1 {key:"peer-b".into(),text:"oak chair peer receipt".into(),source:None},
        ]};
        let peer_bytes=serde_json::to_vec(&peer).unwrap();
        let peer_run=Uuid::new_v4();let peer_parent=Uuid::new_v4().to_string();
        let peer_child=Uuid::new_v4().to_string();
        let peer_dispatch=blake3::hash(peer_run.as_bytes()).to_hex().to_string();
        let (peer_plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
            &peer_run.to_string(),&ComputeEmbeddings::contract().reference,&peer_bytes).unwrap();
        let peer_start=serde_json::to_vec(&peer_plan).unwrap();
        let peer_instance=peer_plan.plan.nodes[0].instance.as_str();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(peer_run).bind(topic.context_key()).bind("ci-native-principal")
            .bind(&peer_start).fetch_one(&policy_start_pg).await.unwrap());
        let identities=peer.identities(tenant).unwrap();
        let mut tx=vector_owner_pg.begin().await.unwrap();
        let existing:Vec<serde_json::Value>=sqlx::query_scalar("SELECT pipeline.find_knowledge_embedding_reuse_v1($1,$2,$3,$4,$5,$6)")
            .bind(peer_run).bind(&peer_parent).bind(&peer_start).bind(peer_instance)
            .bind(&peer_bytes).bind(sqlx::types::Json(serde_json::to_value(&identities).unwrap()))
            .fetch_all(&mut *tx).await.unwrap();
        assert!(existing.is_empty());
        let (state,nonce):(String,Option<Uuid>)=sqlx::query_as(
            "SELECT state,send_permit FROM pipeline.begin_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
            .bind(peer_run).bind(peer_instance).bind(&peer_parent).bind(&peer_child).bind(&peer_dispatch)
            .bind(&peer_start).bind(&peer_bytes).bind("voyage-4").bind(true).bind(sqlx::types::Json(&peer))
            .fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(state,"started");
        let peer_set=EmbeddingSetV1 {scope:peer.scope.clone(),profile:peer.profile,
            items:identities.into_iter().enumerate().map(|(i,identity)| {
                let mut vector=vec![0.0;256];vector[i]=1.0;EmbeddedItemV1 {identity,vector}
            }).collect()};
        let peer_reference=EmbeddingReferenceV1::from_result(&peer_bytes,&peer_set,&peer_dispatch,tenant).unwrap();
        let manifest=serde_json::to_vec(&peer_reference).unwrap();
        assert_eq!(sqlx::query_scalar::<_,String>("SELECT pipeline.confirm_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(peer_run).bind(peer_instance).bind(nonce.unwrap()).bind(&peer_dispatch)
            .bind(&peer_reference.result_sha256).bind(10_i64).bind(10_i64).bind(&manifest)
            .fetch_one(&vector_owner_pg).await.unwrap(),peer_reference.result_sha256);
        let matrix=SourceMatrixRequestV1 {references:vec![peer_reference.clone()],policy:SimilarityPolicyV1 {threshold_bps:8000}};
        let report=matrix.report(&[vec![1.0,0.0],vec![0.0,1.0]],tenant).unwrap();
        let report_bytes=serde_json::to_vec(&report).unwrap();
        let matrix_bytes=serde_json::to_vec(&matrix).unwrap();
        let matrix_contract=AnalyzeSourceMatrix::contract();
        let entry=exported["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&matrix_contract).unwrap()).unwrap();
        vector_routes.register(matrix_contract.clone(),serde_json::from_value(entry["route"].clone()).unwrap()).unwrap();

        use truth_domain::{
            scoped_vector_candidates::{entity_dictionary_collection, EntityVectorCandidatesV2, EntityVectorQueryV2, SearchEntityVectorCandidates},
            scoped_multimodal_search::{ScopedMultimodalMatchesV2, ScopedMultimodalSearchV2, SearchScopedMultimodal},
            source_similarity_pairs::{AnalyzeSourcePairs,SourceSimilarityPairsV2},
            vector_multimodal::MultimodalSearchV1,
        };
        let entity_contract=SearchEntityVectorCandidates::contract();
        let scoped_media_contract=SearchScopedMultimodal::contract();
        let pairs_contract=AnalyzeSourcePairs::contract();
        for contract in [&entity_contract,&scoped_media_contract,&pairs_contract] {
            let entry=exported["entries"].as_array().unwrap().iter().find(|e|
                e["contract"]==serde_json::to_value(contract).unwrap()).unwrap();
            vector_routes.register(contract.clone(),serde_json::from_value(entry["route"].clone()).unwrap()).unwrap();
        }

        let mut native_matrix=matrix.clone();native_matrix.policy.threshold_bps=9000;
        let native_report=native_matrix.report(&[vec![1.0,0.0],vec![0.0,1.0]],tenant).unwrap();
        let mut forged_matrix=native_matrix.clone();forged_matrix.references[0].result_sha256="b".repeat(64);
        let mut native_matrix_locator=None;

        // Independent native Starts: same installed parent and real worker,
        // real Qdrant gRPC read/search. Seed only deterministic vectors using
        // the server REST API as an independent test fixture, never a fake
        // provider response or a Voyage credential. No adapter dependency
        // is added to the isolated PG/Temporal test compiler.
        use testcontainers::{core::{IntoContainerPort,WaitFor},runners::AsyncRunner,GenericImage};
        use operation_protocol::{
            compile_unadmitted_inline_recipe, InlinePureRecipe, InlinePureRecipeStep, InlinePureSource,
        };
        use truth_domain::vector_multimodal::{
            MultimodalSetV1,MultimodalMatchesV1,MultimodalSearchInputV1,
        };
        let qdrant=GenericImage::new("qdrant/qdrant","v1.20.3")
            .with_exposed_port(6334.tcp()).with_exposed_port(6333.tcp())
            .with_wait_for(WaitFor::message_on_stdout("Qdrant HTTP listening on 6333"))
            .start().await.unwrap();
        let grpc=qdrant.get_host_port_ipv4(6334.tcp()).await.unwrap();
        let http=qdrant.get_host_port_ipv4(6333.tcp()).await.unwrap();
        let collection="knowledge_multimodal_v1_voyage-multimodal-3.5_1024";
        let put=|collection:&str,suffix:&str,body:serde_json::Value| {
            let url=format!("http://127.0.0.1:{http}/collections/{collection}{suffix}");
            let response=Command::new("curl")
                .args(["--fail-with-body","--silent","--show-error","--max-time","15","-X","PUT",
                    "-H","Content-Type: application/json","--data-binary"])
                .arg(serde_json::to_string(&body).unwrap()).arg(url).output().unwrap();
            assert!(response.status.success(),"Qdrant fixture: {}",String::from_utf8_lossy(&response.stderr));
            let result:serde_json::Value=serde_json::from_slice(&response.stdout).unwrap();
            assert_eq!(result["status"],"ok");
        };
        put(collection,"",serde_json::json!({"vectors":{"size":1024,"distance":"Dot"}}));
        let doc_ref:MultimodalReferenceV1=serde_json::from_value(document_manifest.clone()).unwrap();
        let query_ref:MultimodalReferenceV1=serde_json::from_value(query_manifest.clone()).unwrap();
        let mut unit=vec![0.0_f32;1024];unit[0]=1.0;
        let points:Vec<_>=[(&doc_ref,"document"),(&query_ref,"query")].into_iter().map(|(reference,mode)| {
            reference.verify_vectors(&[unit.clone()],tenant).unwrap();
            serde_json::json!({
                "id":reference.point_id(0).unwrap(),"vector":unit,
                "payload":{
                    "kind":"knowledge.multimodal_embedding.v1",
                    "tenant_id":reference.scope.tenant_id,"site_key":reference.scope.site_key,
                    "topic_key":reference.scope.topic_key,"model":"voyage-multimodal-3.5",
                    "dimension":"1024","mode":mode,"origin":reference.origin,
                    "ordinal":"0","request_sha256":reference.request_sha256,
                    "result_sha256":reference.result_sha256,"item_key":reference.items[0].key
                }
            })
        }).collect();
        put(collection,"/points?wait=true",serde_json::json!({"points":points}));
        // Independent text-embedding receipt fixture: the existing SQL ledger
        // confirms identity, while exact coordinates live only in Qdrant.
        let embedding_collection=truth_domain::vector_sources::source_vector_collection(embedding_fixture_reference.profile);
        put(&embedding_collection,"",serde_json::json!({"vectors":{"size":256,"distance":"Dot"}}));
        let address=&embedding_fixture_reference.points[0];
        let identity=&embedding_fixture_reference.items[0];
        let point_id=truth_domain::vector_embedding_contract::embedding_result_point_id(&address.origin,address.ordinal).unwrap();
        embedding_fixture_reference.verify(&embedding_fixture_result,tenant).unwrap();
        put(&embedding_collection,"/points?wait=true",serde_json::json!({"points":[{
            "id":point_id,"vector":embedding_fixture_result.items[0].vector,
            "payload":{"kind":"knowledge.paid_embedding.v1","origin":address.origin,
                "ordinal":address.ordinal.to_string(),"tenant_id":tenant,
                "site_key":embedding_fixture_reference.scope.site_key,"topic_key":embedding_fixture_reference.scope.topic_key,
                "model":embedding_fixture_reference.profile.model.id(),
                "dimension":embedding_fixture_reference.profile.dimension.size().to_string(),
                "mode":"query","text_hash":identity.text_hash}
        }]}));
        let entity_query=EntityVectorQueryV2 {
            query:embedding_fixture_reference.clone(),dictionary_revision:"approved-2".into(),limit:2,
        };
        let dictionary=entity_dictionary_collection(entity_query.query.profile);
        put(&dictionary,"",serde_json::json!({"vectors":{"size":256,"distance":"Cosine"}}));
        for field in ["tenant_id","site_key","topic_key","canonical_key","dictionary_revision","status","model","dimension","mode"] {
            put(&dictionary,"/index?wait=true",serde_json::json!({"field_name":field,"field_schema":"keyword"}));
        }
        let entity_points:Vec<_>=[("eligible","approved-2"),("old","approved-1")].into_iter().map(|(key,revision)| {
            serde_json::json!({"id":Uuid::new_v4().to_string(),"vector":embedding_fixture_result.items[0].vector,
                "payload":{"tenant_id":tenant,"site_key":schema_scope.site_key,"topic_key":schema_scope.topic_key,
                    "model":entity_query.query.profile.model.id(),"dimension":"256","mode":"document",
                    "canonical_key":key,"dictionary_revision":revision,"status":"active"}})
        }).collect();
        put(&dictionary,"/points?wait=true",serde_json::json!({"points":entity_points}));
        let MultimodalContentV1::Media {asset}=&mm_request.items[0].content[1] else { panic!("media fixture") };
        let media_scope=ScopedMultimodalSearchV2 {
            corpus:MultimodalSearchV1 {
                query:query_ref.clone(),documents:vec![doc_ref.clone()],selection:MultimodalSelectionV1::Image,limit:2,
            },
            allowed_assets:vec![asset.clone()],
        };
        // Seed exact peer coordinates for the confirmed immutable manifest.
        peer_reference.verify(&peer_set,tenant).unwrap();
        let peer_points:Vec<_>=peer_reference.points.iter().zip(&peer_set.items).map(|(address,item)| {
            serde_json::json!({
                "id":truth_domain::vector_embedding_contract::embedding_result_point_id(&address.origin,address.ordinal).unwrap(),
                "vector":item.vector,
                "payload":{"kind":"knowledge.paid_embedding.v1","origin":address.origin,
                    "ordinal":address.ordinal.to_string(),"tenant_id":tenant,
                    "site_key":peer_reference.scope.site_key,"topic_key":peer_reference.scope.topic_key,
                    "model":peer_reference.profile.model.id(),"dimension":peer_reference.profile.dimension.size().to_string(),
                    "mode":"peer","text_hash":item.identity.text_hash}
            })
        }).collect();
        put(&embedding_collection,"/points?wait=true",serde_json::json!({"points":peer_points}));
        // Seed the derived search projection independently of the query receipt.
        // This exercises retrieval/isolation, not the authorization of indexing.
        use truth_domain::vector_sources::{
            SearchSourceVectors,SearchSourceText,SourceVectorSearchPolicyV1,SourceVectorSearchModeV1,
            SourceSearchFreshnessV1,SourceTextSearchV1,SourceTextSelectionV1,SourceSearchCandidatesV1,
            SourceVectorScoreKindV1,ExpectedSourceSectionV1,source_point_id,exact_source_read,
        };
        use truth_domain::vector_embedding_contract::EmbeddingIdentityV1;
        let document_profile=EmbeddingProfileV1 {mode:EmbeddingModeV1::Document,..embedding_fixture_reference.profile};
        // Fixture receipts for one current revision and a superseded sibling.
        // Leave the native owner authorization and the catalog functions intact.
        let seeded=sqlx::query("WITH scope AS (
    SELECT run_id,context_key,tenant_id FROM pipeline.operation_dag_business_runs_v1
    WHERE context_key=$1 AND tenant_id=$2 ORDER BY issued_at LIMIT 1
), docs AS (
    INSERT INTO kb.authored_source_snapshots_v1(context_key,source_key,snapshot_key,material,summary)
    SELECT context_key,'ci-search-projection',rev,jsonb_build_object('text','Independent warranty projection fixture'),
        jsonb_build_object('scope',jsonb_build_object('tenant_id',tenant_id),
            'source_key','ci-search-projection','snapshot_key',rev,'section_count',1)
    FROM scope CROSS JOIN (VALUES ('rev-1'),('rev-old')) v(rev)
    RETURNING context_key,source_key,snapshot_key
), observations AS (
    INSERT INTO pipeline.authored_source_receipts_v1
        (run_id,instance,dispatch_key,input_sha256,context_key,source_key,snapshot_key,observed_at_utc_seconds)
    SELECT run_id,snapshot_key,encode(public.digest(snapshot_key,'sha256'),'hex'),repeat('a',64),
        context_key,source_key,snapshot_key,floor(extract(epoch FROM statement_timestamp()))::bigint
            - CASE WHEN snapshot_key='rev-old' THEN 300 ELSE 10 END
    FROM docs JOIN scope USING(context_key)
), policy AS (
    INSERT INTO kb.source_policy_revisions_v1(context_key,source_kind,source_key,revision,policy_doc,recorded_by)
    SELECT context_key,'authored','ci-search-projection',1,
        jsonb_build_object('status','enabled','freshness_ttl_days',30),'ci'
    FROM scope RETURNING context_key,source_kind,source_key,revision
)
INSERT INTO pipeline.source_policy_receipts_v1
    (run_id,instance,dispatch_key,input_sha256,context_key,source_kind,source_key,revision)
SELECT run_id,'ci-search-policy',repeat('c',64),repeat('d',64),context_key,source_kind,source_key,revision
FROM policy JOIN scope USING(context_key)")
            .bind(topic.context_key()).bind(tenant).execute(&pg.pool).await.unwrap();
        assert_eq!(seeded.rows_affected(),1);
        let source_text="Independent warranty projection fixture";
        let mut search_identity=EmbeddingIdentityV1 {
            key:"fixture".into(),text_hash:blake3::hash(source_text.as_bytes()).to_hex().to_string(),
            source:Some(truth_domain::operations::FactSourceV1 {
                source_key:"authored:ci-search-projection".into(),snapshot_ref:"rev-1".into(),section_id:"0".into(),
            }),context:None,
        };
        search_identity.key=source_point_id(&schema_scope,document_profile,&search_identity).unwrap();
        let indexed_source=search_identity.source.clone().unwrap();
        // Same scope, active snapshot, text and score, but not a registered section.
        let mut unregistered=search_identity.clone();
        unregistered.source.as_mut().unwrap().section_id="99".into();
        unregistered.key=source_point_id(&schema_scope,document_profile,&unregistered).unwrap();
        let mut points=Vec::new();
        for (scope,identity,active) in [
            (schema_scope.clone(),search_identity.clone(),true),
            (schema_scope.clone(),unregistered,true),
            (KnowledgeScopeV1 {tenant_id:"ci-foreign-vector".into(),..schema_scope.clone()},search_identity.clone(),true),
            (schema_scope.clone(),search_identity.clone(),false),
        ] {
            let item_key=source_point_id(&scope,document_profile,&identity).unwrap();
            let source=identity.source.as_ref().unwrap();
            // Search validates the physical paid point address, not just
            // the logical section key. Distinct test copies have distinct origins.
            let origin=blake3::hash(format!("ci-source-projection:{}:{active}:{}",scope.tenant_id,source.section_id).as_bytes()).to_hex().to_string();
            let point_id=truth_domain::vector_embedding_contract::embedding_result_point_id(&origin,0).unwrap();
            points.push(serde_json::json!({
                "id":point_id,"vector":embedding_fixture_result.items[0].vector,
                "payload":{"kind":"knowledge.paid_embedding.v1","origin":origin,"ordinal":"0","source_indexed":active.to_string(),
                    "tenant_id":scope.tenant_id,"site_key":scope.site_key,"topic_key":scope.topic_key,
                    "model":document_profile.model.id(),"dimension":document_profile.dimension.size().to_string(),
                    "mode":"document","item_key":item_key,"source_key":source.source_key,
                    "snapshot_ref":source.snapshot_ref,"section_id":source.section_id,
                    "text_hash":identity.text_hash,"source_text":source_text}
            }));
        }
        put(&embedding_collection,"/points?wait=true",serde_json::json!({"points":points}));
        put(&embedding_collection,"/index?wait=true",serde_json::json!({
            "field_name":"source_text","field_schema":{"type":"text","tokenizer":"word","lowercase":true,"scoring":true}
        }));
        let semantic_contract=SearchSourceVectors::contract();
        let lexical_contract=SearchSourceText::contract();
        for contract in [&semantic_contract,&lexical_contract] {
            let entry=exported["entries"].as_array().unwrap().iter().find(|e|
                e["contract"]==serde_json::to_value(contract).unwrap()).unwrap();
            let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
            vector_routes.register(contract.clone(),route).unwrap();
        }
        let expected_section=ExpectedSourceSectionV1 {source:indexed_source.clone(),text_hash:search_identity.text_hash.clone()};
        let semantic_policy=SourceVectorSearchPolicyV1 {
            limit:10,mode:SourceVectorSearchModeV1::Semantic,freshness:SourceSearchFreshnessV1::CurrentLatest,
            exclude:vec![],inspect:vec![expected_section.clone()],
        };
        let mut exclude_policy=semantic_policy.clone();
        exclude_policy.exclude=vec![search_identity.key.clone()];
        let inspection=SourceTextSearchV1 {
            scope:schema_scope.clone(),profile:document_profile,selection:SourceTextSelectionV1::InspectIndex,
            freshness:SourceSearchFreshnessV1::CurrentLatest,inspect:vec![expected_section.clone()],
        };
        let mut lexical_query=inspection.clone();
        lexical_query.selection=SourceTextSelectionV1::Lexical {text:"warranty".into(),limit:10,exclude:vec![]};
        let mut hybrid_policy=semantic_policy.clone();
        hybrid_policy.mode=SourceVectorSearchModeV1::Hybrid {text:"table warranty".into(),prefetch:10};
        hybrid_policy.validate_query(&embedding_fixture_reference.items[0]).unwrap();
        let mut inspection_foreign=inspection.clone();
        inspection_foreign.scope.topic_key="unowned-topic".into();
        // A confirmed query receipt is insufficient to authorize arbitrary
        // examples. Neither a fabricated manifest nor a foreign scope can
        // authorize Discovery or reserve a paid provider dispatch.
        use truth_domain::vector_sources::{DiscoverSourceVectors,SourceDiscoveryV1,
            DiscoveryPairV1,DiscoveryExampleV1};
        let discover=DiscoverSourceVectors::contract();
        let entry=exported["entries"].as_array().unwrap().iter().find(|e|
            e["contract"]==serde_json::to_value(&discover).unwrap()).unwrap();
        let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
        vector_routes.register(discover.clone(),route).unwrap();
        let target=discovery_target;
        let mut example=target.clone();example.profile.mode=EmbeddingModeV1::Document;
        example.items[0].source=Some(truth_domain::operations::FactSourceV1 {
            source_key:"authored:example".into(),snapshot_ref:"rev-1".into(),section_id:"0".into(),
        });
        let mut negative=example.clone();negative.origin="7".repeat(64);
        negative.items[0].source.as_mut().unwrap().section_id="1".into();
        let discovery=SourceDiscoveryV1 {
            target,examples:vec![example,negative],
            pairs:vec![DiscoveryPairV1 {
                positive:DiscoveryExampleV1 {reference_index:0,key:"query".into()},
                negative:DiscoveryExampleV1 {reference_index:1,key:"query".into()},
            }],limit:10,freshness:SourceSearchFreshnessV1::CurrentLatest,exclude:vec![],inspect:vec![],
        };
        discovery.validate(tenant).unwrap();
        let unconfirmed_document=discovery.examples[0].clone();
        unconfirmed_document.validate_source(tenant).unwrap();
        let mut rank_fresh=rank_request.clone();
        rank_fresh.query="new independent unpaid ranking request".into();
        let vector_dsn=pg.database_url.replacen("postgres://postgres:postgres_password@",
            &format!("postgres://{vector_owner}:{password}@"),1);
        let mut mm_worker=ChildGuard {child:Command::new(&vector_bin)
            .env("ALEGRIA_ENABLE_KNOWLEDGE_VECTOR_OWNER_V1","true")
            .env("KNOWLEDGE_VECTOR_DATABASE_URL",&vector_dsn)
            .env("KNOWLEDGE_VECTOR_QDRANT_URL",format!("http://127.0.0.1:{grpc}"))
            .env("KNOWLEDGE_VECTOR_COLLECTION",collection)
            .env("KNOWLEDGE_VECTOR_EMBEDDING_MODEL","voyage-4")
            .env("KNOWLEDGE_VECTOR_EMBEDDING_TOKEN_LIMIT","100")
            .env("KNOWLEDGE_VECTOR_EMBEDDING_RATE","1000000")
            .env("KNOWLEDGE_VECTOR_RERANK_MODEL","rerank-3")
            .env("KNOWLEDGE_VECTOR_RERANK_TOKEN_LIMIT","100")
            .env("KNOWLEDGE_VECTOR_RERANK_RATE","1000000")
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
            .env("WORKER_BUILD_ID",&build)
            .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
            .env_remove("DATABASE_URL").env("KNOWLEDGE_VECTOR_HISTORY_DATABASE_URL",&effect_url)
            .env_remove("KNOWLEDGE_VECTOR_VOYAGE_API_KEY").env_remove("SEO_STATIC_RELEASE_ROOT")
            .spawn().unwrap()};
        let mut fresh=mm_query.clone();
        fresh.items[0].content[0]=MultimodalContentV1::Text {text:"new unpaid query".into()};
        let literal=|value:Vec<u8>| InlinePureSource::Literal {payload:value};
        let single=|value:Vec<u8>| BTreeMap::from([("input".into(),literal(value))]);
        let search_inputs=|reference:&MultimodalReferenceV1| BTreeMap::from([
            ("query".into(),literal(serde_json::to_vec(reference).unwrap())),
            ("policy".into(),literal(serde_json::to_vec(&policy).unwrap())),
        ]);
        let mut forged_query=query_ref.clone();
        forged_query.result_sha256="e".repeat(64);
        let mut forged_embedding=embedding_fixture_reference.clone();
        forged_embedding.result_sha256="b".repeat(64);
        let vector_inputs=|reference:&EmbeddingReferenceV1,policy:&SourceVectorSearchPolicyV1| BTreeMap::from([
            ("query".into(),literal(serde_json::to_vec(reference).unwrap())),
            ("policy".into(),literal(serde_json::to_vec(policy).unwrap())),
        ]);
        let mut denied_entity=entity_query.clone();
        denied_entity.query.result_sha256="b".repeat(64);
        let mut denied_media=media_scope.clone();
        denied_media.corpus.documents[0].result_sha256="e".repeat(64);
        for (case,contract,inputs,diagnostic) in [
            ("entity_v2",&entity_contract,single(serde_json::to_vec(&entity_query).unwrap()),None),
            ("entity_v2_forged",&entity_contract,single(serde_json::to_vec(&denied_entity).unwrap()),Some("knowledge.scoped_search.policy_denied")),
            ("media_v2",&scoped_media_contract,single(serde_json::to_vec(&media_scope).unwrap()),None),
            ("media_v2_forged",&scoped_media_contract,single(serde_json::to_vec(&denied_media).unwrap()),Some("knowledge.scoped_search.policy_denied")),
            ("pairs_v2",&pairs_contract,single(serde_json::to_vec(&native_matrix).unwrap()),None),
            ("pairs_v2_forged",&pairs_contract,single(serde_json::to_vec(&forged_matrix).unwrap()),Some("knowledge.source_search.policy_denied")),
            ("index_unconfirmed",&index,single(serde_json::to_vec(&unconfirmed_document).unwrap()),Some("knowledge.embedding_reference.receipt_denied")),
            ("discovery_unconfirmed",&discover,single(serde_json::to_vec(&discovery).unwrap()),Some("knowledge.source_search.policy_denied")),
            ("matrix_native",&matrix_contract,single(serde_json::to_vec(&native_matrix).unwrap()),None),
            ("matrix_forged",&matrix_contract,single(serde_json::to_vec(&forged_matrix).unwrap()),Some("knowledge.source_search.policy_denied")),
            ("semantic",&semantic_contract,vector_inputs(&embedding_fixture_reference,&semantic_policy),None),
            ("hybrid",&semantic_contract,vector_inputs(&embedding_fixture_reference,&hybrid_policy),None),
            ("lexical",&lexical_contract,single(serde_json::to_vec(&lexical_query).unwrap()),None),
            ("semantic_excluded",&semantic_contract,vector_inputs(&embedding_fixture_reference,&exclude_policy),None),
            ("semantic_forged",&semantic_contract,vector_inputs(&forged_embedding,&semantic_policy),Some("knowledge.source_vectors.policy_denied")),
            ("index_inspection",&lexical_contract,single(serde_json::to_vec(&inspection).unwrap()),None),
            ("inspection_foreign",&lexical_contract,single(serde_json::to_vec(&inspection_foreign).unwrap()),Some("knowledge.source_search.policy_denied")),
            ("rerank_reuse",&rerank_contract,single(input_rank.clone()),None),
            ("rerank_missing_key",&rerank_contract,single(serde_json::to_vec(&rank_fresh).unwrap()),Some("knowledge.rerank.transport_unavailable")),
            ("embedding_reuse",&embedding_compute_contract,single(input_a.clone()),None),
            ("embedding_missing_key",&embedding_compute_contract,single(input_c.clone()),Some("knowledge.embeddings.transport_unavailable")),
            ("embedding_read",&embedding_read_contract,single(serde_json::to_vec(&embedding_fixture_reference).unwrap()),None),
            ("embedding_forged",&embedding_read_contract,single(serde_json::to_vec(&forged_embedding).unwrap()),Some("knowledge.embedding_reference.receipt_denied")),
            ("compute_reuse",&mm_contract,single(serde_json::to_vec(&mm_request).unwrap()),None),
            ("compute_missing_key",&mm_contract,single(serde_json::to_vec(&fresh).unwrap()),
                Some("knowledge.multimodal.compute.transport_unavailable")),
            ("read",&mm_read,single(serde_json::to_vec(&doc_ref).unwrap()),None),
            ("read_forged",&mm_read,single(serde_json::to_vec(&forged).unwrap()),
                Some("knowledge.multimodal.read_receipt_denied")),
            ("search",&mm_search,search_inputs(&query_ref),None),
            ("search_forged",&mm_search,search_inputs(&forged_query),
                Some("knowledge.multimodal.search_receipt_denied")),
        ] {
            let run_id=Uuid::new_v4();
            let recipe=InlinePureRecipe {steps:vec![InlinePureRecipeStep {
                id:"one".into(),operation:contract.reference.clone(),inputs,after:BTreeSet::new(),
            }]};
            let (run,_)=compile_unadmitted_inline_recipe(&vector_routes,tenant,&run_id.to_string(),&recipe).unwrap();
            let start=serde_json::to_vec(&run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(topic.context_key()).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap());
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            let parent_run=handle.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.expect("native multimodal completion timeout");
            assert!(mm_worker.child.try_wait().unwrap().is_none(),"multimodal worker exited");
            let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
            let parent_bytes=events.iter().find_map(|e|match &e.attributes {
                Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(&a.input.as_ref().unwrap().payloads[0].data),
                _=>None,
            }).unwrap();
            assert_eq!(parent_bytes,&start);
            let children=events.iter().filter_map(|e|match &e.attributes {
                Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
                _=>None,
            }).collect::<Vec<_>>();
            assert_eq!(children.len(),2,"multimodal {case}");
            let validation=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
            let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
            let execution=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
            assert_eq!(scheduled_temporal_activities(&execution),vec!["search_knowledge_vector_owner_v1".to_string()]);
            if let Some(expected)=diagnostic {
                assert!(completed.is_err(),"multimodal {case} unexpectedly succeeded");
                assert_owner_failure_code(&execution,expected);
                gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            } else {
                if completed.is_err() && matches!(case,"semantic"|"hybrid"|"semantic_excluded") {
                    // Diagnose the exact authorization boundary with the same
                    // owner login, admitted bytes and Temporal parent Run ID.
                    // Roll back any diagnostic binding; never retry the effect.
                    let mut probe=vector_owner_pg.begin().await.unwrap();
                    let authorization=sqlx::query("SELECT pipeline.authorize_source_vector_search_v1($1,$2,$3,$4,$5,$6)")
                        .bind(run_id).bind(&parent_run).bind(&start)
                        .bind(run.plan.nodes[0].instance.as_str()).bind(topic.context_key())
                        .bind(serde_json::to_vec(&embedding_fixture_reference).unwrap())
                        .execute(&mut *probe).await;
                    probe.rollback().await.unwrap();
                    panic!("native vector case {case} failed: typed child diagnostic {:?}; exact SQL authorization={authorization:?}",
                        owner_failure_diagnostic(&execution));
                }
                let receipt:OperationDagReceiptV1=completed.unwrap_or_else(|_| {
                    panic!("native vector case {case} failed: typed child diagnostic {:?}",owner_failure_diagnostic(&execution))
                }).to_value(&PayloadConverter::serde_json());
                gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
                let output=&receipt.owner_results[&"one".into()].outputs[&"output".into()];
                assert_eq!(output.schema,contract.outputs[&"output".into()]);
                match case {
                    "entity_v2"=>{
                        let actual:EntityVectorCandidatesV2=serde_json::from_slice(&output.payload).unwrap();
                        assert_eq!(actual.scope,schema_scope);
                        assert_eq!(actual.dictionary_revision,entity_query.dictionary_revision);
                        assert_eq!(actual.hits.len(),1);
                        assert_eq!(actual.hits[0].canonical_key,"eligible");
                    }
                    "media_v2"=>{
                        let actual:ScopedMultimodalMatchesV2=serde_json::from_slice(&output.payload).unwrap();
                        assert_eq!((actual.checked_documents,actual.eligible_items),(1,1));
                        assert_eq!(actual.hits[0].identity.key,"oak-photo");
                        assert_eq!(actual.hits[0].result_sha256,doc_ref.result_sha256);
                    }
                    "pairs_v2"=>{
                        let actual:SourceSimilarityPairsV2=serde_json::from_slice(&output.payload).unwrap();
                        assert_eq!(actual,SourceSimilarityPairsV2::from_matrix(&native_report));
                        let stored:(Vec<u8>,Vec<u8>,String,String)=sqlx::query_as(
                            "SELECT input_bytes,report_bytes,analysis_revision,dispatch_key FROM pipeline.source_matrix_receipts_v1 WHERE run_id=$1")
                            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(stored.0,serde_json::to_vec(&native_matrix).unwrap());
                        assert_eq!(stored.1,serde_json::to_vec(&native_report).unwrap());
                        assert_eq!(stored.2,native_report.analysis_revision);
                        assert_eq!(stored.3,receipt.owner_results[&"one".into()].dispatch_execution_key);
                        // V2 writes the same immutable matrix revision as V1.
                        // Exact revision reads select the first recorded receipt.
                        native_matrix_locator=Some((run_id,stored.3));
                    }
                    "matrix_native"=>{
                        let actual:truth_domain::vector_similarity::SourceMatrixReportV1=serde_json::from_slice(&output.payload).unwrap();
                        actual.validate_for(&native_matrix,tenant).unwrap();
                        assert_eq!(actual,native_report);
                        let owner=&receipt.owner_results[&"one".into()];
                        let row:(Vec<u8>,Vec<u8>,String,String)=sqlx::query_as(
                            "SELECT input_bytes,report_bytes,analysis_revision,dispatch_key FROM pipeline.source_matrix_receipts_v1 WHERE run_id=$1")
                            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(row.0,serde_json::to_vec(&native_matrix).unwrap());
                        assert_eq!(row.1,output.payload);
                        assert_eq!(row.2,actual.analysis_revision);
                        assert_eq!(row.3,owner.dispatch_execution_key);
                        let (first_run,first_dispatch)=native_matrix_locator.as_ref().unwrap();
                        assert_ne!(&run_id,first_run);
                        assert_ne!(&row.3,first_dispatch);
                        let receipts:i64=sqlx::query_scalar(
                            "SELECT count(*) FROM pipeline.source_matrix_receipts_v1 WHERE analysis_revision=$1 AND run_id IN ($2,$3)")
                            .bind(&actual.analysis_revision).bind(first_run).bind(run_id)
                            .fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(receipts,2);
                    }
                    "semantic"|"semantic_excluded"|"index_inspection"|"hybrid"|"lexical"=>{
                        let actual:SourceSearchCandidatesV1=serde_json::from_slice(&output.payload).unwrap();
                        actual.validate(tenant).unwrap();
                        assert_eq!(actual.scope,schema_scope);
                        assert_eq!(actual.profile,document_profile);
                        let index=actual.index_observation.as_ref().unwrap();
                        assert!(index.collection_present);
                        assert_eq!(index.active_points,2);
                        assert_eq!(index.sections.len(),1);
                        assert_eq!(index.sections[0].expected,expected_section);
                        assert_eq!((index.sections[0].active_points,index.sections[0].inactive_points),(1,1));
                        if case=="index_inspection" {
                            assert_eq!(actual.score_kind,SourceVectorScoreKindV1::IndexInspection);
                            assert_eq!(actual.query,None);
                            assert_eq!(actual.query_hash,inspection.query_hash());
                            assert!(actual.hits.is_empty());
                        } else if matches!(case,"hybrid"|"lexical") {
                            assert_eq!(actual.score_kind,if case=="hybrid" {SourceVectorScoreKindV1::ReciprocalRankFusion} else {SourceVectorScoreKindV1::LexicalBm25});
                            if case=="hybrid" {
                                assert_eq!(actual.query.as_ref(),Some(&embedding_fixture_reference.items[0]));
                                assert_eq!(actual.query_hash,embedding_fixture_reference.items[0].text_hash);
                            } else {
                                assert_eq!(actual.query,None);
                                assert_eq!(actual.query_hash,lexical_query.query_hash());
                            }
                            assert_eq!(actual.hits.len(),1);
                            assert_eq!(actual.hits[0].identity,search_identity);
                            assert!(actual.hits[0].score.is_finite() && actual.hits[0].score>0.0);
                            assert_eq!(actual.hits[0].read,exact_source_read(&schema_scope,indexed_source.clone()));
                        } else {
                            assert_eq!(actual.score_kind,SourceVectorScoreKindV1::DenseDot);
                            assert_eq!(actual.query.as_ref(),Some(&embedding_fixture_reference.items[0]));
                            assert_eq!(actual.query_hash,embedding_fixture_reference.items[0].text_hash);
                            if case=="semantic" {
                                assert_eq!(actual.hits.len(),1);
                                assert_eq!(actual.hits[0].identity,search_identity);
                                assert_eq!(actual.hits[0].score,1.0);
                                assert_eq!(actual.hits[0].read,exact_source_read(&schema_scope,indexed_source.clone()));
                            } else {
                                assert_eq!(actual.exclude,exclude_policy.exclude);
                                assert!(actual.hits.is_empty());
                            }
                        }
                    }
                    "rerank_reuse"=>{
                        let actual:truth_domain::vector_rerank::RerankResultV1=serde_json::from_slice(&output.payload).unwrap();
                        actual.validate_for(&rank_request,tenant).unwrap();
                        assert_eq!(actual,ranking);
                        let billing:serde_json::Value=serde_json::from_slice(&receipt.owner_results[&"one".into()].receipt_bytes).unwrap();
                        assert_eq!(billing["calculated_cost_usd_micros"],0);
                        assert_eq!(billing["reserved_cost_usd_micros"],0);
                        assert_eq!(billing["used_tokens"],0);
                        assert_eq!(billing["reused_from_dispatch_key"],rerank_fixture_origin);
                    }
                    "embedding_reuse"=>{
                        let actual:EmbeddingReferenceV1=serde_json::from_slice(&output.payload).unwrap();
                        assert_eq!(actual,embedding_fixture_reference);
                        let billing:serde_json::Value=serde_json::from_slice(&receipt.owner_results[&"one".into()].receipt_bytes).unwrap();
                        assert_eq!(billing["calculated_cost_usd_micros"],0);
                        assert_eq!(billing["reserved_cost_usd_micros"],0);
                        assert_eq!(billing["used_tokens"],0);
                        assert_eq!(billing["reused_from_dispatch_key"],embedding_fixture_reference.origin);
                    }
                    "embedding_read"=>{
                        let actual:EmbeddingSetV1=serde_json::from_slice(&output.payload).unwrap();
                        embedding_fixture_reference.verify(&actual,tenant).unwrap();
                        assert_eq!(actual,embedding_fixture_result);
                    }
                    "compute_reuse"=>{
                        let actual:MultimodalReferenceV1=serde_json::from_slice(&output.payload).unwrap();
                        assert_eq!(actual,doc_ref);
                        let billing:serde_json::Value=serde_json::from_slice(
                            &receipt.owner_results[&"one".into()].receipt_bytes).unwrap();
                        assert_eq!(billing["calculated_cost_usd_micros"],0);
                        assert_eq!(billing["reserved_cost_usd_micros"],0);
                        assert!(billing["new_usage"].is_null());
                        assert_eq!(billing["reused_from_dispatch_key"],doc_ref.origin);
                    }
                    "read"=>{
                        let actual:MultimodalSetV1=serde_json::from_slice(&output.payload).unwrap();
                        actual.validate(tenant).unwrap();
                        assert_eq!(actual.reference,doc_ref);
                        assert_eq!(actual.vectors,vec![unit.clone()]);
                    }
                    "search"=>{
                        let actual:MultimodalMatchesV1=serde_json::from_slice(&output.payload).unwrap();
                        actual.validate_for(&MultimodalSearchInputV1 {
                            query:query_ref.clone(),policy:policy.clone(),
                        },tenant).unwrap();
                        assert_eq!((actual.checked_documents,actual.checked_items,actual.matching_items),(1,1,1));
                        assert_eq!(actual.hits.len(),1);
                        assert_eq!(actual.hits[0].origin,doc_ref.origin);
                        assert_eq!(actual.hits[0].dot_score,1.0);
                    }
                    _=>panic!("unknown success case {case}"),
                }
            }
            for history in [validation,execution] {
                fs::write(&files.history,history).unwrap();
                let replay=Command::new(&vector_bin).arg("--replay-history").arg(&files.history)
                    .env_remove("KNOWLEDGE_VECTOR_DATABASE_URL").env_remove("KNOWLEDGE_VECTOR_HISTORY_DATABASE_URL")
                    .env_remove("KNOWLEDGE_VECTOR_VOYAGE_API_KEY").env_remove("SEO_STATIC_RELEASE_ROOT")
                    .env("KNOWLEDGE_VECTOR_QDRANT_URL","http://127.0.0.1:1").output().unwrap();
                assert!(replay.status.success(),"multimodal {case} replay: {}",String::from_utf8_lossy(&replay.stderr));
                assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_KNOWLEDGE_VECTOR_OWNER_REPLAY=PASS"));
            }
            if case=="matrix_forged" {
                let receipts:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.source_matrix_receipts_v1 WHERE run_id=$1")
                    .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(receipts,0);
            }
            let ledger:(i64,i64)=sqlx::query_as("SELECT count(*),coalesce(sum(reserved_cost),0)::bigint
                FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(ledger,(if matches!(case,"compute_reuse"|"embedding_reuse"|"rerank_reuse") {1} else {0},0));
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
            gate_a_pg_evidence(&contract.reference,if diagnostic.is_some() {
                "native_effect_refused_execution_replay"
            } else {
                "native_read_scope_and_execution_replay"
            });
            eprintln!("CI_MULTIMODAL_NATIVE=PASS case={case} no_paid_send");
        }
        // Positive source indexing requires real PG Prepare -> Compute
        // Produced History, not a document locator manufactured by a caller.
        // Use an isolated owned topic and a historical computational fixture
        // with no source lineage; actual reuse must establish new lineage
        // without contacting Voyage or copying authority from the old result.
        Box::pin(async {
            use truth_domain::authored_source::{
                AuthoredSourceImportV1,AuthoredSourceOriginV1,DeclaredMaterialPermissionV1,
                AuthoredSourceReceiptV1,
            };
            use truth_domain::vector_sources::{
                PrepareSourceEmbeddingsV1,SourceEmbeddingDocumentV1,SourceVectorIndexReceiptV1,
            };
            // Use a different site as well as a different topic: the site
            // graph intentionally enumerates every owned topic of its site.
            let scope=KnowledgeScopeV1 {site_key:"ci-vector-index-site".into(),
                topic_key:"ci-vector-index-proof".into(),..schema_scope.clone()};
            let context=format!("topic|{}|{}",scope.site_key,scope.topic_key);
            sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
                .bind(&context).bind(tenant).execute(&pg.pool).await.unwrap();
            sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
                (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds,max_voyage_run_cost_micros)
                VALUES($1::name,$2,$3,'ci-native-principal',1,ARRAY['postgres.evidence.authored_source.import',
                    'postgres.evidence.sources.prepare_embeddings','knowledge.embeddings.compute',
                    'qdrant.knowledge.source_vectors.index','qdrant.knowledge.source_vectors.discover'],524288,4,600,100)")
                .bind(policy_start).bind(&context).bind(tenant).execute(&pg.pool).await.unwrap();
            for installed in [ImportAuthoredSource::contract(),PrepareSourceEmbeddings::contract()] {
                let route=routes.trusted_snapshot_for([&installed.reference]).unwrap().remove(0);
                vector_routes.register(installed,route).unwrap();
            }
            // Three independently stored sections: positive, negative, and
            // a new candidate that discovery must find without returning examples.
            let mut sections=Vec::new();
            for (ordinal,text) in ["Independent source indexing warranty","Unrelated shipping schedule",
                "Furniture warranty repair coverage"].into_iter().enumerate() {
            let material=AuthoredSourceImportV1 {
                scope:scope.clone(),origin:AuthoredSourceOriginV1::CustomerQuestion,
                origin_reference:format!("ci vector index isolated source {ordinal}"),
                permission:DeclaredMaterialPermissionV1::InternalResearch,
                observed_at_utc_seconds:123,text:text.into(),
            };
            sections.push(material.section(0).unwrap());
            let import=ImportAuthoredSource::contract();
            let import_id=Uuid::new_v4();
            let (run,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,&import_id.to_string(),
                &import.reference,&serde_json::to_vec(&material).unwrap()).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(import_id).bind(&context).bind("ci-native-principal").bind(serde_json::to_vec(&run).unwrap())
                .fetch_one(&policy_start_pg).await.unwrap());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
                    operation_dag_parent_workflow_id_v2(&import_id.to_string())).build()).await.unwrap();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().unwrap();
            let imported:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
            let result:AuthoredSourceReceiptV1=serde_json::from_slice(&imported.artifacts[&"result".into()].payload).unwrap();
            assert_eq!(result.source,material.summary());
            }

            // Historical computation fixture, with no claimed source. The
            // confirmed SQL receipt and Qdrant point represent prior usage
            // only in CI. No fake live transport or provider key is installed.
            let mut cached_refs=Vec::new();
            for profile in [document_profile,EmbeddingProfileV1 {mode:EmbeddingModeV1::Query,..document_profile}] {
            let items=if profile.mode==EmbeddingModeV1::Document {
                sections.iter().enumerate().map(|(i,section)|EmbeddingTextV1 {
                    key:format!("cached-{i}"),text:section.text.clone(),source:None,
                }).collect()
            } else {
                vec![EmbeddingTextV1 {key:"query".into(),text:"furniture warranty".into(),source:None}]
            };
            let cached=EmbeddingRequestV1 {
                scope:scope.clone(),profile,corpus:EmbeddingCorpusV1::Text {items},
            };
            let cached_bytes=serde_json::to_vec(&cached).unwrap();
            let cached_run=Uuid::new_v4();let cached_parent=Uuid::new_v4().to_string();
            let cached_child=Uuid::new_v4().to_string();
            let cached_dispatch=blake3::hash(cached_run.as_bytes()).to_hex().to_string();
            let (cached_plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,&cached_run.to_string(),
                &embedding_compute_contract.reference,&cached_bytes).unwrap();
            let cached_start=serde_json::to_vec(&cached_plan).unwrap();
            let instance=cached_plan.plan.nodes[0].instance.as_str();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(cached_run).bind(&context).bind("ci-native-principal").bind(&cached_start)
                .fetch_one(&policy_start_pg).await.unwrap());
            let identities=cached.identities(tenant).unwrap();
            let mut tx=vector_owner_pg.begin().await.unwrap();
            let prior:Vec<serde_json::Value>=sqlx::query_scalar(
                "SELECT pipeline.find_knowledge_embedding_reuse_v1($1,$2,$3,$4,$5,$6)")
                .bind(cached_run).bind(&cached_parent).bind(&cached_start).bind(instance)
                .bind(&cached_bytes).bind(sqlx::types::Json(serde_json::to_value(&identities).unwrap()))
                .fetch_all(&mut *tx).await.unwrap();
            assert!(prior.is_empty());
            let (state,nonce):(String,Option<Uuid>)=sqlx::query_as(
                "SELECT state,send_permit FROM pipeline.begin_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                .bind(cached_run).bind(instance).bind(&cached_parent).bind(&cached_child).bind(&cached_dispatch)
                .bind(&cached_start).bind(&cached_bytes).bind("voyage-4").bind(true).bind(sqlx::types::Json(&cached))
                .fetch_one(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            assert_eq!(state,"started");
            let cached_set=EmbeddingSetV1 {scope:scope.clone(),profile,
                items:identities.into_iter().enumerate().map(|(i,identity)| {
                    let mut vector=vec![0.0;256];
                    vector[if i==1 {1} else {0}]=1.0;
                    EmbeddedItemV1 {identity,vector}
                }).collect()};
            let cached_ref=EmbeddingReferenceV1::from_result(&cached_bytes,&cached_set,&cached_dispatch,tenant).unwrap();
            assert_eq!(sqlx::query_scalar::<_,String>("SELECT pipeline.confirm_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(cached_run).bind(instance).bind(nonce.unwrap()).bind(&cached_dispatch)
                .bind(&cached_ref.result_sha256).bind(1_i64).bind(1_i64).bind(serde_json::to_vec(&cached_ref).unwrap())
                .fetch_one(&vector_owner_pg).await.unwrap(),cached_ref.result_sha256);
            let points=cached_set.items.iter().enumerate().map(|(i,item)|serde_json::json!({
                "id":truth_domain::vector_embedding_contract::embedding_result_point_id(&cached_dispatch,i).unwrap(),
                "vector":item.vector,
                "payload":{"kind":"knowledge.paid_embedding.v1","origin":cached_dispatch,"ordinal":i.to_string(),
                    "tenant_id":tenant,"site_key":scope.site_key,"topic_key":scope.topic_key,
                    "model":profile.model.id(),"dimension":"256",
                    "mode":if profile.mode==EmbeddingModeV1::Document {"document"} else {"query"},
                    "text_hash":item.identity.text_hash}
            })).collect::<Vec<_>>();
            put(&embedding_collection,"/points?wait=true",serde_json::json!({"points":points}));
            cached_refs.push(cached_ref);
            }
            let cached_ref=&cached_refs[0];
            let query_ref=&cached_refs[1];

            let preparation=PrepareSourceEmbeddingsV1 {
                scope:scope.clone(),profile:document_profile,
                documents:sections.iter().map(|section|SourceEmbeddingDocumentV1 {sections:vec![section.source.clone()]}).collect(),
            };
            let recipe=InlinePureRecipe {steps:vec![
                InlinePureRecipeStep {id:"prepare".into(),operation:PrepareSourceEmbeddings::contract().reference,
                    inputs:single(serde_json::to_vec(&preparation).unwrap()),after:BTreeSet::new()},
                InlinePureRecipeStep {id:"compute".into(),operation:embedding_compute_contract.reference.clone(),
                    inputs:BTreeMap::from([("input".into(),InlinePureSource::Produced {step:"prepare".into(),port:"output".into()})]),
                    after:BTreeSet::new()},
            ]};
            let prepared_id=Uuid::new_v4();
            let (run,_)=compile_unadmitted_inline_recipe(&vector_routes,tenant,&prepared_id.to_string(),&recipe).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(prepared_id).bind(&context).bind("ci-native-principal").bind(serde_json::to_vec(&run).unwrap())
                .fetch_one(&policy_start_pg).await.unwrap());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
                    operation_dag_parent_workflow_id_v2(&prepared_id.to_string())).build()).await.unwrap();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().expect("source-prepared zero-cost computation must succeed");
            let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
            assert_eq!(receipt.order.len(),2);
            let prepared:EmbeddingRequestV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:prepare:output".into()].payload).unwrap();
            let EmbeddingCorpusV1::Text {items}=&prepared.corpus else {panic!("expected text corpus")};
            assert_eq!(items.len(),sections.len());
            for (item,section) in items.iter().zip(&sections) {
                assert_eq!(item.text,section.text);
                assert_eq!(item.source.as_ref(),Some(&section.source));
            }
            let reference:EmbeddingReferenceV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:compute:output".into()].payload).unwrap();
            reference.validate_source(tenant).unwrap();
            assert_eq!(reference.items.len(),sections.len());
            for (i,section) in sections.iter().enumerate() {
                assert_eq!(reference.items[i].source.as_ref(),Some(&section.source));
                assert_ne!(reference.points[i],cached_ref.points[i],"new source needs its own physical point");
            }
            let ledger:(bool,i64,i64,i64)=sqlx::query_as(
                "SELECT source_prepared,reserved_cost,actual_cost,used_tokens FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=$1")
                .bind(prepared_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(ledger,(true,0,0,0));
            let produced:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.site_architect_produced_inputs_v1 WHERE run_id=$1 AND instance='compute' AND port='input'")
                .bind(prepared_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(produced,1);

            // The resulting reference is independently admitted for indexing.
            // No embedding/provider call is needed, and both actual owner
            // histories must replay with all storage credentials removed.
            let discovery=SourceDiscoveryV1 {
                target:query_ref.clone(),examples:vec![reference.clone()],
                pairs:vec![DiscoveryPairV1 {
                    positive:DiscoveryExampleV1 {reference_index:0,key:reference.items[0].key.clone()},
                    negative:DiscoveryExampleV1 {reference_index:0,key:reference.items[1].key.clone()},
                }],limit:10,freshness:SourceSearchFreshnessV1::CurrentLatest,exclude:vec![],inspect:vec![],
            };
            discovery.validate(tenant).unwrap();
            for (contract,bytes) in [
                (&index,serde_json::to_vec(&reference).unwrap()),
                (&discover,serde_json::to_vec(&discovery).unwrap()),
            ] {
            let index_id=Uuid::new_v4();
            let recipe=InlinePureRecipe {steps:vec![InlinePureRecipeStep {id:"one".into(),operation:contract.reference.clone(),
                inputs:single(bytes),after:BTreeSet::new()}]};
            let (run,_)=compile_unadmitted_inline_recipe(&vector_routes,tenant,&index_id.to_string(),&recipe).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(index_id).bind(&context).bind("ci-native-principal").bind(serde_json::to_vec(&run).unwrap())
                .fetch_one(&policy_start_pg).await.unwrap());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
                    operation_dag_parent_workflow_id_v2(&index_id.to_string())).build()).await.unwrap();
            let parent_run=handle.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().expect("native source indexing must succeed");
            let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
            let output=&receipt.artifacts[&"produced:one:output".into()].payload;
            if contract.reference==index.reference {
                let output:SourceVectorIndexReceiptV1=serde_json::from_slice(output).unwrap();
                assert_eq!(output.scope,scope);assert_eq!(output.profile,document_profile);
                let ids=reference.points.iter().map(|point|
                    truth_domain::vector_embedding_contract::embedding_result_point_id(&point.origin,point.ordinal).unwrap()
                ).collect::<Vec<_>>();
                let mut expected=ids.clone();expected.sort();
                assert_eq!(output.point_ids,expected);
                for (id,section) in ids.iter().zip(&sections) {
                    let point_url=format!("http://127.0.0.1:{http}/collections/{embedding_collection}/points/{id}");
                    let response=Command::new("curl").args(["--fail-with-body","--silent","--show-error","--max-time","15"])
                        .arg(point_url).output().unwrap();
                    assert!(response.status.success());
                    let stored:serde_json::Value=serde_json::from_slice(&response.stdout).unwrap();
                    assert_eq!(stored["result"]["payload"]["source_indexed"],"true");
                    assert_eq!(stored["result"]["payload"]["source_text"],section.text);
                }
            } else {
                let output:SourceSearchCandidatesV1=serde_json::from_slice(output).unwrap();
                output.validate(tenant).unwrap();
                assert_eq!(output.scope,scope);
                assert_eq!(output.profile,document_profile);
                assert_eq!(output.score_kind,SourceVectorScoreKindV1::Discovery);
                assert_eq!(output.query.as_ref(),Some(&query_ref.items[0]));
                assert_eq!(output.query_hash,discovery.query_hash().unwrap());
                assert_eq!(output.hits.len(),1,"examples must not be returned");
                let hit=&output.hits[0];
                assert_eq!(hit.identity.source.as_ref(),Some(&sections[2].source));
                assert_eq!(hit.identity.key,source_point_id(&scope,document_profile,&reference.items[2]).unwrap());
                assert_eq!(hit.read,exact_source_read(&scope,sections[2].source.clone()));
                assert!(hit.score.is_finite());
            }
            let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
            let children=events.iter().filter_map(|event|match &event.attributes {
                Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
                _=>None,
            }).collect::<Vec<_>>();
            assert_eq!(children.len(),2);
            let validation=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
            let execution=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone())
                .fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
            assert_eq!(scheduled_temporal_activities(&execution),vec!["search_knowledge_vector_owner_v1".to_string()]);
            for history in [validation,execution] {
                fs::write(&files.history,history).unwrap();
                let replay=Command::new(&vector_bin).arg("--replay-history").arg(&files.history)
                    .env_remove("KNOWLEDGE_VECTOR_DATABASE_URL").env_remove("KNOWLEDGE_VECTOR_HISTORY_DATABASE_URL")
                    .env_remove("KNOWLEDGE_VECTOR_VOYAGE_API_KEY").env("KNOWLEDGE_VECTOR_QDRANT_URL","http://127.0.0.1:1")
                    .output().unwrap();
                assert!(replay.status.success(),"native source index replay: {}",String::from_utf8_lossy(&replay.stderr));
                assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_KNOWLEDGE_VECTOR_OWNER_REPLAY=PASS"));
            }
            let charged:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=$1")
                .bind(index_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(charged,0);
            gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
            gate_a_pg_evidence(&contract.reference,"native_read_scope_and_execution_replay");
            if contract.reference==index.reference {
                eprintln!("CI_NATIVE_SOURCE_INDEX=PASS actual_pg_preparation zero_cost_reuse independent_index exact_qdrant_readback both_replays");
            } else {
                eprintln!("CI_NATIVE_SOURCE_DISCOVERY=PASS confirmed_target_and_examples excluded_examples independent_hit both_replays no_paid_send");
            }
            }
        }).await;
        drop(mm_worker);
        drop(qdrant);




        // A lexical search is independently admitted without an embedding
        // reference, provider credential, paid ledger row or request grant.
        let lexical=SourceTextSearchV1 {
            scope:schema_scope.clone(),profile:EmbeddingProfileV1 {
                model:EmbeddingModelV1::Voyage4,dimension:EmbeddingDimensionV1::D256,
                mode:EmbeddingModeV1::Document,
            },selection:SourceTextSelectionV1::Lexical {text:"warranty".into(),limit:10,exclude:vec![]},
            freshness:truth_domain::vector_sources::SourceSearchFreshnessV1::CurrentLatest,inspect:vec![],
        };
        let input=serde_json::to_vec(&lexical).unwrap();
        let run=Uuid::new_v4();
        let parent_run=Uuid::new_v4().to_string();
        let (plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
            &run.to_string(),&lexical_contract.reference,&input).unwrap();
        let instance=plan.plan.nodes[0].instance.as_str();
        let parent=serde_json::to_vec(&plan).unwrap();
        let authorize=|bytes:Vec<u8>|sqlx::query(
            "SELECT pipeline.authorize_source_text_search_v1($1,$2,$3,$4,$5)")
            .bind(run).bind(&parent_run).bind(&parent).bind(bytes).bind(instance);
        assert!(authorize(input.clone()).execute(&vector_owner_pg).await.is_err());
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run).bind(topic.context_key()).bind("ci-native-principal")
            .bind(&parent).fetch_one(&policy_start_pg).await.unwrap());
        let mut changed=lexical.clone();changed.selection=SourceTextSelectionV1::InspectIndex;
        assert!(authorize(serde_json::to_vec(&changed).unwrap()).execute(&vector_owner_pg).await.is_err());
        changed=lexical.clone();changed.scope.tenant_id="foreign".into();
        assert!(authorize(serde_json::to_vec(&changed).unwrap()).execute(&vector_owner_pg).await.is_err());
        authorize(input.clone()).execute(&vector_owner_pg).await.unwrap();
        let eligible:Vec<(String,String,Vec<String>)>=sqlx::query_as(
            "SELECT * FROM pipeline.source_text_scope_v1($1,$2,$3,$4,$5)")
            .bind(run).bind(&parent_run).bind(&parent).bind(&input).bind(instance)
            .fetch_all(&vector_owner_pg).await.unwrap();
        assert_eq!(eligible,vec![("authored:ci-search-projection".into(),"rev-1".into(),vec!["0".into()])]);
        authorize(input).execute(&vector_owner_pg).await.unwrap();
        let paid:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=$1")
            .bind(run).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(paid,0);
        gate_a_pg_evidence(&lexical_contract.reference,"sql_policy_fixture_no_temporal");
        eprintln!("CI_SOURCE_TEXT_SEARCH_SQL=PASS exact_input standalone no_paid_reservation");

        let input=serde_json::to_vec(&discovery).unwrap();
        let run=Uuid::new_v4();let parent_run=Uuid::new_v4().to_string();
        let (plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
            &run.to_string(),&discover.reference,&input).unwrap();
        let parent=serde_json::to_vec(&plan).unwrap();
        let instance=plan.plan.nodes[0].instance.as_str();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run).bind(topic.context_key()).bind("ci-native-principal").bind(&parent)
            .fetch_one(&policy_start_pg).await.unwrap());
        let denied=sqlx::query("SELECT pipeline.authorize_source_discovery_v1($1,$2,$3,$4,$5)")
            .bind(run).bind(&parent_run).bind(&parent).bind(&input).bind(instance)
            .execute(&vector_owner_pg).await;
        assert!(denied.is_err());
        let paid:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=$1")
            .bind(run).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(paid,0);
        gate_a_pg_evidence(&discover.reference,"sql_policy_fixture_no_temporal");
        eprintln!("CI_SOURCE_DISCOVERY_SQL=PASS fabricated_example_denied no_paid_reservation");

        // Reuse the peer receipt prepared before the native Qdrant scenarios.
        let matrix_run=Uuid::new_v4();let matrix_parent=Uuid::new_v4().to_string();
        let matrix_dispatch=blake3::hash(matrix_run.as_bytes()).to_hex().to_string();
        let (matrix_plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
            &matrix_run.to_string(),&matrix_contract.reference,&matrix_bytes).unwrap();
        let matrix_start=serde_json::to_vec(&matrix_plan).unwrap();
        let matrix_instance=matrix_plan.plan.nodes[0].instance.as_str();
        let load=|| sqlx::query_scalar::<_,Option<Vec<u8>>>("SELECT pipeline.load_source_matrix_receipt_v1($1,$2,$3,$4,$5,$6)")
            .bind(matrix_run).bind(&matrix_parent).bind(&matrix_start).bind(&matrix_bytes)
            .bind(matrix_instance).bind(&matrix_dispatch);
        let record=|bytes:Vec<u8>| sqlx::query_scalar::<_,bool>("SELECT pipeline.record_source_matrix_receipt_v1($1,$2,$3,$4,$5,$6,$7)")
            .bind(matrix_run).bind(&matrix_parent).bind(&matrix_start).bind(&matrix_bytes)
            .bind(matrix_instance).bind(&matrix_dispatch).bind(bytes);
        assert!(record(report_bytes.clone()).fetch_one(&vector_owner_pg).await.is_err());
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(matrix_run).bind(topic.context_key()).bind("ci-native-principal").bind(&matrix_start)
            .fetch_one(&policy_start_pg).await.unwrap());
        assert_eq!(load().fetch_one(&vector_owner_pg).await.unwrap(),None);
        let mut invalid=report.clone();invalid.scope.topic_key="foreign".into();
        assert!(record(serde_json::to_vec(&invalid).unwrap()).fetch_one(&vector_owner_pg).await.is_err());
        assert!(record(report_bytes.clone()).fetch_one(&vector_owner_pg).await.unwrap());
        assert!(record(report_bytes.clone()).fetch_one(&vector_owner_pg).await.unwrap());
        assert_eq!(load().fetch_one(&vector_owner_pg).await.unwrap(),Some(report_bytes.clone()));
        let mut changed=report.clone();changed.analysis_revision="f".repeat(64);
        assert!(record(serde_json::to_vec(&changed).unwrap()).fetch_one(&vector_owner_pg).await.is_err());
        assert!(record(report_bytes).fetch_one(&schema_reader_pg).await.is_err());
        assert!(sqlx::query("UPDATE pipeline.source_matrix_receipts_v1 SET analysis_revision='changed'")
            .execute(&pg.pool).await.is_err());
        // A second independent computation over the same identities with
        // a different explicit grouping threshold. Store both versions.
        let mut next_matrix=matrix.clone();next_matrix.policy.threshold_bps=0;
        let next_report=next_matrix.report(&[vec![1.0,0.0],vec![0.0,1.0]],tenant).unwrap();
        assert_ne!(next_report.analysis_revision,report.analysis_revision);
        let next_bytes=serde_json::to_vec(&next_matrix).unwrap();
        let next_run=Uuid::new_v4();let next_parent=Uuid::new_v4().to_string();
        let next_dispatch=blake3::hash(next_run.as_bytes()).to_hex().to_string();
        let (next_plan,_)=compile_unadmitted_inline_step_v1(&vector_routes,tenant,
            &next_run.to_string(),&matrix_contract.reference,&next_bytes).unwrap();
        let next_start=serde_json::to_vec(&next_plan).unwrap();
        let next_instance=next_plan.plan.nodes[0].instance.as_str();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(next_run).bind(topic.context_key()).bind("ci-native-principal")
            .bind(&next_start).fetch_one(&policy_start_pg).await.unwrap());
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.record_source_matrix_receipt_v1($1,$2,$3,$4,$5,$6,$7)")
            .bind(next_run).bind(&next_parent).bind(&next_start).bind(&next_bytes)
            .bind(next_instance).bind(&next_dispatch).bind(serde_json::to_vec(&next_report).unwrap())
            .fetch_one(&vector_owner_pg).await.unwrap());
        let delta=truth_domain::vector_similarity::compare_matrix_revisions(&report,&next_report).unwrap();
        assert_eq!(delta.transitions[0].kind,truth_domain::vector_similarity::MatrixGroupTransitionKindV1::Merged);
        assert_eq!(delta.retained_members,2);
        use truth_domain::vector_similarity::{MatrixCorpusV1,SourceMatrixSelectionV1};
        let corpus=MatrixCorpusV1 {references:matrix.references.clone(),policy:matrix.policy};
        let pending=corpus.assemble(tenant,std::iter::empty()).unwrap();
        let complete=corpus.assemble(tenant,[&report]).unwrap();
        let read_contract=ReadSourceMatrix::contract();
        let (native_run,native_dispatch)=native_matrix_locator.unwrap();
        for (index,case) in [
            (SourceMatrixSelectionV1::Exact {analysis_revision:native_report.analysis_revision.clone()},
                SourceMatrixReadResultV1::Found {report:Box::new(native_report.clone()),computation_run_id:native_run,dispatch_key:native_dispatch}),
            (SourceMatrixSelectionV1::Exact {analysis_revision:report.analysis_revision.clone()},
                SourceMatrixReadResultV1::Found {report:Box::new(report.clone()),computation_run_id:matrix_run,dispatch_key:matrix_dispatch.clone()}),
            (SourceMatrixSelectionV1::Exact {analysis_revision:"f".repeat(64)},SourceMatrixReadResultV1::NotFound),
            (SourceMatrixSelectionV1::Compare {analysis_revision:next_report.analysis_revision.clone(),previous_revision:report.analysis_revision.clone()},
                SourceMatrixReadResultV1::Compared {comparison:Box::new(delta)}),
            (SourceMatrixSelectionV1::Compare {analysis_revision:next_report.analysis_revision.clone(),previous_revision:"f".repeat(64)},
                SourceMatrixReadResultV1::ComparisonNotFound {missing_revisions:vec!["f".repeat(64)]}),
            (SourceMatrixSelectionV1::Assemble {corpus:corpus.clone(),revisions:vec![]},
                SourceMatrixReadResultV1::Assembled {progress:Box::new(pending)}),
            (SourceMatrixSelectionV1::Assemble {corpus:corpus.clone(),revisions:vec![report.analysis_revision.clone()]},
                SourceMatrixReadResultV1::Assembled {progress:Box::new(complete)}),
            (SourceMatrixSelectionV1::Assemble {corpus,revisions:vec!["f".repeat(64)]},
                SourceMatrixReadResultV1::AssemblyNotFound {missing_revisions:vec!["f".repeat(64)]}),
        ].into_iter().map(Some).chain(std::iter::once(None)).enumerate() {
            let (bytes,expected)=match case {
                Some((selection,expected))=>{
                    let input=SourceMatrixReadV1 {scope:peer.scope.clone(),selection};
                    (serde_json::to_vec(&input).unwrap(),Some(expected))
                }
                None=>(b"{}".to_vec(),None),
            };
            let run_id=Uuid::new_v4();
            let (run,_)=compile_unadmitted_inline_step_v1(&routes,tenant,&run_id.to_string(),
                &read_contract.reference,&bytes).unwrap();
            let start=serde_json::to_vec(&run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(topic.context_key()).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap());
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap();
            let Some(expected)=expected else {
                assert!(completed.is_err());
                verify_knowledge_owner_refusal(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
                continue;
            };
            let receipt:OperationDagReceiptV1=completed.unwrap().to_value(&PayloadConverter::serde_json());
            let output:SourceMatrixReadResultV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
            gate_a_pg_child_readback(&client,&read_contract.reference,&receipt).await;
            assert_eq!(output,expected);
            if index==0 {
                verify_knowledge_owner_replays(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
            }
        }
        gate_a_pg_evidence(&matrix_contract.reference,"sql_policy_fixture_no_temporal");
        eprintln!("CI_SOURCE_MATRIX_RECEIPT=PASS exact_input immutable retry independent_read missing no_provider");
        eprintln!("CI_SOURCE_MATRIX_COMPARISON=PASS independent_read exact_versions merge missing_revision no_provider");
        eprintln!("CI_SOURCE_MATRIX_ASSEMBLY_SQL=PASS exact_selection pending complete missing_revision independent_read");


    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=vector_receipts");
        return;
    }
    let astro_node=env::var_os("ALEGRIA_ASTRO_NODE")
        .expect("exact installed Astro Node executable required");
    let astro_entrypoint=env::var_os("ALEGRIA_ASTRO_ENTRYPOINT")
        .expect("exact installed Astro builder required");
    let start_publication_worker=||ChildGuard {child:Command::new(&publishing_bin)
        .env("ALEGRIA_ASTRO_NODE",&astro_node)
        .env("ALEGRIA_ASTRO_ENTRYPOINT",&astro_entrypoint)
        .args(["--publishing-owner","publication_runtime"])
        .env("ALEGRIA_ENABLE_PUBLISHING_OWNER_V1","true")
        .env("PUBLISHING_AUTHORITY_DATABASE_URL_FILE",&files.publication_dsn)
        .env("DATABASE_URL",&pg.database_url)
        .env("SEO_STATIC_RELEASE_ROOT",&files.media_root)
        .env("SEO_STATIC_BASE_URL","https://example.test")
        .env("SEO_STATIC_SITE_DESTINATIONS_JSON",serde_json::json!([
            {"scope":{"tenant_id":tenant,"site_key":"ci-native-travel"},
                "origin":"https://alegria-seo-ci-travel.alegria-site.workers.dev"},
            {"scope":{"tenant_id":tenant,"site_key":"ci-native-catalog"},
                "origin":"https://alegria-seo-ci-catalog.alegria-site.workers.dev"}
        ]).to_string())
        .env_remove("SEO_STATIC_SITE_KEY")
        .env("SEO_STATIC_OUTPUT_DIR",files.media_root.join("public"))
        .env_remove("CLOUDFLARE_API_TOKEN")
        .env_remove("CLOUDFLARE_ACCOUNT_ID")
        .env_remove("SEO_STATIC_DEPLOY_SCRIPT")
        .env_remove("SEO_STATIC_PUBLISH_BACKEND")
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
        .env("WORKER_BUILD_ID",&build)
        .env("TEMPORAL_URL",&temporal.temporal_url)
        .env("TEMPORAL_NAMESPACE",&temporal.namespace).spawn().unwrap()};
    let mut publication_process=start_publication_worker();

    let input_schema=contract.inputs[&"changes".into()].clone();
    // Keep the large async acceptance phases out of the parent future.
    // Preserve the default test thread stack; no RUST_MIN_STACK override.
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=site_plan_commit");
    Box::pin(async {
    for case in 0..5 {
        // 0/1/2: visa success, stale, missing installed Start.
        // 3: topic success. 4: same topic bytes under the wrong visa context.
        let (context, signature, changes_bytes) = if case >= 3 {
            (if case == 3 { topic.context_key() } else { context },
                topic_signature.clone(), topic_changes_bytes.clone())
        } else {
            (context, signature.clone(), changes_bytes.clone())
        };
        let success = case == 0 || case == 3;
        let run_id = Uuid::new_v4();
        let run_scope = RunScope { tenant_id: tenant.into(), run_id: run_id.to_string() };
        let plan = ExecutionPlan {
            schema_revision: PLAN_SCHEMA_REVISION,
            scope: run_scope.clone(),
            allowed_effects: contract.effects.clone(),
            external_artifacts: BTreeMap::from([("source".into(), ExternalArtifact {
                schema: input_schema.clone(), scope: run_scope.clone(), provenance: "ci-planning-fixture".into(),
            })]),
            pinned_contracts: Vec::new(),
            nodes: vec![OperationNode {
                instance: "commit".into(),
                operation: contract.reference.clone(),
                inputs: BTreeMap::from([("changes".into(), ArtifactBinding::External { artifact: "source".into() })]),
                outputs: BTreeMap::from([("receipt".into(), "result".into())]),
                after: BTreeSet::new(),
                permitted_effects: contract.effects.clone(),
            }],
            hash: PlanHash(String::new()),
        }.seal(&catalog).unwrap();
        let run = OperationDagRunV6 {
            schema_revision: OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            admitted: BTreeMap::from([("source".into(), AdmittedArtifactV1 {
                schema: input_schema.clone(), scope: run_scope, provenance: "ci-planning-fixture".into(),
                payload: changes_bytes.clone(),
            })]),
            owner_commands: BTreeMap::from([("commit".into(), OwnerCommandWireV1 {
                operation: contract.reference.clone(), owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(), command_bytes: b"{}".to_vec(),
            })]),
            pinned_routes: routes.trusted_snapshot_for([&contract.reference]).unwrap(),
            plan,
        };
        let parent = operation_dag_parent_workflow_id_v2(&run_id.to_string());
        let start_bytes=serde_json::to_vec(&run).unwrap();
        if case!=2 {
            assert!(sqlx::query_scalar::<_,bool>(
                "SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,'ci-native-principal',$3)")
                .bind(run_id).bind(context).bind(&start_bytes)
                .fetch_one(&policy_start_pg).await.unwrap());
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
        assert_eq!(starts[0].workflow_type.as_ref().unwrap().name,OPERATION_DAG_PARENT_TYPE_V2);
        let payloads=&starts[0].input.as_ref().unwrap().payloads;
        assert_eq!(payloads.len(),1);
        let bytes=&payloads[0].data;
        assert_eq!(*bytes,serde_json::to_vec(&run).unwrap());
        eprintln!("CI_SITE_PLAN_CASE={case} run={run_id}");
        let result=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap_or_else(|_| {
                let parent_status=parent_process.child.try_wait().expect("parent process status");
                let owner_status=owner_process.child.try_wait().expect("owner process status");
                panic!("native site plan case {case} timeout; parent={parent_status:?}; owner={owner_status:?}")
            });
        let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
        assert_eq!(events.iter().filter(|e|matches!(&e.attributes,
            Some(Attributes::ChildWorkflowExecutionCompletedEventAttributes(_)))).count(),
            if success {2} else {1});
        let children=events.iter().filter_map(|e|{
            let Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=&e.attributes else {return None;};
            a.workflow_execution.as_ref().map(|x|x.workflow_id.clone())
        }).collect::<Vec<_>>();
        assert_eq!(children.len(),2);
        if case==0 {
            let validation_history=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
            fs::write(&files.history,validation_history).unwrap();
            let validation_replay=Command::new(&worker_bin).arg("--replay-owner-history").arg(&files.history)
                .env_remove("PG_SITE_PLAN_WRITER_DATABASE_URL_FILE")
                .env_remove("PG_EFFECT_WORKER_DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
                .output().unwrap();
            assert!(validation_replay.status.success(),"site plan ValidateOnly SDK replay failed: {}",
                String::from_utf8_lossy(&validation_replay.stderr));
            assert!(String::from_utf8_lossy(&validation_replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
        }
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&history),vec!["execute_site_plan_owner_v1".to_string()]);
        if success {
            let receipt:OperationDagReceiptV1=result.expect("native site plan commit").to_value(&PayloadConverter::serde_json());
            assert_eq!(receipt.order,vec!["commit".into()]);
            let output=&receipt.artifacts[&"result".into()];
            assert_eq!(output.schema,contract.outputs[&"receipt".into()]);
            assert_eq!(output.scope,run.plan.scope);
            let plan_receipt:SitePlanReceiptV1=serde_json::from_slice(&output.payload).unwrap();
            assert_eq!(plan_receipt.scope_signature,signature);
            assert_eq!((plan_receipt.page_count,plan_receipt.link_count),(2,2));
            let persisted:(Uuid,String,i32,i32)=sqlx::query_as(
                "SELECT receipt_id,changes_sha256,page_count,link_count FROM pipeline.site_plan_commit_receipts_v1 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(persisted.0.to_string(),plan_receipt.receipt_id);
            assert_eq!(persisted.1,plan_receipt.changes_sha256);
            assert_eq!((persisted.2,persisted.3),(2,2));
            assert_eq!(receipt.produced_evidence[&"result".into()].payload_hash,owner_content_hash(&output.payload));
            // Exact same admitted operation and persisted receipt: no second
            // canonical mutation after a lost Activity response.
            let before:i64=sqlx::query_scalar("SELECT count(*) FROM system.sync_outbox WHERE run_id=$1")
                .bind(run_id.to_string()).fetch_one(&pg.pool).await.unwrap();
            let replayed=postgres_store::site_plan_commit::commit_site_plan_typed(
                &writer_pg,run_id,"commit",tenant,&parent_run,bytes,&changes_bytes).await.unwrap();
            assert_eq!(replayed,plan_receipt);
            let after:i64=sqlx::query_scalar("SELECT count(*) FROM system.sync_outbox WHERE run_id=$1")
                .bind(run_id.to_string()).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(before,after);
            gate_a_pg_child_readback(&client, &contract.reference, &receipt).await;
        } else {
            assert!(result.is_err(),"stale or unadmitted change set must fail");
            if case==1 {
                assert_owner_failure_code(&history,"planning.site_plan.commit.stale_snapshot");
                gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            }
            if case==4 {
                assert_owner_failure_code(&history,"planning.site_plan.commit.scope_denied");
                gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
            }
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.site_plan_commit_receipts_v1 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(count,0);
        }
        fs::write(&files.history,history).unwrap();
        let replay=Command::new(&worker_bin).arg("--replay-owner-history").arg(&files.history)
            .env_remove("PG_SITE_PLAN_WRITER_DATABASE_URL_FILE")
            .env_remove("PG_EFFECT_WORKER_DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
            .output().unwrap();
        assert!(replay.status.success(),"native site plan SDK replay failed: {}",String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
        gate_a_pg_evidence(&contract.reference, if success {
            "sql_receipt_readback_and_execution_replay"
        } else {
            "native_effect_refused_execution_replay"
        });
    }
    let counts:(i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM site.page_nodes WHERE scope_signature=$1),
                (SELECT count(*) FROM site.link_recommendations WHERE scope_signature=$1),
                (SELECT count(*) FROM pipeline.site_plan_commit_receipts_v1 WHERE scope_signature=$1)")
        .bind(&signature).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(counts,(2,2,1));
    let topic_counts:(i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM site.page_nodes WHERE scope_signature=$1),
                (SELECT count(*) FROM site.link_recommendations WHERE scope_signature=$1),
                (SELECT count(*) FROM pipeline.site_plan_commit_receipts_v1 WHERE scope_signature=$1)")
        .bind(&topic_signature).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(topic_counts,(2,2,1));
    let cluster:(String,String,Option<String>,String)=sqlx::query_as(
        "SELECT k.scope_signature,k.seed_keyword,k.visa_type,p.keyword_cluster_key
         FROM site.keyword_clusters k JOIN site.page_nodes p ON p.keyword_cluster_key=k.cluster_key
         WHERE k.cluster_key='ci-topic-warranty-care'")
        .fetch_one(&pg.pool).await.unwrap();
    assert_eq!(cluster,(topic_signature.clone(),"furniture care".into(),None,"ci-topic-warranty-care".into()));
    assert_eq!(sqlx::query_scalar::<_,i64>(
        "SELECT count(*) FROM site.keyword_clusters WHERE scope_signature=$1")
        .bind(&topic_signature).fetch_one(&pg.pool).await.unwrap(),1);
    assert!(sqlx::query(
        "UPDATE site.keyword_clusters SET scope_signature=$1 WHERE cluster_key='ci-topic-warranty-care'")
        .bind(&signature).execute(&pg.pool).await.is_err());
    assert!(sqlx::query(
        "INSERT INTO site.keyword_clusters(cluster_key,scope_signature,market,locale,seed_keyword,dominant_intent)
         VALUES('duplicate-topic-cluster',$1,'furniture','en-gb','furniture care','informational')")
        .bind(&topic_signature).execute(&pg.pool).await.is_err());
    let topic_identity:(String,String,String,Option<String>,i32)=sqlx::query_as(
        "SELECT subject_kind,site_key,topic_key,country_code,page_count FROM site.site_scopes WHERE scope_signature=$1")
        .bind(&topic_signature).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(topic_identity,("topic".into(),"furniture-shop".into(),"warranty".into(),None,2));
    let navigation_count:i64=sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items WHERE scope_signature=$1")
        .bind(&topic_signature).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(navigation_count,2);
    let unchanged_foreign: (i32,String,String,String) = sqlx::query_as(
        "SELECT s.page_count,s.status,i.label,t.navigation_tree_key
         FROM site.site_scopes s JOIN site.navigation_trees t ON t.scope_signature=s.scope_signature
         JOIN site.navigation_items i USING(navigation_tree_key)
         WHERE s.scope_signature=$1 AND i.navigation_item_key='ci-foreign-nav-item'",
    ).bind(&foreign_signature).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(unchanged_foreign,(1,"active".into(),"Foreign warranty".into(),
        format!("navigation_scope:{foreign_signature}")));
    let leaked:i64=sqlx::query_scalar(
        "SELECT count(*) FROM site.navigation_items i JOIN site.navigation_trees t USING(navigation_tree_key)
         WHERE t.scope_signature=$1 AND i.scope_signature IS DISTINCT FROM $1")
        .bind(&topic_signature).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(leaked,0);
    eprintln!("CI_TEMPORAL_PG_SITE_PLAN_COMMIT=PASS");
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=site_plan_commit");
    if matches!(acceptance, SitePlanAcceptance::Site) {
        Box::pin(verify_stage4_stored_snapshot_delivery(
            &pg.pool,&policy_start_pg,&schema_reader_pg,&schema_foreign_pg,
            &client,&routes,&author_bin,&build,&files.catalog,&files.history,tenant,
        )).await;
    }


    // The independently provisioned workspace and knowledge cases use the
    // same real planning setup (including a populated foreign site).
    let schema_v1=KnowledgeSchemaV1 {
        scope:schema_scope.clone(),schema_key:"warranty".into(),revision:1,
        entity_types:vec!["table".into()],units:Vec::new(),applicability_dimensions:Vec::new(),
        predicates:vec![PredicateSpecV1 {key:"material".into(),subject_type:"table".into(),
            value_type:KnowledgeValueTypeV1::Text,cardinality:CardinalityV1::Single,
            applicability_dimensions:Vec::new(),global_allowed:true}],
    };
    let native_bin=parent_bin.with_file_name("temporal_orchestrator_native_policy");
    let native_command_for=|run_id:Uuid| {
        let mut command=Command::new(&native_bin);
        command.env("ALEGRIA_ENABLE_SITE_ARCHITECT_DIRECT_PURE","true")
            .env("SITE_ARCHITECT_DIRECT_PURE_TENANT_ID",tenant)
            .env("SITE_ARCHITECT_DIRECT_PURE_REQUEST_ID",run_id.to_string())
            .env("SITE_ARCHITECT_NATIVE_MCP_SUBJECT","ci-native-principal")
            .env("SITE_ARCHITECT_NATIVE_POLICY_CONTEXT",topic.context_key())
            .env("SITE_ARCHITECT_NATIVE_POLICY_DATABASE_URL_FILE",&files.policy_dsn)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",&files.catalog)
            .env("TEMPORAL_URL",&temporal.temporal_url)
            .env("TEMPORAL_NAMESPACE",&temporal.namespace)
            .env_remove("DATABASE_URL");
        command
    };
    let key="ab".repeat(32);
    fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&files.native_key).unwrap().write_all(key.as_bytes()).unwrap();
    let issuer="https://ci-native-issuer.example.test";
    let resource="https://ci-native-mcp.example.test/mcp";

    if matches!(acceptance, SitePlanAcceptance::Workspace) {
        Box::pin(async {
            use operation_protocol::signed_native_mcp_v1::NativeMcpAction;
            use serde_json::{json,Value};
            use std::{io::BufRead,process::Stdio};

                use truth_domain::authored_source::{
                    AuthoredSourceImportV1, AuthoredSourceOriginV1, AuthoredSourceReceiptV1,
                    DeclaredMaterialPermissionV1,
                };
                use truth_domain::source_catalog::{
                    SourceCatalogReadV1, SourceCatalogSelectionV1, SourceCatalogReadResultV1,
                };
                let mut workspace_http=ChildGuard {child:native_command_for(Uuid::new_v4())
                    .arg("--serve-native-mcp")
                    .env("SITE_ARCHITECT_NATIVE_POLICY_CONTEXT",workspace)
                    .env("ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP","true")
                    .env("SITE_ARCHITECT_NATIVE_MCP_ISSUER",issuer)
                    .env("SITE_ARCHITECT_NATIVE_MCP_RESOURCE",resource)
                    .env("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE",&files.native_key)
                    .env("SITE_ARCHITECT_NATIVE_MCP_BIND","127.0.0.1:0")
                    .stdout(Stdio::piped()).spawn().unwrap()};
                let stdout=workspace_http.child.stdout.take().unwrap();
                let line=timeout(Duration::from_secs(10),tokio::task::spawn_blocking(move || {
                    let mut line=String::new();
                    std::io::BufReader::new(stdout).read_line(&mut line).unwrap();
                    line
                })).await.unwrap().unwrap();
                let address:std::net::SocketAddr=line.trim_end()
                    .strip_prefix("NATIVE_MCP_LISTENING=").unwrap().parse().unwrap();
                assert!(address.ip().is_loopback());

                use editorial_core::astro_snapshot::AstroSiteSnapshotV1;
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=planning");
                let (scope,material,step,first_signature)=Box::pin(async {
                let site=SiteProjectV1 {site_key:"ci-native-travel".into(),revision:1,
                    title:"Travel guide".into(),purpose:"Independent city guides".into(),
                    locales:vec!["en".into(),"pl".into()]};
                let subject_topic=SiteTopicV1 {site_key:site.site_key.clone(),topic_key:"cities".into(),
                    revision:1,title:"Cities".into(),purpose:"City guide sources".into()};
                let scope=KnowledgeScopeV1 {tenant_id:tenant.into(),site_key:site.site_key.clone(),
                    topic_key:subject_topic.topic_key.clone()};
                let mut schema=schema_v1.clone();
                schema.scope=scope.clone();
                schema.schema_key="cities".into();
                schema.entity_types=vec!["city".into()];
                schema.predicates[0].key="name".into();
                schema.predicates[0].subject_type="city".into();
                let material=AuthoredSourceImportV1 {
                    scope:scope.clone(),origin:AuthoredSourceOriginV1::SuppliedDocument,
                    origin_reference:"workspace-city-guide".into(),
                    permission:DeclaredMaterialPermissionV1::InternalResearch,
                    observed_at_utc_seconds:123,text:"The example guide contains a city name.".into(),
                };
                let project_input=SiteProjectCommitV1 {tenant_id:tenant.into(),expected_revision:0,project:site.clone()};
                let topic_input=SiteTopicCommitV1 {tenant_id:tenant.into(),expected_revision:0,topic:subject_topic};
                let schema_input=KnowledgeSchemaCommitRequestV1 {expected_revision:0,schema:schema.clone()};
                let read_input=KnowledgeSchemaReadRequestV1 {scope:scope.clone(),schema_key:schema.schema_key.clone(),
                    version:KnowledgeSchemaVersionV1::Current};
                let dag_id=Uuid::new_v4().to_string();
                let step=|id:&str,operation:operation_protocol::OperationRef,input:Value,after:Vec<&str>| {
                    json!({"id":id,"operation":operation,"inputs":{"input":{"kind":"literal","value":input}},"after":after})
                };
                let payload=json!({"steps":[
                    step("site",CommitSiteProject::contract().reference,json!(project_input),vec![]),
                    step("topic",CommitSiteTopic::contract().reference,json!(topic_input),vec!["site"]),
                    step("schema",CommitKnowledgeSchema::contract().reference,json!(schema_input),vec!["topic"]),
                    step("source",ImportAuthoredSource::contract().reference,json!(&material),vec!["topic"]),
                    step("read",ReadKnowledgeSchema::contract().reference,json!(read_input),vec!["schema"])
                ]});
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::ExecuteDag,&dag_id,payload).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&dag_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                assert_eq!(receipt.order.len(),5);
                let actual:KnowledgeSchemaReadResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"produced:read:output".into()].payload).unwrap();
                assert_eq!(actual,KnowledgeSchemaReadResultV1::Found {schema});
                let actual:AuthoredSourceReceiptV1=serde_json::from_slice(
                    &receipt.artifacts[&"produced:source:output".into()].payload).unwrap();
                assert_eq!(actual.source,material.summary());
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&dag_id,json!({})).await;
                assert_eq!(observed["status"],"observed");
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());

                // A fresh site/topic has an observable empty planning
                // inventory without a DBA-created planning scope.
                let empty_scope=PlanningScopeV1::Topic(planning_contracts::TopicPlanningScopeV1 {
                    market:"global".into(),locale:"en".into(),
                    site_key:scope.site_key.clone(),topic_key:scope.topic_key.clone(),
                    raw_scope_tuple:None,scope_signature:None,
                });
                let plan_request=SitePlanReadV1 {tenant_id:tenant.into(),scope:empty_scope.clone()};
                let empty_plan_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&empty_plan_id,
                    json!({"operation":ReadSitePlan::contract().reference,"input":plan_request})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&empty_plan_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let empty:SiteSnapshotV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(empty.scope.signature().unwrap(),empty_scope.signature().unwrap());
                assert!(empty.tree.page_nodes.is_empty() && empty.tree.page_blueprints.is_empty()
                    && empty.tree.keyword_clusters.is_empty() && empty.tree.cannibalization_conflicts.is_empty()
                    && empty.links.links.is_empty() && empty.published_page_keys.is_empty());
                let count:i64=sqlx::query_scalar("SELECT count(*) FROM site.site_scopes WHERE scope_signature=$1")
                    .bind(empty_scope.signature().unwrap()).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(count,0,"read must not provision a planning scope");
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&empty_plan_id,json!({})).await;
                assert_eq!(observed["status"],"observed");
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                // Same tenant, different site and no workspace ownership:
                // the admitted plan read must refuse before returning data.
                let foreign_read=SitePlanReadV1 {tenant_id:tenant.into(),scope:topic_scope.clone()};
                let denied_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&denied_id,
                    json!({"operation":ReadSitePlan::contract().reference,"input":foreign_read})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&denied_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&denied_id,
                    json!({"view":"diagnostics"})).await;
                assert_eq!(observed["status"],"observed","{observed}");
                let failures=observed["result"]["failure_observations"].as_array().unwrap();
                assert_eq!(failures.len(),1,"{observed}");
                assert_eq!(failures[0]["operation"],json!(ReadSitePlan::contract().reference));
                assert_eq!(failures[0]["phase"],"execution");
                assert_eq!(failures[0]["diagnostic"]["code"],"knowledge.schema.admission_denied");
                assert!(failures[0]["diagnostic"]["item_index"].is_null());
                gate_a_pg_evidence(&ReadSitePlan::contract().reference,"signed_get_run_typed_refusal");
                eprintln!("CI_NATIVE_EMPTY_SITE_PLAN=PASS owned_empty no_provision foreign_topic_denied exact_history");

                // Author a first real plan using the observed empty snapshot.
                // No DBA scope provisioning or request-specific grant.
                let first_signature=empty_scope.signature().unwrap();
                let mut first_tree=empty.tree.clone();
                first_tree.page_nodes=[
                    ("ci-travel-cities","cities","/en/ci-native-travel/cities/","","hub_page",1,"topic_silo"),
                    ("ci-travel-paris","paris","/en/ci-native-travel/cities/paris/","ci-travel-cities","detail_page",2,"topic_leaf"),
                ].into_iter().map(|(key,slug,path,parent,kind,depth,family)| PlannedPageV1 {
                    page_node_key:key.into(),scope_signature:first_signature.clone(),
                    keyword_cluster_key:String::new(),blueprint_key:String::new(),
                    page_type_key:kind.into(),dominant_intent:"informational".into(),
                    canonical_slug:slug.into(),canonical_url_path:path.into(),
                    lifecycle_state:"planned".into(),parent_page_node_key:parent.into(),
                    hierarchy_depth:depth,menu_group:"topic:cities".into(),
                    breadcrumb_policy:"path_segments".into(),canonical_url_family:family.into(),
                }).collect();
                let first_changes=ReconcileSite::evaluate(&SiteReconcileInputV1 {
                    tree:first_tree,links:LinkPlanOutputV1 {links:Vec::new()},current:empty,
                }).unwrap();
                // Failure after initial scope creation must roll back
                // the scope, canonical rows, navigation and staged receipt.
                sqlx::raw_sql("ALTER TABLE system.sync_outbox ADD CONSTRAINT ci_first_plan_fault
                    CHECK(aggregate_type<>'link_recommendation') NOT VALID")
                    .execute(&pg.pool).await.unwrap();
                let fault_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&fault_id,
                    json!({"operation":CommitSitePlan::contract().reference,"input":&first_changes})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&fault_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let residue:(i64,i64,i64,i64)=sqlx::query_as(
                    "SELECT (SELECT count(*) FROM site.site_scopes WHERE scope_signature=$1),
                        (SELECT count(*) FROM site.page_nodes WHERE scope_signature=$1),
                        (SELECT count(*) FROM pipeline.site_plan_commit_receipts_v1 WHERE run_id=$2),
                        (SELECT count(*) FROM system.sync_outbox WHERE run_id=$3)")
                    .bind(&first_signature).bind(Uuid::parse_str(&fault_id).unwrap()).bind(&fault_id)
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(residue,(0,0,0,0));
                sqlx::raw_sql("ALTER TABLE system.sync_outbox DROP CONSTRAINT ci_first_plan_fault")
                    .execute(&pg.pool).await.unwrap();
                eprintln!("CI_NATIVE_FIRST_SITE_PLAN_ATOMIC=PASS no_scope_page_receipt_outbox_after_failure");
                let first_id=Uuid::new_v4().to_string();
                let first_commit=json!({"operation":CommitSitePlan::contract().reference,"input":first_changes});
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&first_id,first_commit).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&first_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let saved:SitePlanReceiptV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!((saved.page_count,saved.link_count),(2,2));
                assert_eq!(saved.scope_signature,first_signature);
                let actual:(String,String,i32,i64,i64)=sqlx::query_as(
                    "SELECT s.context_key,r.context_key,s.page_count,
                     (SELECT count(*) FROM site.navigation_items i WHERE i.scope_signature=s.scope_signature),
                     (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 g WHERE g.run_id=r.run_id)
                     FROM site.site_scopes s JOIN pipeline.site_plan_commit_receipts_v1 r USING(scope_signature)
                     WHERE r.run_id=$1")
                    .bind(Uuid::parse_str(&first_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(actual,("topic|ci-native-travel|cities".into(),"topic|ci-native-travel|cities".into(),2,2,0));
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&first_id,json!({})).await;
                assert_eq!(observed["status"],"observed");
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                let read_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&read_id,
                    json!({"operation":ReadSitePlan::contract().reference,
                        "input":SitePlanReadV1 {tenant_id:tenant.into(),scope:empty_scope.clone()}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&read_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let actual:SiteSnapshotV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(actual.tree.page_nodes.len(),2);
                assert!(actual.tree.page_nodes.iter().any(|page|
                    page.page_node_key=="ci-travel-paris" && page.parent_page_node_key=="ci-travel-cities"));
                assert_eq!(actual.links.links.len(),2);
                eprintln!("CI_NATIVE_FIRST_SITE_PLAN=PASS workspace scope pages navigation links exact_receipt no_grant independent_read");

                // One signed native command: read actual state, author a
                // new branch and move an existing page, then atomically save.
                // Neither snapshot nor computed change set is supplied by caller.
                let edits=SitePlanEditsV1 {
                    pages:vec![
                        PageEditV1::Create {
                            key:"destinations".into(),
                            url_path:"/en/ci-native-travel/destinations/".into(),
                            parent:None,kind:AuthoredPageKindV1::Section,
                            intent:AuthoredIntentV1::Informational,menu_group:"destinations".into(),
                        },
                        PageEditV1::Move {
                            page:PageReferenceV1::Url {path:"/en/ci-native-travel/cities/paris/".into()},
                            url_path:"/en/ci-native-travel/destinations/paris/".into(),
                            parent:Some(PageReferenceV1::Authored {key:"destinations".into()}),
                            menu_group:"destinations".into(),
                        },
                    ],
                    links:Vec::new(),
                };
                let authored_id=Uuid::new_v4().to_string();
                let payload=json!({"steps":[
                    step("read",ReadSitePlan::contract().reference,
                        json!(SitePlanReadV1 {tenant_id:tenant.into(),scope:empty_scope.clone()}),vec![]),
                    {"id":"author","operation":AuthorSitePlan::contract().reference,
                        "inputs":{"current":{"kind":"produced","step":"read","port":"output"},
                            "edits":{"kind":"literal","value":edits}},"after":[]},
                    {"id":"save","operation":CommitSitePlan::contract().reference,
                        "inputs":{"changes":{"kind":"produced","step":"author","port":"changes"}},"after":[]}
                ]});
                // The exact same recipe is inspectable before execution.
                // Structural validation cannot write a business run or start a child.
                let preview_id=Uuid::new_v4().to_string();
                let preview=signed_call(&pg.pool,address,&key,NativeMcpAction::Validate,&preview_id,payload.clone()).await;
                assert_eq!(preview["status"],"structurally_valid","{preview}");
                let plan=&preview["result"];
                assert_eq!(plan["execution_started"],false);
                assert_eq!(plan["owner_validation"],"not_performed");
                assert_eq!(plan["step_count"],3);
                let steps=plan["planned_steps"].as_array().unwrap();
                assert_eq!(steps.len(),3);
                let find_step=|id:&str| steps.iter().find(|step|step["node"]["instance"]==id).unwrap();
                let read=find_step("read");
                let author=find_step("author");
                let save=find_step("save");
                assert_eq!(read["owner"],"postgres_store");
                assert_eq!(author["owner"],"seo_steps");
                assert_eq!(author["idempotency"],"pure");
                assert_eq!(author["node"]["inputs"]["current"]["source"],"produced");
                assert_eq!(author["node"]["inputs"]["current"]["producer"],"read");
                assert_eq!(author["input_schemas"]["current"],read["output_schemas"]["output"]);
                assert_eq!(save["owner"],serde_json::to_value(CommitSitePlan::contract().owner).unwrap());
                assert_eq!(save["node"]["inputs"]["changes"]["producer"],"author");
                assert_eq!(save["input_schemas"]["changes"],author["output_schemas"]["changes"]);
                assert_eq!(save["node"]["permitted_effects"],serde_json::to_value(CommitSitePlan::contract().effects).unwrap());
                let preview_rows:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.operation_dag_business_runs_v1 WHERE run_id=$1")
                    .bind(Uuid::parse_str(&preview_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(preview_rows,0);
                assert!(plan.get("admitted").is_none());
                eprintln!("CI_NATIVE_PLAN_EXPLANATION=PASS actual_compiled_nodes owners typed_bindings effects no_business_run");
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::ExecuteDag,&authored_id,payload).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&authored_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                assert_eq!(receipt.order.len(),3);
                let saved:SitePlanReceiptV1=serde_json::from_slice(
                    &receipt.artifacts[&"produced:save:receipt".into()].payload).unwrap();
                assert_eq!(saved.page_count,3);
                let authored_run=Uuid::parse_str(&authored_id).unwrap();
                let proof_count:i64=sqlx::query_scalar(
                    "SELECT count(*) FROM pipeline.site_architect_produced_inputs_v1
                     WHERE run_id=$1 AND instance='save' AND port='changes'")
                    .bind(authored_run).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(proof_count,1);
                let stored:(String,String,i32)=sqlx::query_as(
                    "SELECT child.canonical_url_path,parent.canonical_url_path,child.hierarchy_depth
                     FROM site.page_nodes child JOIN site.page_nodes parent
                     ON child.parent_page_node_key=parent.page_node_key
                     WHERE child.page_node_key='ci-travel-paris' AND child.scope_signature=$1")
                    .bind(&first_signature).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(stored,("/en/ci-native-travel/destinations/paris/".into(),
                    "/en/ci-native-travel/destinations/".into(),2));
                let navigation:i64=sqlx::query_scalar(
                    "SELECT count(*) FROM site.navigation_items WHERE scope_signature=$1")
                    .bind(&first_signature).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(navigation,3);
                let obsolete:i64=sqlx::query_scalar(
                    "SELECT count(*) FROM site.link_recommendations WHERE scope_signature=$1
                     AND ((source_page_key='ci-travel-paris' AND target_page_key='ci-travel-cities')
                       OR (target_page_key='ci-travel-paris' AND source_page_key='ci-travel-cities'))
                     AND status='expired'")
                    .bind(&first_signature).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(obsolete,2);
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&authored_id,json!({})).await;
                assert_eq!(observed["status"],"observed");
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                eprintln!("CI_NATIVE_AUTHOR_PLAN=PASS signed_dag produced_snapshot produced_changes stable_page url_selector move navigation expired_links exact_history");
                (scope,material,step,first_signature)
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=planning");
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=design_and_media");
                let (versions,library,rendition,variant_bytes,dag_id,media_site)=Box::pin(async {
                // A design belongs to the site, not a topic or one page.
                // All reads and writes use independent native Start/History.
                let design_scope=json!({"tenant_id":tenant,"site_key":"ci-native-travel"});
                let block_style=json!({"typography":"body","padding":"space","gap":"space",
                    "radius":"none","width":"full","alignment":"start"});
                let mut components=serde_json::Map::new();
                for kind in ["heading","text","list","table","media","cards","faq","quote","chart","call_to_action"] {
                    components.insert(kind.into(),block_style.clone());
                }
                let mut design=json!({
                    "colors":{"ink":{"red":0,"green":0,"blue":0},"paper":{"red":255,"green":255,"blue":255}},
                    "fonts":{"body":{"kind":"system","family":"sans_serif"}},
                    "spacing_px":{"space":16},"radius_px":{"none":0},
                    "typography":{"body":{"font":"body","size_px":16,"weight":400,"line_height_percent":150,
                        "foreground":"ink","background":"paper"}},
                    "grid":[{"key":"base","min_width_px":0,"columns":1,"max_content_width_px":720,"gutter":"space","gap":"space"}],
                    "components":components,"templates":{"default":{"body_typography":"body","header":true,
                        "navigation":true,"footer":true,"components":{}}},"default_template":"default"
                });
                let design_write=json!({"id":"design.site_spec.commit","revision":1});
                let design_read=json!({"id":"design.site_spec.read","revision":1});
                let design_history=json!({"id":"design.site_spec.history","revision":1});
                let mut versions=Vec::new();
                for revision in 1..=2 {
                    if revision==2 { design["spacing_px"]["space"]=json!(24); }
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":design_write,"input":{"scope":design_scope,"expected_revision":revision-1,
                        "reason":"Authored design","design":design}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let actual:SiteDesignRevisionV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(actual.summary.revision,revision);
                    assert_eq!(serde_json::to_value(&actual.design).unwrap(),design);
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&id,json!({})).await;
                    assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                    if revision==1 {
                        Box::pin(verify_signed_knowledge_owner_replays(&client,
                            operation_dag_parent_workflow_id_v2(&id),
                            &serde_json::from_value(design_write.clone()).unwrap(),&worker_bin,&files.history)).await;
                    }
                    versions.push(actual);
                }
                for (selection,expected) in [(Some(1u64),&versions[0]),(None,&versions[1])] {
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":design_read,"input":{"scope":design_scope,"revision":selection}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let actual:SiteDesignStateV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(actual.latest_revision,Some(2));
                    assert_eq!(actual.selected.as_ref(),Some(expected));
                }
                let mut cursor=None;
                for revision in [2u64,1] {
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":design_history,"input":{"scope":design_scope,"before_revision":cursor,"limit":1}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let actual:SiteDesignHistoryPageV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(actual.entries,vec![versions[(revision-1) as usize].summary.clone()]);
                    cursor=actual.next_before_revision;
                    assert_eq!(cursor,if revision==2 {Some(2)} else {None});
                }
                let stale_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&stale_id,
                    json!({"operation":design_write,"input":{"scope":design_scope,"expected_revision":1,
                    "reason":"Stale design","design":design}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&stale_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&stale_id,json!({})).await;
                assert_eq!(observed["result"]["failure_observations"][0]["diagnostic"]["code"],
                    "design.site_spec.revision_conflict","{observed}");
                assert_eq!(observed["result"]["failure_observations"][0]["operation"],design_write);
                gate_a_pg_evidence(&serde_json::from_value(design_write.clone()).unwrap(),"signed_get_run_typed_refusal");
                let count:i64=sqlx::query_scalar("SELECT count(*) FROM site.site_design_revisions_v1 WHERE site_context='site|ci-native-travel'")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(count,2);
                eprintln!("CI_NATIVE_SITE_DESIGN=PASS exact_revisions independent_reads bounded_history stale_denied");

                // No fabricated publication receipt. An empty catalogue is an
                // observed state, while an unconfirmed file must fail closed.
                let media_site=json!({"tenant_id":tenant,"site_key":"ci-native-travel"});
                let media_read=json!({"id":"media.library.read","revision":1});
                let media_list=json!({"id":"media.library.list","revision":1});
                let media_write=json!({"id":"media.library.commit","revision":1});
                let media_read_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&media_read_id,
                    json!({"operation":media_read,"input":{"site":media_site,"asset_key":"unregistered","revision":null}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&media_read_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let state:MediaLibraryStateV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert!(state.latest_revision.is_none() && state.selected.is_none());
                for selection in [json!({"kind":"current","query":"unregistered","after":null}),
                    json!({"kind":"history","asset_key":"unregistered","before_revision":null})] {
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":media_list,"input":{"site":media_site,"selection":selection,"limit":10}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let result:MediaLibraryPageV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                    assert!(result.entries.is_empty() && result.next.is_none());
                }
                let media_missing_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&media_missing_id,
                    json!({"operation":media_write,"input":{"site":media_site,"asset_key":"unregistered",
                        "expected_revision":0,"title":"Missing asset","source":"Test","reason":"Test rejection",
                        "rights":{"kind":"unknown","reason":"No rights asserted"},
                        "original":{"run_id":Uuid::new_v4().to_string(),"dispatch_key":"a".repeat(64)},"variants":{}}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&media_missing_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&media_missing_id,json!({})).await;
                assert_eq!(observed["result"]["failure_observations"][0]["diagnostic"]["code"],
                    "media.library.invalid_materialization_reference","{observed}");
                assert_eq!(observed["result"]["failure_observations"][0]["operation"],media_write);
                gate_a_pg_evidence(&serde_json::from_value(media_write.clone()).unwrap(),"signed_get_run_typed_refusal");
                let rows:i64=sqlx::query_scalar("SELECT count(*) FROM site.media_library_revisions_v1 WHERE site_context='site|ci-native-travel'")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(rows,0);
                eprintln!("CI_NATIVE_MEDIA_LIBRARY_EMPTY_AND_DENIAL=PASS current history missing_materialization no_revision");
                let usage_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&usage_id,
                    json!({"operation":{"id":"media.library.usage","revision":1},
                        "input":{"site":media_site,"asset_key":"unregistered","asset_revision":null,"after":null,"limit":10}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&usage_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let usage:MediaUsagePageV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert!(usage.entries.is_empty() && usage.next.is_none());
                eprintln!("CI_NATIVE_MEDIA_USAGE_EMPTY=PASS independent_read");
                let mut missing_font=design.clone();
                missing_font["fonts"]["body"]=json!({"kind":"asset","storage_key":"unregistered/font.woff2",
                    "content_hash":"a".repeat(64),"family":"sans_serif"});
                let denied_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&denied_id,
                    json!({"operation":design_write,"input":{"scope":design_scope,"expected_revision":2,
                        "reason":"Unregistered font","design":missing_font}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&denied_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&denied_id,json!({})).await;
                assert_eq!(observed["result"]["failure_observations"][0]["diagnostic"]["code"],
                    "design.site_spec.media_not_admitted","{observed}");
                assert_eq!(observed["result"]["failure_observations"][0]["operation"],design_write);
                gate_a_pg_evidence(&serde_json::from_value(design_write.clone()).unwrap(),"signed_get_run_typed_refusal");
                let revisions:i64=sqlx::query_scalar("SELECT count(*) FROM site.site_design_revisions_v1 WHERE site_context='site|ci-native-travel'")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(revisions,2);
                eprintln!("CI_NATIVE_DESIGN_MEDIA_DENIAL=PASS unregistered_font no_revision");

                // Real PNG through the same installed workspace policy. No
                // legacy request grant, fabricated receipt or public effect.
                use editorial_core::media_asset::{MediaInspectionV1,MediaManifestV1,MediaFormatV1,MediaDimensionsV1};
                let png=vec![137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,2,0,0,0,144,119,83,222,0,0,0,12,73,68,65,84,120,156,99,96,96,96,0,0,0,4,0,1,246,23,56,85,0,0,0,0,73,69,78,68,174,66,96,130];
                let png_hash=owner_content_hash(&png);
                let inspect_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&inspect_id,
                    json!({"operation":{"id":"media.asset.inspect","revision":2},"input":{"site":media_site,
                        "source":{"content_hash":png_hash,"byte_length":png.len(),"content":{"kind":"inline","bytes":png}}}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&inspect_id));
                let completion=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                if let Err(error)=&completion {
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&inspect_id,json!({})).await;
                    let attempts:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_owner_attempts_v1 WHERE run_id=$1")
                        .bind(Uuid::parse_str(&inspect_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                    panic!("Native private media inspect failed: {error:?}; attempts={attempts}; observation={observed}");
                }
                let completed=completion.unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let inspection:MediaInspectionV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(inspection.format,MediaFormatV1::Png);
                assert_eq!(inspection.content_hash,png_hash);
                assert_eq!(inspection.dimensions,Some(MediaDimensionsV1{width:1,height:1}));
                assert!(!files.media_root.join("media-assets-v1").exists());
                Box::pin(verify_publication_owner_history(&client,&inspect_id,"media.asset.inspect",2,PublicationHistoryOutcome::Success,
                    &publishing_bin,&files.history)).await;

                let site_context="site|ci-native-travel";
                let inbox=files.media_root.join("media-inbox-v1");
                let tenant_dir=inbox.join(owner_content_hash(tenant.as_bytes()));
                let context_dir=tenant_dir.join(owner_content_hash(site_context.as_bytes()));
                for directory in [&inbox,&tenant_dir,&context_dir] {
                    fs::DirBuilder::new().mode(0o700).create(directory).unwrap();
                }
                fs::OpenOptions::new().write(true).create_new(true).mode(0o600)
                    .open(context_dir.join(format!("{png_hash}.source"))).unwrap().write_all(&png).unwrap();
                let physical_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&physical_id,
                    json!({"operation":{"id":"media.asset.materialize","revision":2},"input":{"site":media_site,
                        "source":{"content_hash":png_hash,"byte_length":png.len(),"content":{"kind":"staged"}}}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&physical_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let manifest:MediaManifestV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(manifest.inspection,inspection);
                assert_eq!(fs::read(files.media_root.join(&manifest.storage_key)).unwrap(),png);
                let single_dispatch=receipt.produced_evidence[&"result".into()].dispatch_execution_key.clone();
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&physical_id,json!({})).await;
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                let physical_run=Uuid::parse_str(&physical_id).unwrap();
                let counts:(i64,i64,i64)=sqlx::query_as(
                    "SELECT (SELECT count(*) FROM pipeline.publishing_owner_results_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                    .bind(physical_run).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(counts,(1,0,0));
                assert!(!files.media_root.join("public").exists());
                Box::pin(verify_publication_owner_history(&client,&physical_id,"media.asset.materialize",2,PublicationHistoryOutcome::Success,
                    &publishing_bin,&files.history)).await;

                // Two exact physical nodes, even with identical inputs,
                // must get distinct dispatch receipts within one parent.
                let dag_id=Uuid::new_v4().to_string();
                let input=json!({"site":media_site,"source":{"content_hash":png_hash,
                    "byte_length":png.len(),"content":{"kind":"staged"}}});
                let operation=editorial_core::media_asset::MaterializeMediaAsset::contract().reference;
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::ExecuteDag,&dag_id,
                    json!({"steps":[step("first",operation.clone(),input.clone(),vec![]),
                        step("second",operation,input,vec![])]})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&dag_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                assert_eq!(receipt.order.len(),2);
                for instance in ["first","second"] {
                    let artifact=format!("produced:{instance}:output");
                    let actual:MediaManifestV1=serde_json::from_slice(
                        &receipt.artifacts[&artifact.as_str().into()].payload).unwrap();
                    assert_eq!(actual,manifest);
                }
                let first_dispatch=&receipt.produced_evidence[&"produced:first:output".into()].dispatch_execution_key;
                let dispatch=receipt.produced_evidence[&"produced:second:output".into()].dispatch_execution_key.clone();
                assert_ne!(first_dispatch,&dispatch);
                assert_ne!(single_dispatch,dispatch);
                let rows:Vec<(String,String)>=sqlx::query_as(
                    "SELECT a.instance,r.dispatch_key FROM pipeline.publishing_owner_attempts_v1 a
                     JOIN pipeline.publishing_owner_results_v1 r USING(run_id,dispatch_key)
                     WHERE a.run_id=$1 ORDER BY a.instance")
                    .bind(Uuid::parse_str(&dag_id).unwrap()).fetch_all(&pg.pool).await.unwrap();
                assert_eq!(rows,vec![("first".into(),first_dispatch.clone()),("second".into(),dispatch.clone())]);
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&dag_id,json!({})).await;
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                let original_reference=observed["result"]["dispatch_references"]["second"].clone();
                assert_eq!(original_reference,json!({"run_id":dag_id,"dispatch_key":dispatch}));
                assert_eq!(observed["result"]["dispatch_references"]["first"],
                    json!({"run_id":dag_id,"dispatch_key":first_dispatch}));
                assert_eq!(observed["result"]["owner_receipt_independently_verified"],false);
                assert_eq!(fs::read(files.media_root.join(&manifest.storage_key)).unwrap(),png);
                eprintln!("CI_NATIVE_MEDIA_MULTI_DISPATCH=PASS two_nodes exact_receipts immutable_bytes");

                let denied_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&denied_id,
                    json!({"operation":{"id":"media.asset.materialize","revision":2},"input":{
                        "site":{"tenant_id":tenant,"site_key":"furniture-shop"},
                        "source":{"content_hash":png_hash,"byte_length":png.len(),"content":{"kind":"inline","bytes":png}}}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&denied_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let denied_count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_owner_attempts_v1 WHERE run_id=$1")
                    .bind(Uuid::parse_str(&denied_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(denied_count,0);
                assert!(!files.media_root.join("media-assets-v1").join(owner_content_hash(tenant.as_bytes()))
                    .join(owner_content_hash(b"site|furniture-shop")).exists());
                eprintln!("CI_TEMPORAL_MEDIA_INSPECT=PASS");
                eprintln!("CI_TEMPORAL_MEDIA_MATERIALIZE=PASS");
                eprintln!("CI_TEMPORAL_MEDIA_UNGRANTED_WRITE_DENIED=PASS");

                // Materialize a real supplied PDF under the same installed
                // site policy, then import it through the knowledge owner.
                // Neither the caller nor the fixture invents an owner receipt.
                let pdf=include_bytes!("../../../acquisition/tests/fixtures/two_text_pages.pdf");
                let pdf_hash=owner_content_hash(pdf);
                let pdf_run=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&pdf_run,
                    json!({"operation":{"id":"media.asset.materialize","revision":2},"input":{
                        "site":media_site,"source":{"content_hash":pdf_hash,"byte_length":pdf.len(),
                            "content":{"kind":"inline","bytes":pdf.as_slice()}}}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&pdf_run));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let pdf_receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&pdf_receipt)).await;
                let pdf_manifest:MediaManifestV1=serde_json::from_slice(&pdf_receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(pdf_manifest.inspection.format,MediaFormatV1::Pdf);
                assert_eq!(pdf_manifest.inspection.content_hash,pdf_hash);
                let pdf_path=files.media_root.join(&pdf_manifest.storage_key);
                assert_eq!(fs::read(&pdf_path).unwrap(),pdf);
                let pdf_dispatch=pdf_receipt.produced_evidence[&"result".into()].dispatch_execution_key.clone();
                let pdf_ref=json!({"run_id":pdf_run,"dispatch_key":pdf_dispatch});
                let pdf_scope=json!({"tenant_id":tenant,"site_key":"ci-native-travel","topic_key":"cities"});
                let pdf_input=json!({"scope":pdf_scope,"original":pdf_ref,
                    "permission":"internal_research","observed_at_utc_seconds":1797177600_u64});
                let pdf_op=json!({"id":"evidence.supplied_pdf.import","revision":1});
                let import_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&import_id,
                    json!({"operation":pdf_op,"input":pdf_input})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&import_id));
                let completion=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                if let Err(error)=&completion {
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&import_id,json!({})).await;
                    panic!("Native supplied PDF import failed: {error:?}; observation={observed}");
                }
                let imported:OperationDagReceiptV1=completion.unwrap().to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&imported)).await;
                let source:truth_domain::authored_source::AuthoredSourceReceiptV1=serde_json::from_slice(
                    &imported.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(source.source.origin,truth_domain::authored_source::AuthoredSourceOriginV1::SuppliedDocument);
                assert_eq!(source.source.origin_reference,format!("media-pdf:{pdf_run}:{pdf_dispatch}:{pdf_hash}"));
                let read_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&read_id,
                    json!({"operation":{"id":"evidence.sources.read","revision":1},"input":{"scope":pdf_scope,
                        "selection":{"kind":"list_sections","snapshot":{"source_key":format!("authored:{}",source.source.source_key),
                            "snapshot_ref":source.source.snapshot_key},"offset":0,"limit":16}}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&read_id));
                let read=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let read_receipt:OperationDagReceiptV1=read.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&read_receipt)).await;
                let result:serde_json::Value=serde_json::from_slice(&read_receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(result["kind"],"sections");
                let sections=result["sections"].as_array().unwrap();
                assert_eq!(sections.len(),source.source.section_count);
                assert!(result["next_offset"].is_null());
                let mut text=String::new();
                for section in sections {
                    let section_read_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&section_read_id,
                        json!({"operation":{"id":"evidence.sources.read","revision":1},"input":{"scope":pdf_scope,
                            "selection":{"kind":"exact_section","reference":section["source"]}}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&section_read_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let found:serde_json::Value=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(found["kind"],"found");
                    assert_eq!(found["section"]["source"],section["source"]);
                    assert_eq!(found["section_content_hash"],section["text_hash"]);
                    let fragment=found["section"]["text"].as_str().unwrap();
                    assert_eq!(owner_content_hash(fragment.as_bytes()),section["text_hash"].as_str().unwrap());
                    text.push_str(fragment);
                }
                for expected in ["PDF page 1","PDF page 2","EUR 25","15 days"] {
                    assert!(text.contains(expected),"missing {expected}: {text}");
                }
                let mut missing=pdf_input.clone();
                missing["original"]["dispatch_key"]=json!("f".repeat(64));
                let mut wrong_format=pdf_input.clone();
                wrong_format["original"]=json!({"run_id":physical_id,"dispatch_key":single_dispatch});
                let mut corrupted=pdf.to_vec();
                *corrupted.last_mut().unwrap()^=1;
                fs::write(&pdf_path,&corrupted).unwrap();
                for refused in [missing,wrong_format,pdf_input.clone()] {
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":pdf_op,"input":refused})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&id));
                    assert!(timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                    let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.authored_source_receipts_v1 WHERE run_id=$1")
                        .bind(Uuid::parse_str(&id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                    assert_eq!(count,0);
                }
                fs::write(&pdf_path,pdf).unwrap();
                let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.authored_source_receipts_v1 WHERE run_id=$1")
                    .bind(Uuid::parse_str(&import_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(count,1);
                verify_signed_knowledge_owner_replays(&client,operation_dag_parent_workflow_id_v2(&import_id),
                    &ImportSuppliedPdf::contract().reference,&worker_bin,&files.history).await;
                eprintln!("CI_NATIVE_SUPPLIED_PDF_IMPORT=PASS materialization native_registration catalog_read missing_receipt wrong_format tamper_denied");

                // Real Office packages through the same media and Knowledge
                // owners. Positive materialization, import and exact readback;
                // wrong format and changed original must not write evidence.
                let office_cases:[(&str,&[u8],&str,&str);2]=[
                    ("docx",include_bytes!("../../../source_office/tests/fixtures/supplied.docx"),
                        "DOCX main body","Kitchen & furniture"),
                    ("xlsx",include_bytes!("../../../source_office/tests/fixtures/supplied.xlsx"),
                        "XLSX sheet Costs","B1 [formula, not evaluated]: 10+15 [cached value]: 25"),
                ];
                for (format,bytes,heading,expected_text) in office_cases {
                    let hash=owner_content_hash(bytes);
                    let material_run=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&material_run,
                        json!({"operation":{"id":"media.asset.materialize","revision":2},"input":{
                            "site":media_site,"source":{"content_hash":hash,"byte_length":bytes.len(),
                                "content":{"kind":"inline","bytes":bytes}}}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&material_run));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let material_receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&material_receipt)).await;
                    let original:MediaManifestV1=serde_json::from_slice(
                        &material_receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(original.inspection.format,MediaFormatV1::Unknown);
                    assert_eq!(original.inspection.content_hash,hash);
                    let original_path=files.media_root.join(&original.storage_key);
                    assert_eq!(fs::read(&original_path).unwrap(),bytes);
                    let dispatch=material_receipt.produced_evidence[&"result".into()].dispatch_execution_key.clone();
                    let input=json!({"scope":pdf_scope,"original":{"run_id":material_run,"dispatch_key":dispatch},
                        "format":format,"permission":"internal_research","observed_at_utc_seconds":1797177601_u64});
                    let operation=ImportSuppliedOffice::contract().reference;
                    let import_run=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&import_run,
                        json!({"operation":operation,"input":input})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&import_run));
                    let completion=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                    if let Err(error)=&completion {
                        let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&import_run,json!({})).await;
                        panic!("Native supplied {format} failed: {error:?}; observation={observed}");
                    }
                    let imported:OperationDagReceiptV1=completion.unwrap().to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&imported)).await;
                    let source:truth_domain::authored_source::AuthoredSourceReceiptV1=serde_json::from_slice(
                        &imported.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(source.source.origin_reference,format!("media-office:{format}:{material_run}:{dispatch}:{hash}"));
                    assert_eq!(source.source.section_count,1);
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&import_run,json!({})).await;
                    assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                    let read_run=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&read_run,
                        json!({"operation":ReadSourceCatalog::contract().reference,"input":{"scope":pdf_scope,
                            "selection":{"kind":"exact_section","reference":{
                                "source_key":format!("authored:{}",source.source.source_key),
                                "snapshot_ref":source.source.snapshot_key,"section_id":"0"}}}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&read_run));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let found:serde_json::Value=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(found["kind"],"found");
                    let text=found["section"]["text"].as_str().unwrap();
                    assert!(text.contains(heading) && text.contains(expected_text),"{text}");
                    assert_eq!(owner_content_hash(text.as_bytes()),source.source.content_hash);
                    let mut wrong=input.clone();
                    wrong["format"]=json!(if format=="docx" {"xlsx"} else {"docx"});
                    let denied=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&denied,
                        json!({"operation":operation,"input":wrong})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&denied));
                    assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                    let mut changed=bytes.to_vec();
                    *changed.last_mut().unwrap()^=1;
                    fs::write(&original_path,&changed).unwrap();
                    let tampered=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&tampered,
                        json!({"operation":operation,"input":input})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&tampered));
                    assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                    fs::write(&original_path,bytes).unwrap();
                    for (id,expected) in [(&import_run,1_i64),(&denied,0),(&tampered,0)] {
                        let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.authored_source_receipts_v1 WHERE run_id=$1")
                            .bind(Uuid::parse_str(id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(count,expected);
                    }
                    if format=="docx" {
                        verify_signed_knowledge_owner_replays(&client,operation_dag_parent_workflow_id_v2(&import_run),
                            &operation,&worker_bin,&files.history).await;
                    }
                    eprintln!("CI_NATIVE_SUPPLIED_OFFICE_IMPORT=PASS format={format} materialization native_registration catalog_read wrong_format tamper_denied");
                }


                let rendition_id=Uuid::new_v4().to_string();
                let rendition_request=editorial_core::media_asset::ImageRenditionRequestV1 {
                    site:serde_json::from_value(media_site.clone()).unwrap(),
                    original:manifest.clone(),max_width:1,max_height:1,
                    format:editorial_core::media_asset::ImageRenditionFormatV1::WebpLossless,
                };
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&rendition_id,
                    json!({"operation":{"id":"media.asset.rendition","revision":1},"input":rendition_request})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&rendition_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let rendition:editorial_core::media_asset::ImageRenditionV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(rendition.request,rendition_request);
                assert_eq!(rendition.rendition.inspection.format,MediaFormatV1::Webp);
                assert_eq!(rendition.rendition.inspection.dimensions,Some(MediaDimensionsV1{width:1,height:1}));
                let variant_bytes=fs::read(files.media_root.join(&rendition.rendition.storage_key)).unwrap();
                assert_eq!(owner_content_hash(&variant_bytes),rendition.rendition.inspection.content_hash);
                assert_eq!(fs::read(files.media_root.join(&manifest.storage_key)).unwrap(),png);
                let rendition_dispatch=receipt.produced_evidence[&"result".into()].dispatch_execution_key.clone();
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&rendition_id,json!({})).await;
                assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                let variant_reference=observed["result"]["dispatch_references"]["one_step"].clone();
                assert_eq!(variant_reference,json!({"run_id":rendition_id,"dispatch_key":rendition_dispatch}));
                Box::pin(verify_publication_owner_history(&client,&rendition_id,"media.asset.rendition",1,PublicationHistoryOutcome::Success,
                    &publishing_bin,&files.history)).await;
                eprintln!("CI_NATIVE_IMAGE_RENDITION=PASS original immutable output exact_history");

                // Independently materialized bytes are not proof of derivation.
                let invalid_variant_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&invalid_variant_id,
                    json!({"operation":media_write,"input":{"site":media_site,"asset_key":"city-photo",
                        "expected_revision":0,"title":"City photo","source":"CI authored PNG","reason":"Invalid variant",
                        "rights":{"kind":"owned","evidence":"CI generated fixture"},
                        "original":{"run_id":dag_id,"dispatch_key":dispatch},
                        "variants":{"web":{"run_id":physical_id,"dispatch_key":single_dispatch}}}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&invalid_variant_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let count:i64=sqlx::query_scalar("SELECT count(*) FROM site.media_library_revisions_v1 WHERE run_id=$1")
                    .bind(Uuid::parse_str(&invalid_variant_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(count,0);
                let library_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&library_id,
                    json!({"operation":media_write,"input":{"site":media_site,"asset_key":"city-photo",
                        "expected_revision":0,"title":"City photo","source":"CI authored PNG","reason":"Register actual bytes",
                        "rights":{"kind":"owned","evidence":"CI generated fixture"},
                        "original":original_reference,
                        "variants":{"web":variant_reference}}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&library_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let library:MediaLibraryReceiptV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(library.asset.revision,1);
                assert_eq!(library.asset.original.manifest,manifest);
                assert_eq!(library.asset.variants["web"].manifest,rendition.rendition);
                Box::pin(verify_signed_knowledge_owner_replays(&client,
                    operation_dag_parent_workflow_id_v2(&library_id),
                    &serde_json::from_value(media_write.clone()).unwrap(),&worker_bin,&files.history)).await;
                let read_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&read_id,
                    json!({"operation":media_read,"input":{"site":media_site,"asset_key":"city-photo","revision":1}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&read_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let saved:MediaLibraryStateV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(saved.selected.as_ref(),Some(&library));
                eprintln!("CI_NATIVE_MEDIA_LIBRARY_PHYSICAL=PASS exact_receipt independent_read no_grant");
                (versions,library,rendition,variant_bytes,dag_id,media_site)
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=design_and_media");
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=authored_content");
                let (page,read_operation,commit_operation,second_content,sql,preflight_sql)=Box::pin(async {
                // Independent generic content writes and reads through the
                // same signed transport, installed workspace and PG owner.
                let page=json!({"tenant_id":tenant,"site_key":"ci-native-travel","page_key":"ci-travel-cities"});
                let read_operation=json!({"id":"cms.content.read","revision":1});
                let commit_operation=json!({"id":"cms.content.commit","revision":1});
                let mut cms_commit=json!({"page":page,"expected_revision_id":null,
                    "reason":"First authored content","content":{"title":"Cities","meta_description":null,
                    "blocks":[{"key":"intro","body":{"kind":"text","runs":[{"kind":"text","text":"City guide"}]},"evidence":[]},
                        {"key":"navigation","body":{"kind":"call_to_action","label":"Paris","target":{"kind":"page","page_key":"ci-travel-paris"}},"evidence":[]}]}});
                let first_content_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&first_content_id,
                    json!({"operation":commit_operation,"input":cms_commit})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&first_content_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let first_content:serde_json::Value=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(first_content["number"],1);
                assert_eq!(first_content["content"],cms_commit["content"]);
                assert_eq!(first_content["principal"],"ci-native-principal");
                let persisted:(i64,i64)=sqlx::query_as(
                    "SELECT count(*),count(page_draft_key) FROM site.cms_page_revisions
                     WHERE page_node_key='ci-travel-cities' AND authored_schema_revision=1")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(persisted,(1,0));
                cms_commit["expected_revision_id"]=first_content["revision_id"].clone();
                cms_commit["content"]["title"]=json!("Cities — travel guide");
                cms_commit["reason"]=json!("Improve title and add media");
                cms_commit["content"]["blocks"].as_array_mut().unwrap().push(json!({
                    "key":"city-photo","body":{"kind":"media","media":{"storage_key":rendition.rendition.storage_key,
                        "content_hash":rendition.rendition.inspection.content_hash,"alt":"City photo","decorative":false,"caption":null}},"evidence":[]}));

                let second_content_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&second_content_id,
                    json!({"operation":commit_operation,"input":cms_commit})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&second_content_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let second_content:serde_json::Value=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(second_content["number"],2);
                assert_eq!(second_content["base_revision_id"],first_content["revision_id"]);
                let usage_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&usage_id,
                    json!({"operation":{"id":"media.library.usage","revision":1},
                        "input":{"site":media_site,"asset_key":"city-photo","asset_revision":1,"after":null,"limit":10}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&usage_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let usage:MediaUsagePageV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(usage.entries.len(),1);
                assert_eq!(usage.entries[0].cms_revision_id.as_deref(),second_content["revision_id"].as_str());
                assert!(usage.entries[0].current_authored);
                assert!(!usage.entries[0].cms_publication_pointer);
                assert_eq!(usage.entries[0].bindings.len(),1);
                eprintln!("CI_NATIVE_MEDIA_CMS_BINDING=PASS exact_asset_revision usage no_publication");

                // One private, exact source snapshot, using actual previously
                // authored rows. No publication or new mutable CMS copy.
                let selection=json!([{"page_key":"ci-travel-cities","revision_id":second_content["revision_id"]}]);
                let sql="SELECT pipeline.read_astro_snapshot_v1($1,$2,$3,$4)";
                let sqlx::types::Json(snapshot):sqlx::types::Json<AstroSiteSnapshotV1>=sqlx::query_scalar(sql)
                    .bind(tenant).bind("ci-native-travel").bind(2i64).bind(sqlx::types::Json(&selection))
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(snapshot.validate(tenant),Ok(()));
                assert!(snapshot.route_plans.is_empty());
                assert_eq!(snapshot.design,versions[1]);
                assert_eq!(snapshot.pages.len(),1);
                assert_eq!(serde_json::to_value(&snapshot.pages[0].revision).unwrap(),second_content);
                assert_eq!(snapshot.pages[0].url_path,"/en/ci-native-travel/cities/");
                assert_eq!(snapshot.pages[0].media_bindings,usage.entries[0].bindings);
                assert_eq!(snapshot.media,vec![library.clone()]);
                for (site_key,design_revision,pages) in [
                    ("furniture-shop",2i64,selection.clone()),
                    ("ci-native-travel",999i64,selection.clone()),
                    ("ci-native-travel",2i64,json!([{"page_key":"ci-travel-cities","revision_id":"missing"}])),
                    ("ci-native-travel",2i64,json!([selection[0],selection[0]])),
                ] {
                    assert!(sqlx::query_scalar::<_,serde_json::Value>(sql)
                        .bind(tenant).bind(site_key).bind(design_revision).bind(sqlx::types::Json(pages))
                        .fetch_one(&pg.pool).await.is_err());
                }
                assert!(sqlx::query_scalar::<_,serde_json::Value>(sql)
                    .bind(tenant).bind("ci-native-travel").bind(2i64).bind(sqlx::types::Json(selection))
                    .fetch_one(&pool_for(publication_owner)).await.is_err());
                // The exact same draft snapshot is readable but not release eligible.
                let draft_selection=json!([{"page_key":"ci-travel-cities","revision_id":second_content["revision_id"]}]);
                let preflight_sql="SELECT pipeline.read_astro_release_preflight_v1($1,$2,$3,$4,$5)";
                let exact_snapshot=serde_json::to_value(&snapshot).unwrap();
                // Preflight compares JSONB before checking approval. A missing
                // optional font on an image must survive the worker round trip.
                let raw:sqlx::types::Json<serde_json::Value>=sqlx::query_scalar(sql)
                    .bind(tenant).bind("ci-native-travel").bind(2i64).bind(sqlx::types::Json(&draft_selection))
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(raw.0,exact_snapshot,"Astro media snapshot changed during serialization");
                assert!(sqlx::query_scalar::<_,serde_json::Value>(preflight_sql)
                    .bind(tenant).bind("ci-native-travel").bind(2i64)
                    .bind(sqlx::types::Json(&draft_selection)).bind(sqlx::types::Json(&exact_snapshot))
                    .fetch_one(&pg.pool).await.is_err());
                eprintln!("CI_ASTRO_PRIVATE_SNAPSHOT=PASS exact_design_cms_media foreign_missing_duplicate_denied no_public_grant");
                let stale_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&stale_id,
                    json!({"operation":commit_operation,"input":cms_commit})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&stale_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                for (selection,expected) in [(serde_json::Value::Null,&second_content),
                    (first_content["revision_id"].clone(),&first_content)] {
                    let content_read_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&content_read_id,
                        json!({"operation":read_operation,"input":{"page":page,"revision_id":selection}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&content_read_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let actual:serde_json::Value=serde_json::from_slice(
                        &receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(actual["selection"]["kind"],"authored");
                    assert_eq!(&actual["selection"]["receipt"],expected);
                    assert_eq!(actual["latest_authored_revision_id"],second_content["revision_id"]);
                    assert!(actual["observed_published_revision_id"].is_null());
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&content_read_id,json!({})).await;
                    assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                }
                let mut missing_link=cms_commit.clone();
                missing_link["expected_revision_id"]=second_content["revision_id"].clone();
                missing_link["content"]["blocks"][1]["body"]["target"]["page_key"]=json!("nonexistent-cms-page");
                let bad_link_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&bad_link_id,
                    json!({"operation":commit_operation,"input":missing_link})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&bad_link_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let revision_count:i64=sqlx::query_scalar("SELECT count(*) FROM site.cms_page_revisions
                    WHERE page_node_key='ci-travel-cities' AND authored_schema_revision=1")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(revision_count,2);
                eprintln!("CI_NATIVE_AUTHORED_CMS=PASS generic_content independent_read exact_revision stale_denied unresolved_link_denied no_brief exact_history");

                // Independent metadata history, bounded keyset pagination.
                let mut before_number=serde_json::Value::Null;
                for expected in [2,1] {
                    let history_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&history_id,
                        json!({"operation":{"id":"cms.content.history","revision":1},
                            "input":{"page":page,"before_number":before_number,"limit":1}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&history_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let history:serde_json::Value=serde_json::from_slice(
                        &receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(history["entries"].as_array().unwrap().len(),1);
                    assert_eq!(history["entries"][0]["number"],expected);
                    assert_eq!(history["legacy_history"],false);
                    assert!(history["entries"][0].get("content").is_none());
                    before_number=history["next_before_number"].clone();
                    if expected==2 {
                        assert_eq!(before_number,2);
                    } else {
                        assert!(before_number.is_null());
                    }
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&history_id,json!({})).await;
                    assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                }
                eprintln!("CI_NATIVE_CMS_HISTORY=PASS newest_first bounded_cursor exact_history no_duplicate_body");

                // Reuse the earlier independent authored-source receipt in this
                // workspace. The CMS owner must reconstruct its exact fragment.
                let section=material.section(0).unwrap();
                let mut sourced_content=cms_commit.clone();
                sourced_content["expected_revision_id"]=second_content["revision_id"].clone();
                sourced_content["content"]["blocks"]=json!([{"key":"quote","body":{
                    "kind":"quote","text":section.text,"source":{
                        "kind":"source","context_key":format!("topic|{}|{}",scope.site_key,scope.topic_key),
                        "source_key":section.source.source_key,"snapshot_ref":section.source.snapshot_ref,
                        "section_id":section.source.section_id,
                        "section_content_hash":operation_protocol::owner_content_hash(section.text.as_bytes())}},
                    "evidence":[]}]);
                let mut invalid_source=sourced_content.clone();
                invalid_source["content"]["blocks"][0]["body"]["source"]["section_content_hash"]=json!("0".repeat(64));
                for (input,success) in [(invalid_source,false),(sourced_content,true)] {
                    let source_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&source_id,
                        json!({"operation":commit_operation,"input":input})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&source_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                    assert_eq!(completed.is_ok(),success);
                    let count:i64=sqlx::query_scalar("SELECT count(*) FROM site.cms_page_revisions
                        WHERE authored_run_id=$1").bind(Uuid::parse_str(&source_id).unwrap())
                        .fetch_one(&pg.pool).await.unwrap();
                    assert_eq!(count,if success {1}else{0});
                    if success {
                        let receipt:OperationDagReceiptV1=completed.unwrap().to_value(&PayloadConverter::serde_json());
                        Box::pin(observe_native_receipt(&client,&receipt)).await;
                        let saved:serde_json::Value=serde_json::from_slice(
                            &receipt.artifacts[&"result".into()].payload).unwrap();
                        assert_eq!(saved["number"],3);
                        assert_eq!(saved["content"],input["content"]);
                    }
                }
                eprintln!("CI_NATIVE_CMS_SOURCE_REFERENCE=PASS exact_authored_fragment quote wrong_hash_atomic_denial");
                (page,read_operation,commit_operation,second_content,sql,preflight_sql)
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=authored_content");
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=release_review");
                let revision=Box::pin(async {
                // Review the actual latest authored revision, with the
                // authenticated workspace principal and no release action.
                let revision:String=sqlx::query_scalar("SELECT revision_id FROM site.cms_page_revisions
                    WHERE page_node_key='ci-travel-cities' AND authored_number=3")
                    .fetch_one(&pg.pool).await.unwrap();
                let mut approved_preview_ref=None;
                let mut first_approval_hash=None;
                let mut checked_release_ref=None;
                for (action,number,status,success) in [
                    ("approve",0,"",false),("request",0,"review_required",true),
                    ("approve",1,"approved",true),("reopen",2,"review_required",true),
                    ("approve",1,"",false),("approve",3,"approved",true),
                    ("block",4,"blocked",true),
                ] {
                    let review_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&review_id,
                        json!({"operation":{"id":"cms.content.review","revision":1},"input":{
                            "page":page,"revision_id":revision,"expected_review_number":number,
                            "action":action,"reason":"Editorial review test"}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&review_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                    assert_eq!(completed.is_ok(),success,"{action} {number}");
                    if success {
                        let receipt:OperationDagReceiptV1=completed.unwrap().to_value(&PayloadConverter::serde_json());
                        Box::pin(observe_native_receipt(&client,&receipt)).await;
                        let actual:serde_json::Value=serde_json::from_slice(
                            &receipt.artifacts[&"result".into()].payload).unwrap();
                        assert_eq!(actual["status"],status);
                        assert_eq!(actual["review_number"],number+1);
                        assert_eq!(actual["principal"],"ci-native-principal");
                        if action=="request" && number==0 {
                            Box::pin(verify_signed_knowledge_owner_replays(&client,
                                operation_dag_parent_workflow_id_v2(&review_id),
                                &serde_json::from_value(json!({"id":"cms.content.review","revision":1})).unwrap(),
                                &worker_bin,&files.history)).await;
                        }
                    }
                    if success && action=="approve" && number==1 {
                        // Independent native preparation of an approved site
                        // before the later legacy-route fixture is installed.
                        let build_id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&build_id,
                            json!({"operation":{"id":"publishing.preview.build","revision":1},
                                "input":{"scope":{"tenant_id":tenant,"site_key":"ci-native-travel"},
                                    "design_revision":2,"pages":[{"page_key":"ci-travel-cities","revision_id":revision}]}})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&build_id));
                        let completed=timeout(Duration::from_secs(150),handle.get_result(WorkflowGetResultOptions::default()))
                            .await.unwrap().unwrap();
                        let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                        Box::pin(observe_native_receipt(&client,&receipt)).await;
                        let preview:editorial_core::astro_snapshot::PrivateAstroCandidateV1=serde_json::from_slice(
                            &receipt.artifacts[&"result".into()].payload).unwrap();
                        let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&build_id,json!({})).await;
                        let source_dispatch=observed["result"]["dispatch_references"]["one_step"]["dispatch_key"].as_str().unwrap();
                        let reference=json!({"scope":{"tenant_id":tenant,"site_key":"ci-native-travel"},
                            "build_run_id":build_id,"dispatch_key":source_dispatch,"snapshot_hash":preview.snapshot_hash});
                        let prepare_id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&prepare_id,
                            json!({"operation":{"id":"publishing.release.prepare","revision":1},"input":reference})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&prepare_id));
                        let completed=timeout(Duration::from_secs(150),handle.get_result(WorkflowGetResultOptions::default()))
                            .await.unwrap();
                        if let Err(error)=&completed {
                            let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&prepare_id,json!({})).await;
                            panic!("Astro release prepare failed: {error:?}; exact native observation: {observed}");
                        }
                        let receipt:OperationDagReceiptV1=completed.unwrap().to_value(&PayloadConverter::serde_json());
                        Box::pin(observe_native_receipt(&client,&receipt)).await;
                        let prepared:editorial_core::astro_snapshot::PreparedAstroReleaseV1=serde_json::from_slice(
                            &receipt.artifacts[&"result".into()].payload).unwrap();
                        assert_eq!(prepared.snapshot_hash,preview.snapshot_hash);
                        assert_eq!(prepared.approval_hash.len(),64);
                        assert_eq!(prepared.delivery_manifest_hash.len(),64);
                        first_approval_hash=Some(prepared.approval_hash.clone());
                        assert_eq!(prepared.selection,preview.selection);
                        assert_eq!(prepared.origin,"https://alegria-seo-ci-travel.alegria-site.workers.dev");
                        assert_eq!(prepared.preview_dispatch_key,source_dispatch);
                        let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&prepare_id,json!({})).await;
                        let dispatch=observed["result"]["dispatch_references"]["one_step"]["dispatch_key"].as_str().unwrap();
                        let output=files.media_root.join(format!("astro-private-{dispatch}")).join("output");
                        let html=fs::read_to_string(output.join("en/ci-native-travel/cities/index.html")).unwrap();
                        assert!(html.contains("https://alegria-seo-ci-travel.alegria-site.workers.dev/en/ci-native-travel/cities"));
                        assert!(!html.contains("noindex,nofollow"));
                        assert!(prepared.files.contains_key("sitemap.xml"));
                        assert!(output.join("_alegria-private-preview").is_file());
                        assert!(!output.join(".alegria_static_site").exists());
                        assert!(!files.media_root.join("public").exists());
                        for (name,file) in &prepared.files {
                            let bytes=fs::read(output.join(name)).unwrap();
                            assert_eq!(file.byte_length,bytes.len() as u64);
                            assert_eq!(file.content_hash,owner_content_hash(&bytes));
                        }
                        Box::pin(verify_publication_owner_history(&client,&prepare_id,"publishing.release.prepare",1,PublicationHistoryOutcome::Success,
                            &publishing_bin,&files.history)).await;
                        let check_request=json!({"prepared":{"scope":{"tenant_id":tenant,"site_key":"ci-native-travel"},
                            "build_run_id":prepare_id,"dispatch_key":dispatch,"snapshot_hash":prepared.snapshot_hash},
                            "delivery_manifest_hash":prepared.delivery_manifest_hash});
                        let check_id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&check_id,
                            json!({"operation":{"id":"publishing.release.check_astro","revision":1},"input":check_request})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&check_id));
                        let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                            .await.unwrap().unwrap();
                        let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                        Box::pin(observe_native_receipt(&client,&receipt)).await;
                        let admission:editorial_core::astro_snapshot::AstroReleaseAdmissionV1=serde_json::from_slice(
                            &receipt.artifacts[&"result".into()].payload).unwrap();
                        assert_eq!(admission.approval_hash,prepared.approval_hash);
                        assert_eq!(admission.origin,prepared.origin);
                        assert_eq!(admission.request.delivery_manifest_hash,prepared.delivery_manifest_hash);
                        assert_eq!(admission.prepared_content_hash.len(),64);
                        let (canonical,observations):(serde_json::Value,serde_json::Value)=sqlx::query_as(
                            "SELECT result_payload,expected_observations FROM pipeline.publishing_release_admissions_v1
                             WHERE admission_key=$1 AND page_node_key IS NULL AND revision_id IS NULL")
                            .bind(&admission.admission_key).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(canonical,serde_json::to_value(&admission).unwrap());
                        assert_eq!(canonical["request"]["delivery_manifest_hash"],prepared.delivery_manifest_hash);
                        let exact_public:Vec<_>=prepared.files.iter()
                            .filter(|(name,_)|name.as_str()!="_alegria-private-preview")
                            .map(|(name,_)|{
                                let bytes=fs::read(output.join(name)).unwrap();
                                json!({"relative_path":name,"content_hash":owner_content_hash(&bytes),
                                    "byte_len":bytes.len(),"http_status":200})
                            }).collect();
                        assert_eq!(observations,json!(exact_public),
                            "admission must bind the actual Astro transport bytes, not private files");
                        Box::pin(verify_publication_owner_history(&client,&check_id,"publishing.release.check_astro",1,PublicationHistoryOutcome::Success,
                            &publishing_bin,&files.history)).await;
                        let mut reservation=pg.pool.begin().await.unwrap();
                        let run=Uuid::new_v4();
                        let reserve_sql="SELECT * FROM pipeline.reserve_publishing_delivery_v1($1,$2,$3,$4,$5)";
                        let first:(String,bool)=sqlx::query_as(reserve_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&canonical)).bind(run)
                            .fetch_one(&mut *reservation).await.unwrap();
                        assert!(first.1);
                        let repeated:(String,bool)=sqlx::query_as(reserve_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&canonical)).bind(Uuid::new_v4())
                            .fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(repeated,(first.0.clone(),false));
                        // Exercise the shared SQL receipt shape without an external
                        // effect or durable delivery claim. The transaction is discarded.
                        let recorded:serde_json::Value=sqlx::query_scalar(
                            "SELECT pipeline.record_publishing_delivery_v1($1,$2,$3,$4,$5)")
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(&first.0).bind(sqlx::types::Json(&canonical))
                            .fetch_one(&mut *reservation).await.unwrap();
                        let typed:editorial_core::astro_snapshot::AstroDeliveryReceiptV1=
                            serde_json::from_value(recorded).unwrap();
                        assert_eq!(typed.admission,admission);
                        assert_eq!(typed.delivery_key,first.0);
                        assert_eq!(typed.release_key,format!("release-{}-published",first.0));
                        let verification_sql="SELECT pipeline.record_publishing_verification_v1($1,$2,$3,$4,$5)";
                        let site_observation=json!({"observations":observations,"route_effects":[]});
                        // A file-only proof cannot certify the site; neither can
                        // a fabricated route effect, even when all files match.
                        for invalid in [observations.clone(),json!({"observations":observations,
                            "route_effects":[{"kind":"gone","path":"/unadmitted"}]})] {
                            sqlx::query("SAVEPOINT astro_bad_route_proof").execute(&mut *reservation).await.unwrap();
                            let error=sqlx::query_scalar::<_,serde_json::Value>(verification_sql)
                                .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                                .bind(sqlx::types::Json(&typed)).bind(sqlx::types::Json(&invalid))
                                .fetch_one(&mut *reservation).await.unwrap_err();
                            assert_eq!(error.as_database_error().unwrap().code().as_deref(),Some("AV001"));
                            sqlx::query("ROLLBACK TO SAVEPOINT astro_bad_route_proof").execute(&mut *reservation).await.unwrap();
                            sqlx::query("RELEASE SAVEPOINT astro_bad_route_proof").execute(&mut *reservation).await.unwrap();
                        }
                        // This tests the private SQL receipt contract only; no
                        // network or CMS effect is claimed and all rows are discarded.
                        let proof:serde_json::Value=sqlx::query_scalar(verification_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&typed)).bind(sqlx::types::Json(&site_observation))
                            .fetch_one(&mut *reservation).await.unwrap();
                        let verification:editorial_core::astro_snapshot::AstroReleaseVerificationV1=
                            serde_json::from_value(proof.clone()).unwrap();
                        assert_eq!(verification.delivery_key,typed.delivery_key);
                        assert_eq!(verification.release.site_context,"site|ci-native-travel");
                        assert_eq!(verification.release.admission_key,admission.admission_key);
                        assert_eq!(verification.release.candidate_hash,prepared.delivery_manifest_hash);
                        assert_eq!(serde_json::to_value(&verification.observations).unwrap(),observations);
                        assert!(verification.route_effects.is_empty());
                        eprintln!("CI_ASTRO_ROUTE_PROOF_SQL=PASS exact_admission file_only_denied fabricated_effect_denied no_external_effect");
                        let repeated_proof:serde_json::Value=sqlx::query_scalar(verification_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&typed)).bind(sqlx::types::Json(&site_observation))
                            .fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(repeated_proof,proof);
                        // Private SQL transaction fixture only: use exact stored
                        // receipt and fixture HTML hash. No HTTPS effect is claimed.
                        assert_eq!(prepared.selection.pages.len(),1);
                        let selected=&prepared.selection.pages[0];
                        let route:String=sqlx::query_scalar(
                            "SELECT canonical_url_path FROM site.cms_pages WHERE page_node_key=$1")
                            .bind(&selected.page_key).fetch_one(&mut *reservation).await.unwrap();
                        let route=if route=="/" {route} else {route.trim_end_matches('/').to_owned()};
                        let page_path=if route=="/" {"index.html".to_owned()}
                            else {format!("{}/index.html",route.trim_matches('/'))};
                        let observed=verification.observations.iter()
                            .find(|file|file.relative_path==page_path).unwrap();
                        let links=json!({"delivery_key":typed.delivery_key,
                            "verification_key":verification.release.verification_key,
                            "candidate_hash":prepared.delivery_manifest_hash,"origin":prepared.origin,
                            "pages":[{"page_node_key":selected.page_key,"revision_id":selected.revision_id,
                                "canonical_url_path":route,"html_sha256":observed.content_hash,
                                "targets":[],"inline_style_hashes":[],"media_files":[]}]});
                        let event_key=format!("cms-published-{}",typed.delivery_key);
                        let events=json!([{"page_key":selected.page_key,"revision_id":selected.revision_id,
                            "event_key":event_key,"outbox_idempotency_key":"fixture-outbox-not-emitted",
                            "outbox_payload_hash":"a".repeat(64)}]);
                        let finalize_sql="SELECT * FROM pipeline.finalize_astro_publishing_release_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)";
                        let artifact_uri=format!("/fixture/{}",typed.release_key);
                        let finalize_run=Uuid::new_v4().to_string();
                        sqlx::query("SAVEPOINT astro_finalize").execute(&mut *reservation).await.unwrap();
                        let finalized:(String,bool)=sqlx::query_as(finalize_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&typed)).bind(sqlx::types::Json(&proof))
                            .bind(&artifact_uri).bind(sqlx::types::Json(&links)).bind(&finalize_run)
                            .bind(sqlx::types::Json(&events)).fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(finalized,(event_key.clone(),true));
                        let current:(String,String)=sqlx::query_as(
                            "SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key=$1")
                            .bind(&selected.page_key).fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(current,(selected.revision_id.clone(),"published".into()));
                        let again:(String,bool)=sqlx::query_as(finalize_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&typed)).bind(sqlx::types::Json(&proof))
                            .bind(&artifact_uri).bind(sqlx::types::Json(&links)).bind(&finalize_run)
                            .bind(sqlx::types::Json(&events)).fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(again,(event_key,false));
                        // Missing outbox must prevent commitment of the whole site.
                        let missing=sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
                            .execute(&mut *reservation).await.unwrap_err();
                        let reason=missing.as_database_error().expect("deferred Outbox guard");
                        assert_eq!(reason.code().as_deref(),Some("AV001"));
                        assert!(reason.message().contains("canonical outbox missing") ||
                            reason.message().contains("canonical page outbox missing"),"{missing}");
                        sqlx::query("ROLLBACK TO SAVEPOINT astro_finalize").execute(&mut *reservation).await.unwrap();
                        let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=$1")
                            .bind(&typed.delivery_key).fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(count,0);
                        // Positive control: the SAME canonical protobuf encoder
                        // and transactional writer as the installed runtime.
                        // A savepoint checks all commit constraints without
                        // claiming that this fixture ever reached Cloudflare.
                        use contracts::generated::alegria::sync::v1::SeoCmsEventPayload;
                        use postgres_store::runtime_outbox_write::{cms_event_outbox,outbox_emit_many_in_tx};
                        let scope_signature:String=sqlx::query_scalar(
                            "SELECT scope_signature FROM site.cms_pages WHERE page_node_key=$1")
                            .bind(&selected.page_key).fetch_one(&mut *reservation).await.unwrap();
                        let event_key=format!("cms-published-{}",typed.delivery_key);
                        let payload=SeoCmsEventPayload {
                            event_key:event_key.clone(),event_type:"seo_page_published".into(),
                            page_node_key:selected.page_key.clone(),scope_signature,
                            revision_id:selected.revision_id.clone(),actor_role:"seo_system".into(),
                            causal_step:"publishing.release.verify_astro".into(),
                            occurred_at:verification.release.verified_at.clone(),
                            payload_version:"seo_cms_event@1".into(),
                            metadata:std::collections::HashMap::from([("verdict".into(),"published".into())]),
                        };
                        let envelope=cms_event_outbox(&payload,&finalize_run);
                        let events=json!([{"page_key":selected.page_key,"revision_id":selected.revision_id,
                            "event_key":event_key,"outbox_idempotency_key":envelope.idempotency_key,
                            "outbox_payload_hash":blake3::hash(envelope.payload_bytes()).to_hex().to_string()}]);
                        sqlx::query("SAVEPOINT astro_finalize_positive").execute(&mut *reservation).await.unwrap();
                        let finalized:(String,bool)=sqlx::query_as(finalize_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&typed)).bind(sqlx::types::Json(&proof))
                            .bind(&artifact_uri).bind(sqlx::types::Json(&links)).bind(&finalize_run)
                            .bind(sqlx::types::Json(&events)).fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(finalized,(event_key.clone(),true));
                        assert_eq!(outbox_emit_many_in_tx(&mut reservation,std::slice::from_ref(&envelope)).await.unwrap(),1);
                        sqlx::query("SET CONSTRAINTS ALL IMMEDIATE").execute(&mut *reservation).await.unwrap();
                        let canonical:(String,String,i64,i64,serde_json::Value)=sqlx::query_as(
                            "SELECT p.current_revision_id,p.current_status,
                                (SELECT count(*) FROM site.cms_publish_events e WHERE e.event_key=f.event_key),
                                (SELECT count(*) FROM system.sync_outbox o WHERE o.idempotency_key=f.outbox_idempotency_key
                                    AND o.run_id=f.run_id AND o.payload_hash=f.outbox_payload_hash),
                                f.published_links_v1
                             FROM pipeline.publishing_finalizations_v1 f JOIN site.cms_publish_events e ON e.event_key=f.event_key
                             JOIN site.cms_pages p ON p.page_node_key=e.page_node_key WHERE f.delivery_key=$1")
                            .bind(&typed.delivery_key).fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(canonical,(selected.revision_id.clone(),"published".into(),1,1,links.clone()));
                        let replay:(String,bool)=sqlx::query_as(finalize_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&typed)).bind(sqlx::types::Json(&proof))
                            .bind(&artifact_uri).bind(sqlx::types::Json(&links)).bind(&finalize_run)
                            .bind(sqlx::types::Json(&events)).fetch_one(&mut *reservation).await.unwrap();
                        assert_eq!(replay,(event_key,false));
                        assert_eq!(outbox_emit_many_in_tx(&mut reservation,std::slice::from_ref(&envelope)).await.unwrap(),0);
                        sqlx::query("ROLLBACK TO SAVEPOINT astro_finalize_positive").execute(&mut *reservation).await.unwrap();
                        eprintln!("CI_NATIVE_ASTRO_FINALIZATION_SQL=PASS exact_revision replay missing_outbox_denied positive_protobuf_constraints graph_evidence no_external_effect");
                        let mut wrong_observations=observations.clone();
                        wrong_observations.as_array_mut().unwrap()[0]["content_hash"]=json!("0".repeat(64));
                        assert!(sqlx::query_scalar::<_,serde_json::Value>(verification_sql)
                            .bind(tenant).bind("site|ci-native-travel").bind(&prepared.origin)
                            .bind(sqlx::types::Json(&typed)).bind(sqlx::types::Json(json!({
                                "observations":wrong_observations,"route_effects":[]})))
                            .fetch_one(&mut *reservation).await.is_err());
                        reservation.rollback().await.unwrap();
                        eprintln!("CI_NATIVE_ASTRO_VERIFICATION_SQL=PASS exact_typed_receipt repeated_proof altered_bytes_denied no_external_effect");
                        // The site destination is installed for preparation, but
                        // Cloudflare credentials are deliberately absent. Delivery
                        // is unavailable; a supplied verification receipt without
                        // an authoritative delivery is independently denied.
                        let delivery_id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&delivery_id,
                            json!({"operation":{"id":"publishing.release.deliver_astro","revision":1},
                                "input":admission})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&delivery_id));
                        assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                            .await.unwrap().is_err());
                        let attempts:i64=sqlx::query_scalar(
                            "SELECT count(*) FROM pipeline.publishing_delivery_attempts_v1 WHERE admission_key=$1")
                            .bind(&admission.admission_key).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(attempts,0);
                        let verify_id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&verify_id,
                            json!({"operation":{"id":"publishing.release.verify_astro","revision":1},
                                "input":typed})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&verify_id));
                        assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                            .await.unwrap().is_err());
                        let proofs:i64=sqlx::query_scalar(
                            "SELECT count(*) FROM pipeline.publishing_verification_receipts_v1 WHERE delivery_key=$1")
                            .bind(&first.0).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(proofs,0);
                        // Reuse the exact real Temporal Start bytes and persisted
                        // owner attempt after these provider refusals. The SQL
                        // fence returns only reconciliation mode, never a new
                        // send authorization. No receipt is fabricated here.
                        for (id,operation,expected_failure) in [
                            (&delivery_id,"publishing.release.deliver_astro","publishing.delivery_unavailable"),
                            (&verify_id,"publishing.release.verify_astro","publishing.authority_missing"),
                        ] {
                            let run=Uuid::parse_str(id).unwrap();
                            let (instance,parent_run,child_run,dispatch,nonce,authority):
                                (String,String,String,String,Uuid,Value)=sqlx::query_as(
                                "SELECT instance,parent_run,child_run,dispatch_key,send_nonce,authority
                                 FROM pipeline.publishing_owner_attempts_v1 WHERE run_id=$1")
                                .bind(run).fetch_one(&pg.pool).await.unwrap();
                            let handle=client.get_workflow_handle::<UntypedWorkflow>(
                                operation_dag_parent_workflow_id_v2(id));
                            let history=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                                .into_events().await.unwrap();
                            let parent=history.iter().find_map(|event|match &event.attributes {
                                Some(Attributes::WorkflowExecutionStartedEventAttributes(start))=>
                                    Some(start.input.as_ref().unwrap().payloads[0].data.clone()),
                                _=>None,
                            }).unwrap();
                            let plan:Value=serde_json::from_slice(&parent).unwrap();
                            let node=plan["plan"]["nodes"].as_array().unwrap().iter()
                                .find(|node|node["instance"].as_str()==Some(instance.as_str())).unwrap();
                            let artifact=node["inputs"]["input"]["artifact"].as_str().unwrap();
                            let sources=json!({"instance":instance,"ports":{"input":plan["admitted"][artifact]["payload"]}});
                            let owner=pool_for(publication_owner);
                            let begin=|child:String,dispatch_key:String|sqlx::query_as::<_,
                                (Value,Option<Uuid>,Option<Vec<u8>>,Option<String>,bool)>(
                                "SELECT * FROM pipeline.begin_publishing_owner_v1($1,$2,$3,$4,$5,$6,$7)")
                                .bind(run).bind(&parent_run).bind(child).bind(dispatch_key)
                                .bind(&parent).bind(operation).bind(sqlx::types::Json(&sources));
                            let reconciled=begin(child_run.clone(),dispatch.clone())
                                .fetch_one(&owner).await.unwrap();
                            assert_eq!(reconciled,(authority,Some(nonce),None,None,true));
                            assert!(begin(Uuid::new_v4().to_string(),dispatch.clone())
                                .fetch_one(&owner).await.is_err());
                            assert!(begin(child_run,"0".repeat(64)).fetch_one(&owner).await.is_err());
                            let counts:(i64,i64)=sqlx::query_as(
                                "SELECT (SELECT count(*) FROM pipeline.publishing_owner_attempts_v1 WHERE run_id=$1),
                                        (SELECT count(*) FROM pipeline.publishing_owner_results_v1 WHERE run_id=$1)")
                                .bind(run).fetch_one(&pg.pool).await.unwrap();
                            assert_eq!(counts,(1,0));
                            Box::pin(verify_publication_owner_history(&client,id,operation,1,
                                PublicationHistoryOutcome::RefusedEffect(expected_failure),
                                &publishing_bin,&files.history)).await;
                        }
                        eprintln!("CI_NATIVE_ASTRO_OWNER_RECONCILE=PASS exact_history original_nonce reconcile_only foreign_dispatch_denied no_result");
                        assert!(!files.media_root.join("public").exists());
                        assert!(!files.media_root.join("site-output-ci-native-travel/public").exists());
                        assert!(!files.media_root.join("site-output-ci-native-catalog/public").exists());
                        eprintln!("CI_NATIVE_ASTRO_DELIVERY_AUTHORITY=PASS no_installed_provider no_reservation no_upload");
                        let mut wrong=check_request.clone();
                        wrong["delivery_manifest_hash"]=json!("0".repeat(64));
                        let bad_id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&bad_id,
                            json!({"operation":{"id":"publishing.release.check_astro","revision":1},"input":wrong})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&bad_id));
                        assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                            .await.unwrap().is_err());
                        checked_release_ref=Some(check_request);
                        approved_preview_ref=Some(reference);
                        eprintln!("CI_NATIVE_ASTRO_RELEASE_PREPARE=PASS signed_mcp approved_snapshot exact_files no_delivery");
                        eprintln!("CI_NATIVE_ASTRO_RELEASE_CHECK=PASS confirmed_preparation manifest_bound wrong_hash_denied");
                    }
                    if success && ((action=="approve" && number==3) || action=="block") {
                        let check_id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&check_id,
                            json!({"operation":{"id":"publishing.release.check_astro","revision":1},
                                "input":checked_release_ref.as_ref().expect("confirmed prepared release")})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&check_id));
                        assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                            .await.unwrap().is_err(),"reapproval or revocation invalidates earlier preparation");
                    }
                    if success && action=="block" {
                        let id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                            json!({"operation":{"id":"publishing.release.prepare","revision":1},
                                "input":approved_preview_ref.as_ref().expect("confirmed approved preview")})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&id));
                        assert!(timeout(Duration::from_secs(150),handle.get_result(WorkflowGetResultOptions::default()))
                            .await.unwrap().is_err());
                        eprintln!("CI_NATIVE_ASTRO_RELEASE_REVOKED=PASS current_approval_required");
                    }
                    if success && matches!(action,"approve"|"block") {
                        // Same approval reader, exercised against exact persisted
                        // snapshots, without granting delivery or modifying CMS.
                        let release_selection=json!([{"page_key":"ci-travel-cities","revision_id":revision}]);
                        let release_snapshot:serde_json::Value=sqlx::query_scalar(sql)
                            .bind(tenant).bind("ci-native-travel").bind(2i64)
                            .bind(sqlx::types::Json(&release_selection))
                            .fetch_one(&pg.pool).await.unwrap();
                        let release_result=sqlx::query_scalar::<_,serde_json::Value>(preflight_sql)
                            .bind(tenant).bind("ci-native-travel").bind(2i64)
                            .bind(sqlx::types::Json(&release_selection))
                            .bind(sqlx::types::Json(&release_snapshot))
                            .fetch_one(&pg.pool).await;
                        assert_eq!(release_result.is_ok(),action=="approve","{release_result:?}");
                        if let Ok(approvals)=release_result {
                            assert_eq!(approvals.as_array().unwrap().len(),1);
                            assert_eq!(approvals[0]["revision"],release_snapshot["pages"][0]["revision"]);
                            assert_eq!(approvals[0]["decision"]["review_number"],number+1);
                            let typed:AstroSiteSnapshotV1=serde_json::from_value(release_snapshot.clone()).unwrap();
                            let states:Vec<postgres_store::cms_evidence::ApprovedState>=
                                serde_json::from_value(approvals.clone()).unwrap();
                            let hash=postgres_store::cms_evidence::release_approval_hash(&typed,states,tenant).unwrap();
                            if number==1 {
                                assert_eq!(first_approval_hash.as_deref(),Some(hash.as_str()));
                                // Exercise the post-publication state boundary in
                                // a discarded DB transaction. No external effect.
                                let mut live=pg.pool.begin().await.unwrap();
                                sqlx::query("UPDATE site.cms_page_revisions SET revision_status='published'
                                    WHERE page_node_key='ci-travel-cities' AND revision_id=$1")
                                    .bind(&revision).execute(&mut *live).await.unwrap();
                                sqlx::query("UPDATE site.cms_pages SET current_revision_id=$1,
                                    current_status='published',published_at=clock_timestamp()
                                    WHERE page_node_key='ci-travel-cities'")
                                    .bind(&revision).execute(&mut *live).await.unwrap();
                                let retained:serde_json::Value=sqlx::query_scalar(preflight_sql)
                                    .bind(tenant).bind("ci-native-travel").bind(2i64)
                                    .bind(sqlx::types::Json(&release_selection))
                                    .bind(sqlx::types::Json(&release_snapshot))
                                    .fetch_one(&mut *live).await.unwrap();
                                assert_eq!(retained,approvals,
                                    "unchanged live revision retains the exact original approval");
                                assert!(sqlx::query_scalar::<_,serde_json::Value>(
                                    "SELECT pipeline.read_cms_authored_approval_v1($1,$2,$3,$4)")
                                    .bind(tenant).bind("site|ci-native-travel").bind("ci-travel-cities")
                                    .bind(&revision).fetch_one(&mut *live).await.is_err(),
                                    "ordinary working revision selector must remain strict");
                                live.rollback().await.unwrap();
                                eprintln!("CI_NATIVE_ASTRO_RETAIN_LIVE_PAGE=PASS original_approval strict_working_selector");
                            } else {
                                assert_ne!(first_approval_hash.as_deref(),Some(hash.as_str()),
                                    "reapproval must invalidate the previous exact decision");
                            }
                            let mut forged=approvals.clone();
                            forged[0]["evidence"][0]["reference"]["section_content_hash"]=json!("0".repeat(64));
                            let states:Vec<postgres_store::cms_evidence::ApprovedState>=
                                serde_json::from_value(forged).unwrap();
                            assert!(postgres_store::cms_evidence::verify_release_approvals(&typed,states,tenant).is_err());
                            let mut modified=release_snapshot.clone();
                            modified["pages"][0]["url_path"]=json!("/foreign/");
                            assert!(sqlx::query_scalar::<_,serde_json::Value>(preflight_sql)
                                .bind(tenant).bind("ci-native-travel").bind(2i64)
                                .bind(sqlx::types::Json(&release_selection)).bind(sqlx::types::Json(modified))
                                .fetch_one(&pg.pool).await.is_err());
                            assert!(sqlx::query_scalar::<_,serde_json::Value>(preflight_sql)
                                .bind(tenant).bind("ci-native-travel").bind(2i64)
                                .bind(sqlx::types::Json(&release_selection)).bind(sqlx::types::Json(&release_snapshot))
                                .fetch_one(&pool_for(publication_owner)).await.is_err());
                        }
                        let select_id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&select_id,
                            json!({"operation":{"id":"cms.content.approved","revision":1},"input":{
                                "page":page,"revision_id":revision}})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(
                            operation_dag_parent_workflow_id_v2(&select_id));
                        let completed=timeout(Duration::from_secs(90),
                            handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                        assert_eq!(completed.is_ok(),action=="approve");
                        if let Ok(result)=completed {
                            let receipt:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
                            Box::pin(observe_native_receipt(&client,&receipt)).await;
                            let actual:serde_json::Value=serde_json::from_slice(
                                &receipt.artifacts[&"result".into()].payload).unwrap();
                            assert_eq!(actual["revision"]["revision_id"],revision);
                            assert_eq!(actual["decision"]["review_number"],number+1);
                            assert_eq!(actual["knowledge_current"],true);
                            assert_eq!(actual["evidence"][0]["state"],"source_exact");
                        }
                    }
                }
                let review_state:(String,i64,i64)=sqlx::query_as(
                    "SELECT r.revision_status,
                        (SELECT count(*) FROM site.cms_publish_events e WHERE e.revision_id=r.revision_id
                            AND e.payload_version='cms_authored_review@1'),
                        (SELECT count(*) FROM site.publish_artifacts p WHERE p.revision_id=r.revision_id)
                     FROM site.cms_page_revisions r WHERE r.revision_id=$1")
                    .bind(&revision).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(review_state,("blocked".into(),5,0));
                eprintln!("CI_NATIVE_ASTRO_RELEASE_PREFLIGHT=PASS exact_snapshot approved_latest revoked_decision modified_route denied_restricted_login");
                eprintln!("CI_NATIVE_CMS_REVIEW=PASS exact_revision request approve reopen stale_sequence block immutable_events no_publish");
                revision
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=release_review");
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=content_history");
                Box::pin(async {
                // A fresh user session can open a page by URL without first
                // enumerating the site or knowing its internal page key.
                let url_read_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&url_read_id,
                    json!({"operation":read_operation,"input":{"page":{"tenant_id":tenant,
                        "site_key":"ci-native-travel","url_path":"/en/ci-native-travel/cities"},
                        "revision_id":null}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&url_read_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let by_url:serde_json::Value=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(by_url["page"],page);
                assert_eq!(by_url["url_path"],"/en/ci-native-travel/cities/");
                assert_eq!(by_url["selection"]["receipt"]["revision_id"],revision);
                assert_eq!(by_url["selection"]["status"],"blocked");
                assert_eq!(by_url["selection"]["review_number"],5);
                eprintln!("CI_NATIVE_CMS_URL_READ=PASS direct_url canonical_identity trailing_slash current_review");

                // Same commit operation, compact typed edits, exact base
                // and immutable unchanged evidence/block preservation.
                let patch=json!({"page":page,"expected_revision_id":revision,
                    "reason":"Improve title only","edits":[{"kind":"set_title","title":"Cities — updated"}]});
                let patch_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&patch_id,
                    json!({"operation":commit_operation,"input":patch})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&patch_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let saved:serde_json::Value=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(saved["number"],4);
                assert_eq!(saved["content"]["title"],"Cities — updated");
                assert_eq!(saved["content"]["blocks"],by_url["selection"]["receipt"]["content"]["blocks"]);
                Box::pin(verify_signed_knowledge_owner_replays(&client,
                    operation_dag_parent_workflow_id_v2(&patch_id),
                    &serde_json::from_value(commit_operation.clone()).unwrap(),&worker_bin,&files.history)).await;
                let stale_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&stale_id,
                    json!({"operation":commit_operation,"input":patch})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&stale_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                eprintln!("CI_NATIVE_CMS_PATCH=PASS same_commit exact_base preserved_blocks stale_denied");

                // Both owner validation and execution failures must be
                // readable by the same signed MCP GetRun, without raw input.
                let mut invalid_full=json!({"page":page,"expected_revision_id":saved["revision_id"],
                    "reason":"Invalid duplicate","content":saved["content"]});
                let duplicate=invalid_full["content"]["blocks"][0].clone();
                let duplicate_index=invalid_full["content"]["blocks"].as_array().unwrap().len();
                invalid_full["content"]["blocks"].as_array_mut().unwrap().push(duplicate);
                let invalid_patch=json!({"page":page,"expected_revision_id":saved["revision_id"],
                    "reason":"Invalid replacement","edits":[{"kind":"replace_block",
                        "block":{"key":saved["content"]["blocks"][0]["key"],
                        "body":{"kind":"text","runs":[{"kind":"text","text":""}]},"evidence":[]}}]});
                for (input,phase,code,index) in [
                    (invalid_full,"validation","cms.content.structure.duplicate_block",duplicate_index),
                    (invalid_patch,"execution","cms.content.structure.invalid_text",0),
                ] {
                    let failure_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&failure_id,
                        json!({"operation":commit_operation,"input":input})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&failure_id));
                    assert!(timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&failure_id,json!({})).await;
                    assert_eq!(observed["status"],"observed","{observed}");
                    assert_eq!(observed["result"]["status"],"temporal_failed");
                    assert!(observed["result"]["receipt"].is_null());
                    let failures=observed["result"]["failure_observations"].as_array().unwrap();
                    assert_eq!(failures.len(),1,"{observed}");
                    assert_eq!(failures[0]["operation"],commit_operation);
                    assert_eq!(failures[0]["phase"],phase);
                    assert_eq!(failures[0]["diagnostic"]["code"],code,"{observed}");
                    assert_eq!(failures[0]["diagnostic"]["item_index"],index);
                    let compact=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&failure_id,
                        json!({"view":"diagnostics"})).await;
                    let trace=&compact["result"];
                    assert_eq!(compact["status"],"observed","{compact}");
                    assert_eq!(trace["view"],"diagnostics");
                    assert_eq!(trace["request_id"],failure_id);
                    assert_eq!(trace["failure_observations"],observed["result"]["failure_observations"]);
                    assert_eq!(trace["trace"]["steps"][0]["operation"],commit_operation);
                    assert!(trace["trace"]["history_span_ms"].is_u64());
                    assert!(trace.get("receipt").is_none());
                    assert!(!trace.to_string().contains("Invalid replacement"));
                    gate_a_pg_evidence(&serde_json::from_value(commit_operation.clone()).unwrap(),"signed_get_run_typed_refusal");
                    if phase=="validation" {
                        assert_eq!(observed["result"]["execution_children_initiated"],0);
                    }
                }
                let revision_count:i64=sqlx::query_scalar("SELECT count(*) FROM site.cms_page_revisions
                    WHERE page_node_key='ci-travel-cities' AND authored_schema_revision=1")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(revision_count,4);
                eprintln!("CI_NATIVE_CMS_FAILURE_READBACK=PASS validation execution code block_index no_extra_revision");

                // The old blocked revision and new draft differ only in title.
                let compare_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&compare_id,
                    json!({"operation":{"id":"cms.content.compare","revision":1},"input":{
                        "page":page,"from_revision_id":revision,"to_revision_id":saved["revision_id"]}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&compare_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let comparison:serde_json::Value=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(comparison["title_changed"],true);
                assert_eq!(comparison["description_changed"],false);
                assert_eq!(comparison["changes"],json!([]));
                // Review history of a previous revision remains independently
                // readable after a new draft becomes the working revision.
                let mut cursor=serde_json::Value::Null;
                for expected in [vec![5,4],vec![3,2],vec![1]] {
                    let review_history_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&review_history_id,
                        json!({"operation":{"id":"cms.content.review_history","revision":1},"input":{
                            "page":page,"revision_id":revision,"before_number":cursor,"limit":2}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&review_history_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let history:serde_json::Value=serde_json::from_slice(
                        &receipt.artifacts[&"result".into()].payload).unwrap();
                    let numbers:Vec<u64>=history["entries"].as_array().unwrap().iter()
                        .map(|entry|entry["receipt"]["review_number"].as_u64().unwrap()).collect();
                    assert_eq!(numbers,expected);
                    cursor=history["next_before_number"].clone();
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&review_history_id,json!({})).await;
                    assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                }
                assert!(cursor.is_null());
                eprintln!("CI_NATIVE_CMS_COMPARE_REVIEW_HISTORY=PASS title_only compact_diff historical_decisions cursor exact_history");
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=content_history");
                // First actual publication before the legacy Paris fixture.
                // Keep the same signed preparation path and one HTTP/PG test
                // executable for the first release and both later updates.
                use editorial_core::astro_snapshot::{PrivateAstroCandidateV1,PreparedAstroReleaseV1,AstroReleaseVerificationV1};
                let pool=&pg.pool;
                let temporal=&client;
                let signing=key.as_str();
                let invoke=|op:&'static str,input:serde_json::Value| async move {
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(pool,address,signing,NativeMcpAction::Execute,&id,
                        json!({"operation":{"id":op,"revision":1},"input":input})).await;
                    assert_eq!(accepted["status"],"accepted","{op}: {accepted}");
                    let handle=temporal.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&id));
                    let completed=timeout(Duration::from_secs(150),handle.get_result(WorkflowGetResultOptions::default()))
                        .await.unwrap();
                    let observed=signed_call(pool,address,signing,NativeMcpAction::GetRun,&id,json!({})).await;
                    let receipt:OperationDagReceiptV1=completed.unwrap_or_else(|error| panic!("{op}: {error:?}; {observed}"))
                        .to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(temporal,&receipt)).await;
                    let value:serde_json::Value=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                    (id,observed["result"]["dispatch_references"]["one_step"]["dispatch_key"].as_str().unwrap().to_owned(),value)
                };
                let city_revision:String=sqlx::query_scalar("SELECT revision_id FROM site.cms_page_revisions
                    WHERE page_node_key='ci-travel-cities' AND authored_number=4").fetch_one(pool).await.unwrap();
                let physical=std::env::var_os("ALEGRIA_ASTRO_PHYSICAL_TEST_BIN")
                    .expect("exact infrastructure acceptance executable required");
                let run_physical=|mode:&str, marker:&str, admission:&serde_json::Value,
                    prepared:&PreparedAstroReleaseV1, run_id:&str| {
                    let result=Command::new(&physical)
                        .args(["--ignored","--exact","--nocapture",
                            "adapters::sqlx_seo_cms_adapter::publication_release_tests::astro_site_delivery_joint_pg_http"])
                        .env("SEO_STATIC_RELEASE_ROOT",&files.media_root)
                        .env("ALEGRIA_TEST_ASTRO_DATABASE_URL",&pg.database_url)
                        .env("ALEGRIA_TEST_ASTRO_TENANT",tenant)
                        .env("ALEGRIA_TEST_ASTRO_CONTEXT","site|ci-native-travel")
                        .env("ALEGRIA_TEST_ASTRO_ADMISSION",admission.to_string())
                        .env("ALEGRIA_TEST_ASTRO_PREPARED",serde_json::to_string(prepared).unwrap())
                        .env("ALEGRIA_TEST_ASTRO_RUN",run_id)
                        .env("ALEGRIA_TEST_ASTRO_MODE",mode)
                        .output().unwrap();
                    let stdout=String::from_utf8_lossy(&result.stdout);
                    let stderr=String::from_utf8_lossy(&result.stderr);
                    assert!(result.status.success(),"physical Astro fixture failed: {stdout} {stderr}");
                    assert!(stdout.contains("1 passed; 0 failed"),"{stdout}");
                    assert!(stderr.contains(marker),"{stderr}");
                    eprintln!("{stderr}");
                };
                let first_release=Box::pin(async {
                    for (action,number) in [("request",0),("approve",1)] {
                        invoke("cms.content.review",json!({
                            "page":{"tenant_id":tenant,"site_key":"ci-native-travel","page_key":"ci-travel-cities"},
                            "revision_id":city_revision,"expected_review_number":number,
                            "action":action,"reason":"First publication fixture"})).await;
                    }
                    let site_scope=json!({"tenant_id":tenant,"site_key":"ci-native-travel"});
                    let (id,dispatch,value)=invoke("publishing.preview.build",json!({
                        "scope":site_scope,"design_revision":2,
                        "pages":[{"page_key":"ci-travel-cities","revision_id":city_revision}]})).await;
                    let candidate:PrivateAstroCandidateV1=serde_json::from_value(value).unwrap();
                    let (id,dispatch,value)=invoke("publishing.release.prepare",json!({
                        "scope":site_scope,"build_run_id":id,"dispatch_key":dispatch,
                        "snapshot_hash":candidate.snapshot_hash})).await;
                    let prepared:PreparedAstroReleaseV1=serde_json::from_value(value).unwrap();
                    let (_,_,admission)=invoke("publishing.release.check_astro",json!({
                        "prepared":{"scope":site_scope,"build_run_id":id,"dispatch_key":dispatch,
                            "snapshot_hash":prepared.snapshot_hash},
                        "delivery_manifest_hash":prepared.delivery_manifest_hash})).await;
                    let run_id=Uuid::new_v4().to_string();
                    run_physical("first","CI_ASTRO_FIRST_PG_HTTP=PASS",&admission,&prepared,&run_id);
                    let (sqlx::types::Json(receipt),sqlx::types::Json(proof)):
                        (sqlx::types::Json<editorial_core::astro_snapshot::AstroDeliveryReceiptV1>,
                         sqlx::types::Json<AstroReleaseVerificationV1>)=sqlx::query_as(
                        "SELECT r.result_payload,v.result_payload
                         FROM pipeline.publishing_delivery_receipts_v1 r
                         JOIN pipeline.publishing_verification_receipts_v1 v USING(delivery_key)
                         JOIN pipeline.publishing_delivery_attempts_v1 d USING(delivery_key)
                         WHERE d.admission_key=$1 AND d.previous_delivery_key IS NULL")
                        .bind(admission["admission_key"].as_str().unwrap()).fetch_one(pool).await.unwrap();
                    assert_eq!(proof.release.candidate_hash,prepared.delivery_manifest_hash);
                    let state:(String,String)=sqlx::query_as(
                        "SELECT current_revision_id,current_status FROM site.cms_pages WHERE page_node_key='ci-travel-cities'")
                        .fetch_one(pool).await.unwrap();
                    assert_eq!(state,(city_revision.clone(),"published".into()));
                    let outbox:i64=sqlx::query_scalar(
                        "SELECT count(*) FROM system.sync_outbox WHERE run_id=$1 AND event_type='seo_page_published'")
                        .bind(&run_id).fetch_one(pool).await.unwrap();
                    assert_eq!(outbox,1);
                    (receipt,proof,run_id)
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=route_and_legacy_adoption");
                let adopted_revision=Box::pin(async {
                // Second topic and locale of the same site, created through
                // the same installed workspace and independent owners.
                let second_scope=PlanningScopeV1::Topic(planning_contracts::TopicPlanningScopeV1 {
                    site_key:scope.site_key.clone(),topic_key:"transport".into(),
                    market:"global".into(),locale:"pl".into(),
                    raw_scope_tuple:None,scope_signature:None,
                });
                let second_topic=SiteTopicCommitV1 {tenant_id:tenant.into(),expected_revision:0,
                    topic:SiteTopicV1 {site_key:scope.site_key.clone(),topic_key:"transport".into(),
                        revision:1,title:"Transport".into(),purpose:"Rail travel".into()}};
                let second_edits=SitePlanEditsV1 {pages:vec![PageEditV1::Create {
                    key:"rail".into(),url_path:"/pl/pociagi/".into(),parent:None,
                    kind:AuthoredPageKindV1::Section,intent:AuthoredIntentV1::Informational,
                    menu_group:"transport".into()}],links:Vec::new()};
                let second_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::ExecuteDag,&second_id,
                    json!({"steps":[
                        step("topic",CommitSiteTopic::contract().reference,json!(second_topic),vec![]),
                        step("read",ReadSitePlan::contract().reference,
                            json!(SitePlanReadV1 {tenant_id:tenant.into(),scope:second_scope.clone()}),vec!["topic"]),
                        {"id":"author","operation":AuthorSitePlan::contract().reference,
                            "inputs":{"current":{"kind":"produced","step":"read","port":"output"},
                                "edits":{"kind":"literal","value":second_edits}},"after":[]},
                        {"id":"save","operation":CommitSitePlan::contract().reference,
                            "inputs":{"changes":{"kind":"produced","step":"author","port":"changes"}},"after":[]}
                    ]})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&second_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                assert_eq!(receipt.order.len(),4);
                let mut inventory=SiteInventoryRequestV1 {tenant_id:tenant.into(),
                    site_key:scope.site_key.clone(),topic_key:None,market:None,locale:None,
                    page:ObservationPageV1 {after:None,limit:2}};
                let mut rows=Vec::new();
                for pass in 0..3 {
                    let inventory_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&inventory_id,
                        json!({"operation":ReadSiteInventory::contract().reference,"input":&inventory})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&inventory_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let result:SiteInventoryPageV1=serde_json::from_slice(
                        &receipt.artifacts[&"result".into()].payload).unwrap();
                    result.validate_for(&inventory).unwrap();
                    if pass==0 {
                        assert_eq!(result.pages.len(),2);
                        assert!(result.next_after.is_some());
                        rows.extend(result.pages);
                        inventory.page.after=result.next_after;
                    } else if pass==1 {
                        assert_eq!(result.pages.len(),2);
                        assert!(result.next_after.is_none());
                        rows.extend(result.pages);
                        inventory.page.after=None;
                        inventory.locale=Some("pl".into());
                        inventory.topic_key=Some("transport".into());
                    } else {
                        assert_eq!(result.pages.len(),1);
                        assert_eq!(result.pages[0].url_path,"/pl/pociagi/");
                        assert_eq!(result.pages[0].scope.topic_key,"transport");
                        assert!(result.next_after.is_none());
                        let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&inventory_id,json!({})).await;
                        assert_eq!(observed["status"],"observed");
                        assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                        assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                    }
                }
                assert_eq!(rows.len(),4);
                assert_eq!(rows.iter().filter(|row|row.scope.locale=="en").count(),3);
                assert_eq!(rows.iter().filter(|row|row.scope.topic_key=="transport").count(),1);
                assert!(rows.iter().any(|row|row.page_key=="ci-travel-paris"
                    && row.url_path=="/en/ci-native-travel/destinations/paris/"
                    && row.parent_page_key.is_some() && row.hierarchy_depth==2));
                inventory.site_key="unregistered-site".into();
                inventory.topic_key=None;
                inventory.locale=None;
                let denied_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&denied_id,
                    json!({"operation":ReadSiteInventory::contract().reference,"input":&inventory})).await;
                if accepted["status"]=="accepted" {
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&denied_id));
                    assert!(timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                } else {
                    assert_eq!(accepted["status"],"rejected","{accepted}");
                }
                eprintln!("CI_NATIVE_SITE_INVENTORY=PASS two_topics two_locales cursor filter scope_denied exact_history");

                // The second topic and locale cannot reserve an existing
                // path from the first topic, even with a slash alias.
                let conflicting_edits=SitePlanEditsV1 {pages:vec![PageEditV1::Create {
                    key:"collision".into(),
                    url_path:"/en/ci-native-travel/destinations/paris".into(),
                    parent:None,kind:AuthoredPageKindV1::Section,
                    intent:AuthoredIntentV1::Informational,menu_group:"transport".into(),
                }],links:Vec::new()};
                let conflict_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::ExecuteDag,&conflict_id,
                    json!({"steps":[
                        step("read",ReadSitePlan::contract().reference,
                            json!(SitePlanReadV1 {tenant_id:tenant.into(),scope:second_scope.clone()}),vec![]),
                        {"id":"author","operation":AuthorSitePlan::contract().reference,
                            "inputs":{"current":{"kind":"produced","step":"read","port":"output"},
                                "edits":{"kind":"literal","value":conflicting_edits}},"after":[]},
                        {"id":"save","operation":CommitSitePlan::contract().reference,
                            "inputs":{"changes":{"kind":"produced","step":"author","port":"changes"}},"after":[]}
                    ]})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&conflict_id));
                assert!(timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&conflict_id,
                    json!({"view":"diagnostics"})).await;
                assert_eq!(observed["status"],"observed","{observed}");
                let failures=observed["result"]["failure_observations"].as_array().unwrap();
                assert_eq!(failures.len(),1,"{observed}");
                assert_eq!(failures[0]["instance"],"save");
                assert_eq!(failures[0]["operation"],json!(CommitSitePlan::contract().reference));
                assert_eq!(failures[0]["phase"],"execution");
                assert_eq!(failures[0]["diagnostic"]["code"],"planning.site_plan.commit.url_conflict");
                assert!(failures[0]["diagnostic"]["item_index"].is_null());
                let counts:(i64,i64,i64)=sqlx::query_as(
                    "SELECT
                     (SELECT count(*) FROM site.page_nodes p JOIN site.site_scopes s USING(scope_signature)
                        WHERE s.site_key=$1),
                     (SELECT count(*) FROM pipeline.site_plan_commit_receipts_v1 WHERE run_id=$2),
                     (SELECT count(*) FROM system.sync_outbox WHERE run_id=$3)")
                    .bind(&scope.site_key).bind(Uuid::parse_str(&conflict_id).unwrap()).bind(&conflict_id)
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(counts,(4,0,0));
                eprintln!("CI_NATIVE_SITE_URL_NAMESPACE=PASS cross_topic cross_locale slash_alias typed_conflict atomic_no_residue");

                // Authoritative CMS fixture, not a claim of external delivery.
                // Route planning must keep this published revision and path
                // intact until the later release/verification operation.
                let public_path="/en/ci-native-travel/destinations/paris/";
                let route_page="ci-travel-paris";
                let public_revision="ci-travel-paris-public-revision";
                sqlx::query("INSERT INTO site.page_blueprints (blueprint_key,page_type_key,dominant_intent)
                    VALUES ('ci-route-blueprint','detail_page','informational')")
                    .execute(&pg.pool).await.unwrap();
                sqlx::query("INSERT INTO site.page_briefs (page_brief_key,page_node_key,blueprint_key,title)
                    VALUES ('ci-route-brief',$1,'ci-route-blueprint','Paris')")
                    .bind(route_page).execute(&pg.pool).await.unwrap();
                sqlx::query("INSERT INTO site.page_drafts (page_draft_key,page_node_key,page_brief_key,draft_revision,body_markdown,truth_snapshot_ref)
                    VALUES ('ci-route-draft',$1,'ci-route-brief',1,'Published fixture','ci-route-fixture')")
                    .bind(route_page).execute(&pg.pool).await.unwrap();
                sqlx::query("INSERT INTO site.cms_page_revisions (revision_id,page_node_key,page_draft_key,page_brief_key,title,h1,blueprint_key,revision_status)
                    VALUES ($1,$2,'ci-route-draft','ci-route-brief','Paris','Paris','ci-route-blueprint','published')")
                    .bind(public_revision).bind(route_page).execute(&pg.pool).await.unwrap();
                sqlx::query("INSERT INTO site.cms_pages (page_node_key,scope_signature,canonical_url_path,locale_code,page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status,published_at)
                    VALUES ($1,$2,$3,'en','detail_page','informational','ci-route-document',$4,'published',now())
                    ON CONFLICT(page_node_key) DO UPDATE SET canonical_url_path=EXCLUDED.canonical_url_path,
                        current_revision_id=EXCLUDED.current_revision_id,current_status='published',published_at=EXCLUDED.published_at")
                    .bind(route_page).bind(&first_signature).bind(public_path).bind(public_revision)
                    .execute(&pg.pool).await.unwrap();
                sqlx::query("UPDATE site.page_nodes SET lifecycle_state='published' WHERE page_node_key=$1")
                    .bind(route_page).execute(&pg.pool).await.unwrap();
                let selector=PageRouteSelectorV1 {tenant_id:tenant.into(),site_key:scope.site_key.clone(),page_key:route_page.into()};
                let route_request=|expected,action| PageRouteCommitV1 {
                    page:selector.clone(),expected_route_revision:expected,
                    expected_public_path:public_path.into(),expected_content_revision:public_revision.into(),action,
                };
                let planned_path="/pl/przewodnik-po-paryżu/";
                for (case,expected,action,success) in [
                    ("move",0,PageRouteActionV1::Move {to_path:planned_path.into()},true),
                    ("stale",0,PageRouteActionV1::Retire,false),
                    ("occupied",1,PageRouteActionV1::Move {to_path:"/pl/pociagi/".into()},false),
                    ("keep",1,PageRouteActionV1::Keep,true),
                    ("retire",2,PageRouteActionV1::Retire,true),
                ] {
                    let request=route_request(expected,action);
                    let route_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&route_id,
                        json!({"operation":CommitPageRoute::contract().reference,"input":&request})).await;
                    assert_eq!(accepted["status"],"accepted","{case}: {accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&route_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                    if !success {
                        assert!(completed.is_err(),"{case}");
                        let count:i64=sqlx::query_scalar("SELECT count(*) FROM site.page_route_revisions_v1 WHERE run_id=$1")
                            .bind(Uuid::parse_str(&route_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(count,0);
                        continue;
                    }
                    let receipt:OperationDagReceiptV1=completed.unwrap().to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let result:PageRouteReceiptV1=serde_json::from_slice(
                        &receipt.artifacts[&"result".into()].payload).unwrap();
                    result.validate_for(&request,&result.dispatch_key).unwrap();
                    assert_eq!(result.plan.revision,expected+1);
                    if case=="move" {
                        Box::pin(verify_signed_knowledge_owner_replays(&client,
                            operation_dag_parent_workflow_id_v2(&route_id),
                            &CommitPageRoute::contract().reference,&worker_bin,&files.history)).await;
                    }
                    let read_id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&read_id,
                        json!({"operation":ReadPageRoute::contract().reference,"input":&selector})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&read_id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let state:PageRouteStateV1=serde_json::from_slice(
                        &receipt.artifacts[&"result".into()].payload).unwrap();
                    state.validate_for(&selector).unwrap();
                    assert_eq!(state.public_path,public_path);
                    assert_eq!(state.content_revision,public_revision);
                    assert_eq!(state.plan,Some(result.plan.clone()));
                    if case=="move" {
                        Box::pin(verify_signed_knowledge_owner_replays(&client,
                            operation_dag_parent_workflow_id_v2(&read_id),
                            &ReadPageRoute::contract().reference,&worker_bin,&files.history)).await;
                    }
                    // The immutable export includes the exact route receipt
                    // even when that page is not part of this private preview.
                    let selection=json!([{"page_key":"ci-travel-cities","revision_id":second_content["revision_id"]}]);
                    let sqlx::types::Json(snapshot):sqlx::types::Json<AstroSiteSnapshotV1>=sqlx::query_scalar(
                        "SELECT pipeline.read_astro_snapshot_v1($1,$2,$3,$4)")
                        .bind(tenant).bind(&scope.site_key).bind(2i64).bind(sqlx::types::Json(&selection))
                        .fetch_one(&pg.pool).await.unwrap();
                    assert_eq!(snapshot.validate(tenant),Ok(()));
                    assert_eq!(snapshot.route_plans,vec![result]);
                    let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&read_id,json!({})).await;
                    assert_eq!(observed["status"],"observed");
                    assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                    if case=="move" {
                        // A pending redirect destination is also reserved
                        // against the ordinary planning owner.
                        let edits=SitePlanEditsV1 {pages:vec![PageEditV1::Create {
                            key:"route-collision".into(),url_path:planned_path.into(),parent:None,
                            kind:AuthoredPageKindV1::Section,intent:AuthoredIntentV1::Informational,
                            menu_group:"transport".into()}],links:Vec::new()};
                        let id=Uuid::new_v4().to_string();
                        let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::ExecuteDag,&id,
                            json!({"steps":[
                                step("read",ReadSitePlan::contract().reference,
                                    json!(SitePlanReadV1 {tenant_id:tenant.into(),scope:second_scope.clone()}),vec![]),
                                {"id":"author","operation":AuthorSitePlan::contract().reference,
                                    "inputs":{"current":{"kind":"produced","step":"read","port":"output"},
                                        "edits":{"kind":"literal","value":edits}},"after":[]},
                                {"id":"save","operation":CommitSitePlan::contract().reference,
                                    "inputs":{"changes":{"kind":"produced","step":"author","port":"changes"}},"after":[]}
                            ]})).await;
                        assert_eq!(accepted["status"],"accepted","{accepted}");
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(
                            operation_dag_parent_workflow_id_v2(&id));
                        assert!(timeout(Duration::from_secs(90),
                            handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err());
                        let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&id,
                            json!({"view":"diagnostics"})).await;
                        assert_eq!(observed["status"],"observed","{observed}");
                        let failures=observed["result"]["failure_observations"].as_array().unwrap();
                        assert_eq!(failures.len(),1,"{observed}");
                        assert_eq!(failures[0]["instance"],"save");
                        assert_eq!(failures[0]["operation"],json!(CommitSitePlan::contract().reference));
                        assert_eq!(failures[0]["phase"],"execution");
                        assert_eq!(failures[0]["diagnostic"]["code"],"planning.site_plan.commit.url_conflict");
                        assert!(failures[0]["diagnostic"]["item_index"].is_null());
                    }
                }
                let actual:(String,String,String,i64)=sqlx::query_as(
                    "SELECT p.canonical_url_path,c.canonical_url_path,c.current_revision_id,
                      (SELECT count(*) FROM site.page_route_revisions_v1 WHERE page_key=$1)
                      FROM site.page_nodes p JOIN site.cms_pages c USING(page_node_key) WHERE p.page_node_key=$1")
                    .bind(route_page).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(actual,(public_path.into(),public_path.into(),public_revision.into(),3));
                eprintln!("CI_NATIVE_PAGE_ROUTE_PLAN=PASS move cancel retire stale occupied shared_reservation immutable_public_revision exact_history not_delivered multilingual_destination");

                // Explicit adoption of the existing published legacy CMS
                // revision. The public pointer and old row must survive.
                let legacy_page=json!({"tenant_id":tenant,"site_key":scope.site_key,"page_key":route_page});
                let legacy_read=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&legacy_read,
                    json!({"operation":{"id":"cms.content.read","revision":1},"input":{
                        "page":legacy_page,"revision_id":null}})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&legacy_read));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let old:serde_json::Value=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(old["selection"]["kind"],"legacy");
                assert_eq!(old["selection"]["revision_id"],public_revision);
                assert_eq!(old["current_legacy_revision_id"],public_revision);
                assert_eq!(old["observed_published_revision_id"],public_revision);
                let mut adoption=json!({"page":legacy_page,"expected_revision_id":null,
                    "reason":"Explicit authored replacement","content":{"title":"Paris guide",
                    "meta_description":null,"blocks":[{"key":"intro","body":{
                        "kind":"text","runs":[{"kind":"text","text":"Updated guide"}]},"evidence":[]}]}});
                let mut adopted_revision=None;
                for (base,success) in [(serde_json::Value::Null,false),(json!(public_revision),true)] {
                    adoption["expected_revision_id"]=base;
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":{"id":"cms.content.commit","revision":1},"input":adoption})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                    assert_eq!(completed.is_ok(),success);
                    if let Ok(result)=completed {
                        let receipt:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
                        Box::pin(observe_native_receipt(&client,&receipt)).await;
                        let saved:serde_json::Value=serde_json::from_slice(
                            &receipt.artifacts[&"result".into()].payload).unwrap();
                        assert_eq!(saved["number"],1);
                        assert_eq!(saved["base_revision_id"],public_revision);
                        adopted_revision=Some(saved["revision_id"].as_str().unwrap().to_owned());
                    }
                }
                let state:(String,String,i64,i64)=sqlx::query_as(
                    "SELECT c.current_revision_id,c.current_status,
                        (SELECT count(*) FROM site.cms_page_revisions r WHERE r.revision_id=$2
                            AND r.authored_schema_revision IS NULL AND r.revision_status='published'),
                        (SELECT count(*) FROM site.cms_page_revisions r WHERE r.page_node_key=$1
                            AND r.authored_number=1 AND r.authored_base_revision_id=$2)
                     FROM site.cms_pages c WHERE c.page_node_key=$1")
                    .bind(route_page).bind(public_revision).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(state,(public_revision.into(),"published".into(),1,1));
                eprintln!("CI_NATIVE_CMS_LEGACY_ADOPTION=PASS explicit_base legacy_preserved public_pointer_unchanged");
                adopted_revision
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=route_and_legacy_adoption");
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=private_preview");
                Box::pin(async {
                // Preview the exact authored replacement only after preserving
                // and verifying the independent published legacy revision.
                use editorial_core::astro_snapshot::{BuildPrivateAstroPreview,PrivateAstroCandidateV1};
                let preview_request=json!({"scope":{"tenant_id":tenant,"site_key":"ci-native-travel"},
                    "design_revision":2,"pages":[
                        {"page_key":"ci-travel-cities","revision_id":second_content["revision_id"]},
                        {"page_key":"ci-travel-paris","revision_id":adopted_revision.as_ref().expect("authored Paris revision")}]});
                let preview_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&preview_id,
                    json!({"operation":BuildPrivateAstroPreview::contract().reference,"input":preview_request})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&preview_id));
                let completed=timeout(Duration::from_secs(150),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
                let completed=match completed {
                    Ok(value)=>value,
                    Err(error)=>{
                        let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&preview_id,json!({})).await;
                        // Disposable authored fixture only: distinguish admission
                        // failure, process failure and output/receipt rejection.
                        let attempt:Option<String>=sqlx::query_scalar(
                            "SELECT dispatch_key FROM pipeline.publishing_owner_attempts_v1
                             WHERE run_id=$1 AND instance='one_step'")
                            .bind(Uuid::parse_str(&preview_id).unwrap()).fetch_optional(&pg.pool).await.unwrap();
                        if let Some(dispatch)=attempt.as_deref() {
                            assert!(dispatch.len()==64 && dispatch.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
                            let work=files.media_root.join(format!("astro-private-{dispatch}"));
                            let log=work.join("build.log");
                            eprintln!("CI_ASTRO_FAILURE_STAGE work={} snapshot={} output={} log={}",
                                work.is_dir(),work.join("snapshot.json").is_file(),work.join("output").is_dir(),log.is_file());
                            if let Ok(file)=fs::File::open(log) {
                                use std::io::Read;
                                let mut bytes=Vec::new();
                                file.take(8192).read_to_end(&mut bytes).unwrap();
                                eprintln!("CI_ASTRO_FIXTURE_BUILD_LOG: {}",String::from_utf8_lossy(&bytes));
                            }
                        } else {
                            eprintln!("CI_ASTRO_FAILURE_STAGE no_admitted_dispatch");
                        }
                        panic!("native Astro preview failed: {error:?}; {observed}");
                    }
                };
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let candidate:PrivateAstroCandidateV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(candidate.selection.design_revision,2);
                assert_eq!(candidate.selection.pages.len(),2);
                assert_eq!(candidate.builder_version,"7.5.0");
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&preview_id,json!({})).await;
                let dispatch=observed["result"]["dispatch_references"]["one_step"]["dispatch_key"].as_str().unwrap();
                let output=files.media_root.join(format!("astro-private-{dispatch}")).join("output");
                let page_path="en/ci-native-travel/cities/index.html";
                let html=fs::read_to_string(output.join(page_path)).unwrap();
                assert!(html.contains("Cities") && html.contains("Paris") && html.contains("noindex,nofollow"));
                assert_eq!(candidate.files[page_path].content_hash,owner_content_hash(html.as_bytes()));
                let snapshot_bytes=fs::read(output.parent().unwrap().join("snapshot.json")).unwrap();
                assert_eq!(owner_content_hash(&snapshot_bytes),candidate.snapshot_hash);
                let pinned:AstroSiteSnapshotV1=serde_json::from_slice(&snapshot_bytes).unwrap();
                assert_eq!(pinned.route_plans.len(),1);
                assert_eq!(pinned.route_plans[0].page.page_key,"ci-travel-paris");
                assert_eq!(pinned.route_plans[0].plan.revision,3);
                assert_eq!(pinned.route_plans[0].plan.action,PageRouteActionV1::Retire);
                eprintln!("CI_NATIVE_ASTRO_ROUTE_PIN=PASS exact_latest_decision selected_or_omitted_page immutable_snapshot no_public_effect");
                let media_path=format!("_alegria/media/{}.webp",rendition.rendition.inspection.content_hash);
                assert_eq!(fs::read(output.join(&media_path)).unwrap(),variant_bytes);
                assert_eq!(candidate.files[&media_path].content_hash,rendition.rendition.inspection.content_hash);
                assert!(!files.media_root.join("public").exists());
                let attempts:(i64,i64)=sqlx::query_as(
                    "SELECT (SELECT count(*) FROM pipeline.publishing_owner_attempts_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.publishing_owner_results_v1 WHERE run_id=$1)")
                    .bind(Uuid::parse_str(&preview_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(attempts,(1,1));
                eprintln!("CI_NATIVE_ASTRO_PREVIEW=PASS signed_mcp exact_postgres real_astro binary_readback private_dispatch");
                Box::pin(verify_publication_owner_history(&client,&preview_id,"publishing.preview.build",1,PublicationHistoryOutcome::Success,
                    &publishing_bin,&files.history)).await;

                // The same exact artifact must also render in the existing
                // sandboxed CI browser; no separate public preview service.
                let observer=std::path::Path::new(&astro_entrypoint).parent().unwrap().join("test/observe.mjs");
                let mut browser=tokio::process::Command::new(&astro_node);
                browser.arg(observer).arg(&output).arg(&media_path).kill_on_drop(true);
                let browser=timeout(Duration::from_secs(90),browser.output()).await.unwrap().unwrap();
                assert!(browser.status.success(),"Astro candidate browser observation failed: {}\n{}",
                    String::from_utf8_lossy(&browser.stdout),String::from_utf8_lossy(&browser.stderr));
                eprintln!("{}",String::from_utf8_lossy(&browser.stdout).trim());

                // The worker is an actual separate process. Kill it after
                // the durable preview receipt, then start the same installed
                // binary with the same authority and artifact root. The
                // following independent MCP reads must not rebuild the site.
                let preview_run=Uuid::parse_str(&preview_id).unwrap();
                let owner_receipt_before:(Vec<u8>,String)=sqlx::query_as(
                    "SELECT result_bytes,result_sha256 FROM pipeline.publishing_owner_results_v1
                     WHERE run_id=$1 AND dispatch_key=$2")
                    .bind(preview_run).bind(dispatch).fetch_one(&pg.pool).await.unwrap();
                let old_pid=publication_process.child.id();
                publication_process.child.kill().unwrap();
                assert!(!publication_process.child.wait().unwrap().success());
                publication_process=start_publication_worker();
                assert_ne!(publication_process.child.id(),old_pid);
                let recovered=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&preview_id,json!({})).await;
                assert_eq!(recovered["status"],"observed");
                assert_eq!(recovered["result"]["receipt"],observed["result"]["receipt"]);
                assert_eq!(recovered["result"]["dispatch_references"],observed["result"]["dispatch_references"]);

                // Fresh independent signed MCP reads recover the confirmed
                // build from its existing dispatch ledger, not caller HTML.
                use editorial_core::astro_snapshot::{ReadPrivateAstroPage,PrivateAstroPageV1};
                let read_request=json!({"scope":{"tenant_id":tenant,"site_key":"ci-native-travel"},
                    "build_run_id":preview_id,"dispatch_key":dispatch,
                    "snapshot_hash":candidate.snapshot_hash,"page_key":"ci-travel-cities","byte_offset":0});
                for (field,bad) in [("snapshot_hash",json!("0".repeat(64))),
                    ("dispatch_key",json!("0".repeat(64))),("page_key",json!("missing-page")),
                    ("byte_offset",json!(33554432)),("scope",json!({"tenant_id":tenant,"site_key":"furniture-shop"}))] {
                    let mut request=read_request.clone();
                    request[field]=bad;
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":ReadPrivateAstroPage::contract().reference,"input":request})).await;
                    if accepted["status"]=="accepted" {
                        let handle=client.get_workflow_handle::<UntypedWorkflow>(
                            operation_dag_parent_workflow_id_v2(&id));
                        assert!(timeout(Duration::from_secs(90),
                            handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().is_err(),"{field}");
                    } else {
                        assert_eq!(accepted["status"],"rejected","{accepted}");
                    }
                }
                let mut offset=0;
                let mut actual_html=String::new();
                loop {
                    let mut request=read_request.clone();
                    request["byte_offset"]=json!(offset);
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":ReadPrivateAstroPage::contract().reference,"input":request})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&id));
                    let completed=timeout(Duration::from_secs(90),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let page:PrivateAstroPageV1=serde_json::from_slice(
                        &receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(page.url_path,"/en/ci-native-travel/cities/");
                    assert_eq!(page.content_hash,candidate.files[page_path].content_hash);
                    assert_eq!(page.byte_length,html.len() as u64);
                    assert_eq!(page.request.byte_offset,offset);
                    if offset==0 {
                        Box::pin(verify_publication_owner_history(&client,&id,"publishing.preview.read",1,PublicationHistoryOutcome::Success,
                            &publishing_bin,&files.history)).await;
                    }
                    actual_html.push_str(&page.html_chunk);
                    match page.next_byte_offset {
                        Some(next)=>{assert_eq!(next,actual_html.len() as u64);assert!(next>offset);offset=next;}
                        None=>break,
                    }
                }
                assert_eq!(actual_html,html);
                let owner_receipt_after:(Vec<u8>,String)=sqlx::query_as(
                    "SELECT result_bytes,result_sha256 FROM pipeline.publishing_owner_results_v1
                     WHERE run_id=$1 AND dispatch_key=$2")
                    .bind(preview_run).bind(dispatch).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(owner_receipt_after,owner_receipt_before);
                let attempts_after:(i64,i64)=sqlx::query_as(
                    "SELECT (SELECT count(*) FROM pipeline.publishing_owner_attempts_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.publishing_owner_results_v1 WHERE run_id=$1)")
                    .bind(preview_run).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(attempts_after,(1,1));
                assert_eq!(fs::read(output.parent().unwrap().join("snapshot.json")).unwrap(),snapshot_bytes);
                assert_eq!(fs::read(output.join(page_path)).unwrap(),html.as_bytes());
                assert!(publication_process.child.try_wait().unwrap().is_none());
                eprintln!("CI_NATIVE_ASTRO_PREVIEW_RESTART=PASS killed_worker same_installed_binary signed_get_run exact_owner_receipt exact_html no_rebuild");
                eprintln!("CI_NATIVE_ASTRO_PAGE_READ=PASS confirmed_dispatch exact_html foreign_hash_page_offset_denied");
                use editorial_core::astro_snapshot::{ObservePrivateAstroPage,PrivateAstroBrowserObservationV1};
                for width in [390,1280] {
                    let id=Uuid::new_v4().to_string();
                    let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&id,
                        json!({"operation":ObservePrivateAstroPage::contract().reference,
                            "input":{"page":read_request,"viewport_width_css_px":width,"viewport_height_css_px":800}})).await;
                    assert_eq!(accepted["status"],"accepted","{accepted}");
                    let handle=client.get_workflow_handle::<UntypedWorkflow>(
                        operation_dag_parent_workflow_id_v2(&id));
                    let completed=timeout(Duration::from_secs(120),
                        handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                    let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                    Box::pin(observe_native_receipt(&client,&receipt)).await;
                    let result:PrivateAstroBrowserObservationV1=serde_json::from_slice(
                        &receipt.artifacts[&"result".into()].payload).unwrap();
                    assert_eq!(result.content_hash,candidate.files[page_path].content_hash);
                    assert_eq!(result.request.viewport_width_css_px,width);
                    assert_eq!(result.document_client_width_css_px,width);
                    assert_eq!(result.document_scroll_width_css_px,width);
                    assert_eq!(result.images_missing_alt,0);
                    assert!(result.loaded_resources>=1);
                    assert_eq!(result.request_failure_count,0);
                    if width==390 {
                        Box::pin(verify_publication_owner_history(&client,&id,"quality.browser.observe_private",1,PublicationHistoryOutcome::Success,
                            &publishing_bin,&files.history)).await;
                    }
                }
                eprintln!("CI_NATIVE_ASTRO_MCP_BROWSER=PASS exact_candidate native_browser two_viewports physical_resources");

                // Move the existing stable page via its actual planning owner.
                // Preview must render the planned path without changing live CMS.
                let old_path="/en/ci-native-travel/destinations/paris/";
                let new_path="/en/ci-native-travel/paris-guide/";
                let move_request=PageRouteCommitV1 {
                    page:PageRouteSelectorV1 {tenant_id:tenant.into(),site_key:"ci-native-travel".into(),
                        page_key:"ci-travel-paris".into()},
                    expected_route_revision:3,expected_public_path:old_path.into(),
                    expected_content_revision:"ci-travel-paris-public-revision".into(),
                    action:PageRouteActionV1::Move {to_path:new_path.into()},
                };
                let move_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&move_id,
                    json!({"operation":CommitPageRoute::contract().reference,"input":move_request})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&move_id));
                timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                    .await.unwrap().unwrap();
                let moved_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&moved_id,
                    json!({"operation":BuildPrivateAstroPreview::contract().reference,"input":preview_request})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(operation_dag_parent_workflow_id_v2(&moved_id));
                let completed=timeout(Duration::from_secs(150),handle.get_result(WorkflowGetResultOptions::default()))
                    .await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let moved:PrivateAstroCandidateV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(moved.selection,candidate.selection);
                assert_ne!(moved.snapshot_hash,candidate.snapshot_hash);
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&moved_id,json!({})).await;
                let moved_dispatch=observed["result"]["dispatch_references"]["one_step"]["dispatch_key"].as_str().unwrap();
                let moved_work=files.media_root.join(format!("astro-private-{moved_dispatch}"));
                let moved_output=moved_work.join("output");
                assert!(moved_output.join("en/ci-native-travel/paris-guide/index.html").is_file());
                assert!(!moved_output.join("en/ci-native-travel/destinations/paris/index.html").exists());
                let moved_html=fs::read_to_string(moved_output.join(page_path)).unwrap();
                assert!(moved_html.contains(&format!("href=\"{new_path}\"")));
                assert!(!moved_html.contains(&format!("href=\"{old_path}\"")));
                let moved_snapshot:AstroSiteSnapshotV1=serde_json::from_slice(
                    &fs::read(moved_work.join("snapshot.json")).unwrap()).unwrap();
                assert_eq!(moved_snapshot.route_plans[0].plan.revision,4);
                assert_eq!(moved_snapshot.pages.iter().find(|p|p.revision.page.page_key=="ci-travel-paris")
                    .unwrap().url_path,new_path);
                assert_eq!(moved_snapshot.release_route_effects(tenant).unwrap(),
                    vec![editorial_core::astro_snapshot::AstroRouteEffectV1::PermanentRedirect {
                        from_path:old_path.trim_end_matches('/').into(),
                        to_path:new_path.trim_end_matches('/').into(),
                    }]);
                let live:(String,String,String)=sqlx::query_as(
                    "SELECT n.canonical_url_path,c.canonical_url_path,c.current_revision_id
                     FROM site.page_nodes n JOIN site.cms_pages c USING(page_node_key)
                     WHERE n.page_node_key='ci-travel-paris'")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(live,(old_path.into(),old_path.into(),"ci-travel-paris-public-revision".into()));
                assert!(!files.media_root.join("public").exists());
                eprintln!("CI_NATIVE_ASTRO_ROUTE_MOVE_PREVIEW=PASS planned_destination stable_identity updated_links unchanged_public_cms");
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=private_preview");
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=route_finalization");
                Box::pin(async {
                use editorial_core::astro_snapshot::{AstroBuildRequestV1,AstroRouteEffectV1,
                    PrivateAstroCandidateV1,PreparedAstroReleaseV1,AstroReleaseVerificationV1};
                use editorial_core::publication_links::{astro_manifest_pages,extract_verified_release_links};
                use editorial_core::publishing_contracts::PublishedMediaFileV1;
                use postgres_store::cms_publication::{AstroFinalizationError,finalize_astro_site_in_tx};

                let paris_revision=adopted_revision.as_ref().unwrap();
                for (page_key,revision_id) in [("ci-travel-paris",paris_revision.as_str())] {
                    for (action,number) in [("request",0),("approve",1)] {
                        invoke("cms.content.review",json!({
                            "page":{"tenant_id":tenant,"site_key":"ci-native-travel","page_key":page_key},
                            "revision_id":revision_id,"expected_review_number":number,
                            "action":action,"reason":"Route lifecycle fixture"})).await;
                    }
                }
                let old="/en/ci-native-travel/destinations/paris/";
                let moved="/en/ci-native-travel/paris-guide/";
                let origin="https://alegria-seo-ci-travel.alegria-site.workers.dev";
                let context="site|ci-native-travel";
                let site_scope=json!({"tenant_id":tenant,"site_key":"ci-native-travel"});
                let mut previous:Option<(editorial_core::astro_snapshot::AstroDeliveryReceiptV1,
                    AstroReleaseVerificationV1,String)>=Some(first_release);
                for retire in [false,true] {
                    if retire {
                        invoke("planning.page_route.commit",json!(PageRouteCommitV1 {
                            page:PageRouteSelectorV1 {tenant_id:tenant.into(),site_key:"ci-native-travel".into(),
                                page_key:"ci-travel-paris".into()},
                            expected_route_revision:4,expected_public_path:moved.into(),
                            expected_content_revision:paris_revision.clone(),
                            action:PageRouteActionV1::Retire,
                        })).await;
                    }
                    let mut selections=vec![json!({"page_key":"ci-travel-cities","revision_id":city_revision})];
                    if !retire { selections.push(json!({"page_key":"ci-travel-paris","revision_id":paris_revision})); }
                    let request:AstroBuildRequestV1=serde_json::from_value(json!({
                        "scope":site_scope,"design_revision":2,"pages":selections})).unwrap();
                    let (id,dispatch,value)=invoke("publishing.preview.build",serde_json::to_value(&request).unwrap()).await;
                    let candidate:PrivateAstroCandidateV1=serde_json::from_value(value).unwrap();
                    let reference=json!({"scope":site_scope,"build_run_id":id,"dispatch_key":dispatch,
                        "snapshot_hash":candidate.snapshot_hash});
                    let (id,dispatch,value)=invoke("publishing.release.prepare",reference).await;
                    let prepared:PreparedAstroReleaseV1=serde_json::from_value(value).unwrap();
                    assert_eq!(prepared.origin,origin);
                    let (_,_,admission)=invoke("publishing.release.check_astro",json!({
                        "prepared":{"scope":site_scope,"build_run_id":id,"dispatch_key":dispatch,
                            "snapshot_hash":prepared.snapshot_hash},
                        "delivery_manifest_hash":prepared.delivery_manifest_hash})).await;
                    let work=files.media_root.join(format!("astro-private-{dispatch}"));
                    let snapshot:AstroSiteSnapshotV1=serde_json::from_slice(&fs::read(work.join("snapshot.json")).unwrap()).unwrap();
                    let output=work.join("output");
                    let effects=if retire {vec![
                        AstroRouteEffectV1::Gone {path:old.trim_end_matches('/').into()},
                        AstroRouteEffectV1::Gone {path:moved.trim_end_matches('/').into()},
                    ]} else {vec![AstroRouteEffectV1::PermanentRedirect {
                            from_path:old.trim_end_matches('/').into(),to_path:moved.trim_end_matches('/').into()}]};
                    assert_eq!(snapshot.release_route_effects(tenant).unwrap(),effects);
                    assert_eq!(output.join("en/ci-native-travel/paris-guide/index.html").exists(),!retire);
                    assert!(!output.join("en/ci-native-travel/destinations/paris/index.html").exists());
                    let sitemap=fs::read_to_string(output.join("sitemap.xml")).unwrap();
                    assert_eq!(sitemap.contains(moved.trim_end_matches('/')),!retire);
                    assert!(!sitemap.contains(old.trim_end_matches('/')));
                    let mut tx=pool.begin().await.unwrap();
                    let (observations,admitted):(serde_json::Value,serde_json::Value)=sqlx::query_as(
                        "SELECT expected_observations,approved_payload->'route_effects'
                         FROM pipeline.publishing_release_admissions_v1 WHERE admission_key=$1")
                        .bind(admission["admission_key"].as_str().unwrap()).fetch_one(&mut *tx).await.unwrap();
                    assert_eq!(admitted,json!(effects));
                    let run=Uuid::new_v4();
                    let (delivery_key,reserved):(String,bool)=sqlx::query_as(
                        "SELECT * FROM pipeline.reserve_publishing_delivery_v1($1,$2,$3,$4,$5)")
                        .bind(tenant).bind(context).bind(origin).bind(sqlx::types::Json(&admission)).bind(run)
                        .fetch_one(&mut *tx).await.unwrap();
                    assert!(reserved);
                    let manifest_hash=prepared.delivery_manifest_hash.as_str();
                    let evidence=postgres_store::cms_evidence::read_astro_journal_evidence(
                        &mut *tx,&delivery_key,origin,context,manifest_hash,tenant,
                    ).await.unwrap().expect("exact reserved journal");
                    assert!(!evidence.finalized);
                    assert_eq!(json!(evidence.observations),observations);
                    assert_eq!(evidence.previous_delivery_key.as_deref(),
                        previous.as_ref().map(|(receipt,_,_)|receipt.delivery_key.as_str()));
                    if let Some((prior,prior_proof,prior_run))=&previous {
                        assert!(postgres_store::cms_evidence::read_astro_journal_evidence(
                            &mut *tx,&prior.delivery_key,origin,context,&prior.admission.request.delivery_manifest_hash,tenant,
                        ).await.unwrap().is_none(),"old journal is not the latest reservation");
                        assert_eq!(postgres_store::cms_evidence::read_committed_astro_verification(
                            &mut *tx,tenant,context,origin,prior_run,prior,
                        ).await.unwrap().as_ref(),Some(prior_proof));
                    }
                    assert!(!postgres_store::cms_evidence::astro_finalization_matches_current_state(
                        &mut *tx,&delivery_key,"/fixture/not-finalized",
                    ).await.unwrap());
                    for (wrong_key,wrong_origin,wrong_context,wrong_manifest,wrong_tenant) in [
                        ("absent",origin,context,manifest_hash,tenant),
                        (delivery_key.as_str(),"https://other.example.test",context,manifest_hash,tenant),
                        (delivery_key.as_str(),origin,"site|other",manifest_hash,tenant),
                        (delivery_key.as_str(),origin,context,"wrong",tenant),
                        (delivery_key.as_str(),origin,context,manifest_hash,"foreign"),
                    ] {
                        assert!(postgres_store::cms_evidence::read_astro_journal_evidence(
                            &mut *tx,wrong_key,wrong_origin,wrong_context,wrong_manifest,wrong_tenant,
                        ).await.unwrap().is_none());
                    }
                    let delivery:serde_json::Value=sqlx::query_scalar(
                        "SELECT pipeline.record_publishing_delivery_v1($1,$2,$3,$4,$5)")
                        .bind(tenant).bind(context).bind(origin).bind(&delivery_key).bind(sqlx::types::Json(&admission))
                        .fetch_one(&mut *tx).await.unwrap();
                    let proof_sql="SELECT pipeline.record_publishing_verification_v1($1,$2,$3,$4,$5)";
                    sqlx::query("SAVEPOINT missing_route").execute(&mut *tx).await.unwrap();
                    let error=sqlx::query_scalar::<_,serde_json::Value>(proof_sql)
                        .bind(tenant).bind(context).bind(origin).bind(sqlx::types::Json(&delivery))
                        .bind(sqlx::types::Json(json!({"observations":observations,"route_effects":[]})))
                        .fetch_one(&mut *tx).await.unwrap_err();
                    assert_eq!(error.as_database_error().unwrap().code().as_deref(),Some("AV001"));
                    sqlx::query("ROLLBACK TO SAVEPOINT missing_route").execute(&mut *tx).await.unwrap();
                    let proof:serde_json::Value=sqlx::query_scalar(proof_sql)
                        .bind(tenant).bind(context).bind(origin).bind(sqlx::types::Json(&delivery))
                        .bind(sqlx::types::Json(json!({"observations":observations,"route_effects":effects})))
                        .fetch_one(&mut *tx).await.unwrap();
                    let typed:AstroReleaseVerificationV1=serde_json::from_value(proof.clone()).unwrap();
                    assert_eq!(typed.route_effects,effects);
                    // Reobserve every actual public-mode Astro file against
                    // the admitted proof before invoking the same finalizer as
                    // production. This remains a local fixture, not HTTPS.
                    let mut observed_files=Vec::new();
                    for observation in &typed.observations {
                        let bytes=fs::read(output.join(&observation.relative_path)).unwrap();
                        assert_eq!(bytes.len() as u64,observation.byte_len);
                        assert_eq!(owner_content_hash(&bytes),observation.content_hash);
                        assert_eq!(observation.http_status,200);
                        observed_files.push((observation.relative_path.as_str(),bytes));
                    }
                    let manifest=fs::read(work.join("alegria-static-manifest.json")).unwrap();
                    assert_eq!(owner_content_hash(&manifest),prepared.delivery_manifest_hash);
                    let pages=astro_manifest_pages(&manifest,origin).unwrap();
                    let links=extract_verified_release_links(
                        origin,&delivery_key,&typed.release.verification_key,&prepared.delivery_manifest_hash,
                        &pages,observed_files.iter().map(|(path,bytes)|(*path,bytes.as_slice())),&typed.observations,
                    ).unwrap();
                    assert_eq!(links.pages.len(),snapshot.pages.len());
                    assert!(links.pages.iter().all(|page| snapshot.pages.iter().any(|source|
                        source.revision.page.page_key==page.page_node_key && source.revision.revision_id==page.revision_id)));
                    assert_eq!(links.pages.iter().any(|page|page.page_node_key=="ci-travel-paris"),!retire);
                    eprintln!("CI_NATIVE_ASTRO_GRAPH_EXTRACTOR=PASS retire={retire} persisted_transport_manifest actual_html actual_media shared_extractor");
                    let run_id=run.to_string();
                    let uri=files.media_root.join(&typed.release.release_key).to_str().unwrap().to_owned();
                    let delivery_typed:editorial_core::astro_snapshot::AstroDeliveryReceiptV1=
                        serde_json::from_value(delivery.clone()).unwrap();
                    // Refuse tampered graph evidence before any CMS or
                    // Outbox mutation, even when the delivery proof is exact.
                    let mut wrong=links.clone();
                    wrong.pages[0].html_sha256="0".repeat(64);
                    assert!(matches!(finalize_astro_site_in_tx(
                        &mut tx,tenant,context,origin,&delivery_typed,&typed,&wrong,&uri,&run_id,false,
                    ).await,Err(AstroFinalizationError::IdentityMismatch)));
                    let mut wrong=links.clone();
                    wrong.pages[0].media_files.push(PublishedMediaFileV1 {
                        relative_path:"unobserved.png".into(),content_hash:"a".repeat(64),
                    });
                    assert!(matches!(finalize_astro_site_in_tx(
                        &mut tx,tenant,context,origin,&delivery_typed,&typed,&wrong,&uri,&run_id,false,
                    ).await,Err(AstroFinalizationError::IdentityMismatch)));
                    let count:i64=sqlx::query_scalar(
                        "SELECT count(*) FROM pipeline.publishing_finalizations_v1 WHERE delivery_key=$1")
                        .bind(&delivery_key).fetch_one(&mut *tx).await.unwrap();
                    assert_eq!(count,0);
                    let base_sql="SELECT pipeline.astro_finalized_selection_v1($1,$2,$3)";
                    assert!(sqlx::query_scalar::<_,Option<serde_json::Value>>(base_sql)
                        .bind(tenant).bind(context).bind(&delivery_key).fetch_one(&mut *tx).await.unwrap().is_none());
                    assert!(finalize_astro_site_in_tx(
                        &mut tx,tenant,context,origin,&delivery_typed,&typed,&links,&uri,&run_id,false,
                    ).await.unwrap());
                    eprintln!("CI_NATIVE_ASTRO_GRAPH_PROOF_BYTES=PASS retire={retire} actual_astro_files tampered_html_denied unobserved_media_denied");
                    sqlx::query("SET CONSTRAINTS ALL IMMEDIATE").execute(&mut *tx).await.unwrap();
                    let state:(String,String,String,String)=sqlx::query_as(
                        "SELECT p.canonical_url_path,n.canonical_url_path,p.current_status,n.lifecycle_state
                         FROM site.cms_pages p JOIN site.page_nodes n USING(page_node_key) WHERE p.page_node_key='ci-travel-paris'")
                        .fetch_one(&mut *tx).await.unwrap();
                    let path=moved;
                    let status=if retire {"deprecated"} else {"published"};
                    assert_eq!(state,(path.into(),path.into(),status.into(),status.into()));
                    // Use the exact production journal recovery predicate.
                    // A retirement has no new page artifact and must still
                    // be recognized as a complete committed release.
                    assert!(postgres_store::cms_evidence::astro_finalization_matches_current_state(
                        &mut *tx,&delivery_key,&uri,
                    ).await.unwrap(),"committed Astro route release must permit journal cleanup");
                    let evidence=postgres_store::cms_evidence::read_astro_journal_evidence(
                        &mut *tx,&delivery_key,origin,context,manifest_hash,tenant,
                    ).await.unwrap().expect("exact finalized journal");
                    assert!(evidence.finalized);
                    assert_eq!(evidence.previous_delivery_key.as_deref(),
                        previous.as_ref().map(|(receipt,_,_)|receipt.delivery_key.as_str()));
                    assert_eq!(json!(evidence.observations),observations);
                    eprintln!("CI_NATIVE_ASTRO_JOURNAL_EVIDENCE=PASS retire={retire} reserved_not_finalized exact_finalization foreign_identity_denied");
                    assert!(!postgres_store::cms_evidence::astro_finalization_matches_current_state(
                        &mut *tx,&delivery_key,"/fixture/wrong-release",
                    ).await.unwrap());
                    assert!(!postgres_store::cms_evidence::astro_finalization_matches_current_state(
                        &mut *tx,&"0".repeat(64),&uri,
                    ).await.unwrap());
                    let sqlx::types::Json(history):sqlx::types::Json<AstroSiteSnapshotV1>=sqlx::query_scalar(sql)
                        .bind(tenant).bind("ci-native-travel").bind(2i64).bind(sqlx::types::Json(&selections))
                        .fetch_one(&mut *tx).await.unwrap();
                    assert!(history.route_plans.is_empty());
                    let mut applied=snapshot.published_route_plans.clone();
                    applied.extend(snapshot.route_plans.iter().cloned());
                    assert_eq!(history.published_route_plans,applied);
                    assert_eq!(history.release_route_effects(tenant).unwrap(),effects);
                    let _:serde_json::Value=sqlx::query_scalar(preflight_sql)
                        .bind(tenant).bind("ci-native-travel").bind(2i64).bind(sqlx::types::Json(&selections))
                        .bind(sqlx::types::Json(&history)).fetch_one(&mut *tx).await.unwrap();
                    assert!(!finalize_astro_site_in_tx(
                        &mut tx,tenant,context,origin,&delivery_typed,&typed,&links,&uri,&run_id,true,
                    ).await.unwrap());
                    let base:serde_json::Value=sqlx::query_scalar(base_sql)
                        .bind(tenant).bind(context).bind(&delivery_key).fetch_one(&mut *tx).await.unwrap();
                    assert_eq!(base["scope"],site_scope);
                    assert_eq!(base["pages"].as_array().unwrap().len(),selections.len());
                    for selected in &selections {
                        assert!(base["pages"].as_array().unwrap().contains(selected));
                    }
                    for (t,c) in [(tenant,"site|other"),("another-tenant",context)] {
                        assert!(sqlx::query_scalar::<_,Option<serde_json::Value>>(base_sql)
                            .bind(t).bind(c).bind(&delivery_key).fetch_one(&mut *tx).await.unwrap().is_none());
                    }
                    eprintln!("CI_ASTRO_FINALIZED_SELECTION=PASS retire={retire} scoped_exact_revisions");
                    // The original verification can recover its committed
                    // receipt without a fresh HTTP effect. The SQL test is
                    // isolated in this fixture transaction; the production
                    // reader is the same one used on Temporal reconciliation.
                    let read=postgres_store::cms_evidence::read_committed_astro_verification(
                        &mut *tx,tenant,context,origin,&run_id,&delivery_typed).await.unwrap();
                    assert_eq!(read,Some(typed.clone()));
                    for (wrong_tenant,wrong_context,wrong_origin,wrong_run) in [
                        ("foreign",context,origin,run_id.clone()),
                        (tenant,"site|other",origin,run_id.clone()),
                        (tenant,context,"https://other.example.test",run_id.clone()),
                        (tenant,context,origin,Uuid::new_v4().to_string()),
                    ] {
                        assert!(postgres_store::cms_evidence::read_committed_astro_verification(
                            &mut *tx,wrong_tenant,wrong_context,wrong_origin,&wrong_run,&delivery_typed,
                        ).await.unwrap().is_none());
                    }
                    let mut altered=delivery_typed.clone();
                    altered.release_key="foreign-release".into();
                    assert!(postgres_store::cms_evidence::read_committed_astro_verification(
                        &mut *tx,tenant,context,origin,&run_id,&altered,
                    ).await.unwrap().is_none());
                    eprintln!("CI_NATIVE_ASTRO_COMMITTED_PROOF_REPLAY=PASS retire={retire} exact_run exact_receipt wrong_scope_denied");

                    // SQL negative/positive checks above are discarded;
                    // both updates commit through the actual owner core.
                    tx.rollback().await.unwrap();
                    run_physical("deliver_verify","CI_ASTRO_JOINT_PG_HTTP=PASS",&admission,&prepared,&run_id);
                    for tested in [
                        editorial_core::astro_snapshot::DeliverAstroRelease::contract(),
                        editorial_core::astro_snapshot::VerifyAstroRelease::contract(),
                    ] {
                        gate_a_pg_evidence(&tested.reference,"native_core_sql_files_loopback_http_no_temporal");
                    }
                    let (sqlx::types::Json(receipt),sqlx::types::Json(verified)):
                        (sqlx::types::Json<editorial_core::astro_snapshot::AstroDeliveryReceiptV1>,
                         sqlx::types::Json<AstroReleaseVerificationV1>)=sqlx::query_as(
                        "SELECT r.result_payload,v.result_payload
                         FROM pipeline.publishing_delivery_receipts_v1 r
                         JOIN pipeline.publishing_verification_receipts_v1 v USING(delivery_key)
                         WHERE r.delivery_key=$1")
                        .bind(&delivery_key).fetch_one(pool).await.unwrap();
                    assert_eq!(verified.observations,typed.observations);
                    assert_eq!(verified.route_effects,typed.route_effects);
                    assert_eq!(receipt.admission,delivery_typed.admission);
                    let (delivery_typed,typed)=(receipt,verified);
                    let mut committed=pool.acquire().await.unwrap();
                    assert!(postgres_store::cms_evidence::astro_finalization_matches_current_state(
                        &mut committed,&delivery_key,&uri,
                    ).await.unwrap());
                    assert_eq!(postgres_store::cms_evidence::read_committed_astro_verification(
                        &mut committed,tenant,context,origin,&run_id,&delivery_typed,
                    ).await.unwrap().as_ref(),Some(&typed));
                    let outbox_count:i64=sqlx::query_scalar(
                        "SELECT count(*) FROM system.sync_outbox WHERE run_id=$1
                         AND event_type IN ('seo_page_published','seo_page_deprecated')")
                        .bind(&run_id).fetch_one(&mut *committed).await.unwrap();
                    assert_eq!(outbox_count,(snapshot.pages.len()+usize::from(retire)) as i64);
                    if let Some((prior,prior_proof,prior_run))=&previous {
                        assert_eq!(postgres_store::cms_evidence::read_committed_astro_verification(
                            &mut committed,tenant,context,origin,prior_run,prior,
                        ).await.unwrap().as_ref(),Some(prior_proof));
                        // The unchanged city revision belongs to both
                        // immutable releases, with separate physical identity.
                        let artifacts:Vec<(String,String)>=sqlx::query_as(
                            "SELECT manifest_json->>'native_delivery_key',artifact_uri
                             FROM site.publish_artifacts WHERE page_node_key='ci-travel-cities'
                               AND revision_id=$1 AND artifact_type='static_manifest'
                             ORDER BY created_at,artifact_key")
                            .bind(&city_revision).fetch_all(&mut *committed).await.unwrap();
                        assert_eq!(artifacts.len(),if retire {3} else {2});
                        assert!(artifacts.contains(&(prior.delivery_key.clone(),
                            files.media_root.join(&prior.release_key).to_str().unwrap().to_owned())));
                        assert!(artifacts.contains(&(delivery_key.clone(),uri.clone())));
                        eprintln!("CI_NATIVE_ASTRO_REUSED_REVISION=PASS sequential_immutable_release_artifacts");
                        eprintln!("CI_NATIVE_ASTRO_JOURNAL_SUCCESSOR=PASS retire={retire} exact_predecessor old_journal_denied historical_receipt_retained committed_sequential_releases");
                    }
                    drop(committed);
                    previous=Some((delivery_typed,typed,run_id));
                    assert!(!files.media_root.join("public").exists());
                    eprintln!("CI_NATIVE_ASTRO_ROUTE_FINALIZATION_SQL=PASS retire={retire} signed_prepare exact_route_proof canonical_cms outbox replay retained_history no_external_effect");
                }
                    // Resolve historical observations against two actual,
                    // separately finalized Astro releases. The same city
                    // revision is present in all releases; association must
                    // follow the observation instant and immutable delivery,
                    // not whichever release is current when queried.
                    let releases:Vec<(String,f64,f64,sqlx::types::Json<serde_json::Value>)>=sqlx::query_as(
                        "SELECT d.delivery_key,
                                extract(epoch FROM d.reserved_at)::double precision,
                                extract(epoch FROM f.finalized_at)::double precision,
                                f.published_links_v1
                         FROM pipeline.publishing_delivery_attempts_v1 d
                         JOIN pipeline.publishing_release_admissions_v1 a USING(admission_key)
                         JOIN pipeline.publishing_finalizations_v1 f USING(delivery_key)
                         WHERE d.origin=$1 AND a.tenant_id=$2 AND a.context_key=$3
                         ORDER BY d.reserved_at,d.delivery_key")
                        .bind(origin).bind(tenant).bind(context).fetch_all(pool).await.unwrap();
                    assert_eq!(releases.len(),3,"first release plus two sequential Astro releases");
                    let first_at=releases[0].2.ceil() as i64;
                    let second_at=releases[1].2.ceil() as i64;
                    assert!((first_at+1) as f64<=releases[1].1,
                        "first release needs a full observation second before its successor");
                    assert!((second_at+1) as f64<=releases[2].1,
                        "second release needs a full observation second before its successor");
                    let first_links=&releases[0].3.0;
                    let second_links=&releases[1].3.0;
                    assert_eq!(first_links["origin"],origin);
                    assert_eq!(second_links["origin"],origin);
                    let first_page=first_links["pages"].as_array().unwrap().iter()
                        .find(|page|page["page_node_key"]=="ci-travel-cities").unwrap();
                    let second_page=second_links["pages"].as_array().unwrap().iter()
                        .find(|page|page["page_node_key"]=="ci-travel-cities").unwrap();
                    assert_eq!(first_page["canonical_url_path"],second_page["canonical_url_path"]);
                    assert_eq!(first_page["revision_id"],city_revision);
                    assert_eq!(second_page["revision_id"],city_revision);
                    let subject=format!("{}{}",origin,first_page["canonical_url_path"].as_str().unwrap());
                    for (release,links,page,at,basis) in [
                        (&releases[0],first_links,first_page,first_at,"confirmed_http_probe"),
                        (&releases[1],second_links,second_page,second_at,"confirmed_google_page_speed"),
                    ] {
                        let association:serde_json::Value=sqlx::query_scalar(
                            "SELECT pipeline.monitoring_revision_at_v1($1,$2,$3,$4,$5)")
                            .bind(tenant).bind(context).bind(&subject).bind(at).bind(basis)
                            .fetch_one(pool).await.unwrap();
                        assert_eq!(association["kind"],"associated","{association}");
                        assert_eq!(association["origin"],origin);
                        assert_eq!(association["delivery_key"],release.0);
                        assert_eq!(association["verification_key"],links["verification_key"]);
                        assert_eq!(association["candidate_hash"],links["candidate_hash"]);
                        assert_eq!(association["page_node_key"],page["page_node_key"]);
                        assert_eq!(association["revision_id"],page["revision_id"]);
                        assert_eq!(association["html_sha256"],page["html_sha256"]);
                    }
                    let unconfirmed:serde_json::Value=sqlx::query_scalar(
                        "SELECT pipeline.monitoring_revision_at_v1($1,$2,$3,$4,'caller_supplied')")
                        .bind(tenant).bind(context).bind(&subject).bind(first_at)
                        .fetch_one(pool).await.unwrap();
                    assert_eq!(unconfirmed["kind"],"unconfirmed_observation");
                    eprintln!("CI_NATIVE_MONITORING_REVISION_ASSOCIATION=PASS actual_first_second_releases exact_page_revision delivery_verification_html_proof historical_instant http_probe google_pagespeed caller_supplied_refusal");
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=route_finalization");
                eprintln!("CI_SITE_WORKSPACE_PHASE_BEGIN=research_and_source");
                Box::pin(async {
                // Fresh independent catalog read, no manual scope hash.
                let catalog_id=Uuid::new_v4().to_string();
                let catalog=SourceCatalogReadV1 {scope:scope.clone(),selection:SourceCatalogSelectionV1::ListSnapshots {
                    source_key:None,filter:None,after:None,limit:10}};
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&catalog_id,
                    json!({"operation":ReadSourceCatalog::contract().reference,"input":catalog})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&catalog_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let actual:SourceCatalogReadResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                let SourceCatalogReadResultV1::Listed {sources,next_after}=actual else {
                    panic!("expected newly imported source");
                };
                assert_eq!(sources.len(),4,"authored material and the imported PDF, DOCX and XLSX");
                let authored_key=format!("authored:{}",material.source_key());
                let authored=sources.iter().find(|source|source.reference.source_key==authored_key).unwrap();
                assert_eq!(authored.reference.snapshot_ref,material.snapshot_key());
                assert_eq!(authored.observation_count,1);
                for prefix in ["media-pdf:","media-office:docx:","media-office:xlsx:"] {
                    let source=sources.iter().find(|source|matches!(&source.provenance,
                        truth_domain::source_catalog::SourceProvenanceV1::Authored {
                            origin:truth_domain::authored_source::AuthoredSourceOriginV1::SuppliedDocument,origin_reference,..}
                            if origin_reference.starts_with(prefix))).unwrap();
                    assert_eq!(source.observation_count,1);
                }
                assert_eq!(next_after,None);
                // The recorded expert/author remains the authenticated
                // workspace principal, not the site key or the SQL login.
                use truth_domain::research_questions::{
                    ResearchQuestionCommitV1, ResearchQuestionCommitResultV1,
                    ResearchQuestionStateV1, ResearchQuestionQueryV1,
                    ResearchQuestionViewV1, ResearchQuestionPageV1,
                };
                let question=ResearchQuestionCommitV1 {
                    scope:scope.clone(),question_key:"city-reference".into(),
                    expected_revision:0,revision:1,question:"Which reference identifies the city?".into(),
                    state:ResearchQuestionStateV1::Open,reason:"Research the newly supplied guide".into(),
                };
                let question_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&question_id,
                    json!({"operation":CommitResearchQuestion::contract().reference,"input":question.clone()})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&question_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let result:ResearchQuestionCommitResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                let ResearchQuestionCommitResultV1::Recorded {record}=result else {
                    panic!("expected new workspace question");
                };
                assert_eq!(record.commit,question);
                assert_eq!(record.recorded_by,"ci-native-principal");
                let query_id=Uuid::new_v4().to_string();
                let query=ResearchQuestionQueryV1 {
                    scope:scope.clone(),question_key:Some(question.question_key.clone()),
                    view:ResearchQuestionViewV1::History,after:None,limit:10,
                };
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&query_id,
                    json!({"operation":QueryResearchQuestions::contract().reference,"input":query})).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&query_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let result:ResearchQuestionPageV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(result.records,vec![record]);
                assert_eq!(result.next_after,None);
                eprintln!("CI_NATIVE_WORKSPACE_RESEARCH=PASS authenticated_principal exact_saved_revision");
                // Real admitted SQL dispatch boundary, without sending to
                // Voyage. The installed workspace budget is deliberately zero.
                // All three provider operations must reach the transport
                // boundary for the owned topic and refuse a paid reservation.
                use truth_domain::vector_embedding_contract::{
                    ComputeEmbeddings,EmbeddingRequestV1,EmbeddingCorpusV1,EmbeddingTextV1,
                    EmbeddingProfileV1,EmbeddingModelV1,EmbeddingDimensionV1,EmbeddingModeV1,
                };
                use truth_domain::vector_rerank::{RerankDocuments,RerankRequestV1,RerankModelV1,RerankDocumentV1};
                use truth_domain::vector_multimodal::{
                    ComputeMultimodal,MultimodalContentV1,MultimodalItemV1,MultimodalModelV1,
                    MultimodalProfileV1,MultimodalRequestV1,
                };
                let embedding=EmbeddingRequestV1 {
                    scope:scope.clone(),
                    profile:EmbeddingProfileV1 {model:EmbeddingModelV1::Voyage4,
                        dimension:EmbeddingDimensionV1::D256,mode:EmbeddingModeV1::Query},
                    corpus:EmbeddingCorpusV1::Text {items:vec![EmbeddingTextV1 {
                        key:"query".into(),text:"city reference".into(),source:None,
                    }]},
                };
                let rank=RerankRequestV1 {
                    scope:scope.clone(),model:RerankModelV1::Rerank3,query:"city".into(),
                    documents:vec![RerankDocumentV1 {key:"guide".into(),text:"City guide".into(),source:None}],
                };
                let multimodal=MultimodalRequestV1 {
                    scope:scope.clone(),profile:MultimodalProfileV1 {
                        model:MultimodalModelV1::VoyageMultimodal35,
                        dimension:EmbeddingDimensionV1::D1024,mode:EmbeddingModeV1::Document,
                    },
                    items:vec![MultimodalItemV1 {key:"guide".into(),content:vec![
                        MultimodalContentV1::Text {text:"City guide".into()},
                    ]}],
                };
                for (contract,body,case) in [
                    (ComputeEmbeddings::contract(),json!(embedding),"embedding"),
                    (RerankDocuments::contract(),json!(rank),"rerank"),
                    (ComputeMultimodal::contract(),json!(multimodal),"multimodal"),
                ] {
                    let entry=vector_document["entries"].as_array().unwrap().iter().find(|e|
                        e["contract"]==serde_json::to_value(&contract).unwrap()).unwrap();
                    let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
                    let mut routes=TrustedRouteCatalog::default();
                    routes.register(contract.clone(),route).unwrap();
                    for owned in [true,false] {
                        let mut body=body.clone();
                        if !owned {body["scope"]=json!(schema_scope);}
                        let input=serde_json::to_vec(&body).unwrap();
                        let run=Uuid::new_v4();
                        let parent_run=Uuid::new_v4().to_string();
                        let child_run=Uuid::new_v4().to_string();
                        let dispatch=blake3::hash(run.as_bytes()).to_hex().to_string();
                        let (plan,_)=operation_protocol::compile_unadmitted_inline_step_v1(
                            &routes,tenant,&run.to_string(),&contract.reference,&input).unwrap();
                        let instance=plan.plan.nodes[0].instance.as_str();
                        let parent=serde_json::to_vec(&plan).unwrap();
                        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                            .bind(run).bind(workspace).bind("ci-native-principal")
                            .bind(&parent).fetch_one(&policy_start_pg).await.unwrap());
                        for can_send in [false,true] {
                            let state=match case {
                                "embedding"=>{
                                    let request:EmbeddingRequestV1=serde_json::from_value(body.clone()).unwrap();
                                    let ids=serde_json::to_value(request.identities(tenant).unwrap()).unwrap();
                                    let found=sqlx::query_scalar::<_,Value>(
                                        "SELECT pipeline.find_knowledge_embedding_reuse_v1($1,$2,$3,$4,$5,$6)")
                                        .bind(run).bind(&parent_run).bind(&parent).bind(instance)
                                        .bind(&input).bind(sqlx::types::Json(ids)).fetch_all(&vector_owner_pg).await;
                                    if owned {assert!(found.unwrap().is_empty());} else {assert!(found.is_err());}
                                    sqlx::query_scalar::<_,String>(
                                        "SELECT state FROM pipeline.begin_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                                        .bind(run).bind(instance).bind(&parent_run).bind(&child_run).bind(&dispatch)
                                        .bind(&parent).bind(&input).bind("voyage-4").bind(can_send)
                                        .bind(sqlx::types::Json(body.clone())).fetch_one(&vector_owner_pg).await
                                }
                                "rerank"=>sqlx::query_scalar::<_,String>(
                                    "SELECT state FROM pipeline.begin_knowledge_rerank_v1($1,$2,$3,$4,$5,$6,$7,$8)")
                                    .bind(run).bind(instance).bind(&parent_run).bind(&child_run).bind(&dispatch)
                                    .bind(&parent).bind(&input).bind(can_send).fetch_one(&vector_owner_pg).await,
                                "multimodal"=>{
                                    let request:MultimodalRequestV1=serde_json::from_value(body.clone()).unwrap();
                                    let ids=serde_json::to_value(request.identities(tenant).unwrap()).unwrap();
                                    sqlx::query_scalar::<_,String>(
                                        "SELECT state FROM pipeline.begin_knowledge_multimodal_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                                        .bind(run).bind(instance).bind(&parent_run).bind(&child_run).bind(&dispatch)
                                        .bind(&parent).bind(&input).bind(&input)
                                        .bind(ids).bind(can_send).fetch_one(&vector_owner_pg).await
                                }
                                _=>unreachable!(),
                            };
                            if owned && !can_send {
                                assert_eq!(state.unwrap(),"transport_unavailable","{case}");
                            } else {
                                assert!(state.is_err(),"{case} owned={owned} can_send={can_send}");
                            }
                        }
                        let reservations:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.knowledge_vector_paid_dispatches_v2 WHERE run_id=$1")
                            .bind(run).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(reservations,0);
                    }
                }
                eprintln!("CI_WORKSPACE_VOYAGE_ADMISSION=PASS three_operations exact_topic foreign_denied zero_budget no_provider");

                // SQL-only capability proof: native Web and raw registration
                // use the installed workspace policy. These identifiers and
                // snapshot bytes are NOT successful HTTPS or Temporal History.
                use web_fetch_contracts::{WebFetchRequestV1,WebPageSnapshotV1,WebPublicPageFetchV1};
                use source_section_contracts::raw_source_registration::{RawSourceCaptureV1,RegisterRawSourceV1};
                use postgres_store::raw_snapshot_write::{insert_raw_snapshot_in_tx,RawSnapshotWrite,RawSectionWrite,RawSnapshotTime,RawSnapshotBody};
                let mut source_routes=TrustedRouteCatalog::default();
                for contract in [WebPublicPageFetchV1::contract(),RegisterRawSourceV1::contract()] {
                    let route=PinnedOwnerRouteV1 {
                        operation:contract.reference.clone(),owner:contract.owner.clone(),
                        contract_hash:contract.fingerprint().unwrap(),
                        workflow_type:operation_protocol::OWNER_OPERATION_CHILD_TYPE_V1.into(),
                        task_queue:"ci-sql-only-source-owner".into(),build_id:build.clone(),
                    };
                    source_routes.register(contract,route).unwrap();
                }
                let fetch=WebFetchRequestV1 {
                    tenant_id:tenant.into(),source_url:"https://example.org/".into(),
                    allowed_hosts:BTreeSet::from(["example.org".into()]),
                    max_response_bytes:1024,max_redirects:1,timeout_seconds:5,
                };
                let fetch_input=serde_json::to_vec(&fetch).unwrap();
                let fetch_run=Uuid::new_v4();
                let fetch_parent=Uuid::new_v4().to_string();
                let fetch_child=Uuid::new_v4().to_string();
                let fetch_dispatch=owner_content_hash(fetch_child.as_bytes());
                let (fetch_plan,_)=operation_protocol::compile_unadmitted_inline_step_v1(
                    &source_routes,tenant,&fetch_run.to_string(),
                    &WebPublicPageFetchV1::contract().reference,&fetch_input).unwrap();
                let fetch_parent_bytes=serde_json::to_vec(&fetch_plan).unwrap();
                assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                    .bind(fetch_run).bind(workspace).bind("ci-native-principal")
                    .bind(&fetch_parent_bytes).fetch_one(&policy_start_pg).await.unwrap());
                type WebDecision=(String,Option<Uuid>,Option<Vec<u8>>);
                let begin=||sqlx::query_as::<_,WebDecision>(
                    "SELECT state,send_permit,result FROM pipeline.begin_web_owner_effect_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                    .bind(fetch_run).bind("one_step").bind(tenant).bind("web.public_page.fetch")
                    .bind(&fetch_parent).bind(&fetch_child).bind(&fetch_dispatch)
                    .bind(&fetch_parent_bytes).bind(&fetch_input);
                // Installed workspace permission is not an egress policy.
                assert!(begin().fetch_one(&web_owner_pg).await.is_err());
                sqlx::query("INSERT INTO pipeline.web_owner_policies_v1
                    (role_name,tenant_id,operation_id,allowed_hosts,max_response_bytes,max_redirects,
                     timeout_seconds,max_pages,max_depth,max_total_bytes,max_total_seconds,expires_at)
                    VALUES($1::name,$2,'web.public_page.fetch',ARRAY['example.org'],1024,1,5,1,0,1024,5,
                    clock_timestamp()+interval '10 minutes')")
                    .bind(web_owner).bind(tenant).execute(&pg.pool).await.unwrap();
                let first=begin().fetch_one(&web_owner_pg).await.unwrap();
                assert_eq!(first.0,"started");
                assert!(first.2.is_none());
                let nonce=first.1.expect("one permit");
                assert_eq!(begin().fetch_one(&web_owner_pg).await.unwrap(),("uncertain".into(),None,None));
                let html="<h1>City</h1><p>City museum fee is 35 EUR</p>";
                let quote="City museum fee is 35 EUR";
                let snapshot=WebPageSnapshotV1 {
                    tenant_id:tenant.into(),snapshot_key:"ci-sql-only".into(),
                    evidence_key:"ci-sql-only".into(),source_url:fetch.source_url.clone(),
                    final_url:fetch.source_url.clone(),content_hash:owner_content_hash(html.as_bytes()),
                    captured_at_utc:"2026-12-04T00:00:00Z".into(),body_bytes:html.len() as u32,
                    robots_evidence_hash:"a".repeat(64),redirect_chain_hash:"b".repeat(64),
                };
                let fixture=serde_json::to_vec(&snapshot).unwrap();
                let capture_sha:String=sqlx::query_scalar("SELECT pipeline.confirm_web_owner_effect_v1($1,$2,$3)")
                    .bind(&fetch_dispatch).bind(nonce).bind(&fixture).fetch_one(&web_owner_pg).await.unwrap();
                assert_eq!(begin().fetch_one(&web_owner_pg).await.unwrap(),("confirmed".into(),None,Some(fixture.clone())));
                let topic_context="topic|ci-native-travel|cities";
                let foreign_context="topic|furniture-shop|warranty";
                for target in [workspace,foreign_context,topic_context] {
                    let locator=RawSourceCaptureV1 {
                        context_key:target.into(),capture_dispatch_key:fetch_dispatch.clone(),
                        source_url:fetch.source_url.clone(),content_hash:snapshot.content_hash.clone(),
                    };
                    let input=serde_json::to_vec(&locator).unwrap();
                    let run=Uuid::new_v4();
                    let parent_run=Uuid::new_v4().to_string();
                    let child_run=Uuid::new_v4().to_string();
                    let dispatch=owner_content_hash(child_run.as_bytes());
                    let (plan,_)=operation_protocol::compile_unadmitted_inline_step_v1(
                        &source_routes,tenant,&run.to_string(),&RegisterRawSourceV1::contract().reference,&input).unwrap();
                    let parent=serde_json::to_vec(&plan).unwrap();
                    assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                        .bind(run).bind(workspace).bind("ci-native-principal").bind(&parent)
                        .fetch_one(&policy_start_pg).await.unwrap());
                    type Capture=(String,Uuid,String,String,String,Vec<u8>,String,String,String);
                    let read=sqlx::query_as::<_,Capture>(
                        "SELECT * FROM pipeline.read_raw_source_capture_v1($1,$2,$3,$4,$5,$6)")
                        .bind(run).bind("one_step").bind(tenant).bind(&parent_run)
                        .bind(&parent).bind(&input).fetch_one(&raw_owner_pg).await;
                    if target!=topic_context {
                        let error=read.expect_err("workspace or foreign topic cannot own this registration");
                        assert_eq!(error.as_database_error().and_then(|e|e.code()).as_deref(),Some("AV001"));
                        let stored:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.raw_source_registration_receipts_v1 WHERE run_id=$1")
                            .bind(run).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(stored,0);
                        continue;
                    }
                    let captured=read.unwrap();
                    assert_eq!(captured.1,fetch_run);
                    assert_eq!(captured.5,fixture);
                    assert_eq!(captured.6,capture_sha);
                    type Registered=(Uuid,i64,Vec<i64>,String);
                    let record=|page:Option<i64>|sqlx::query_as::<_,Registered>(
                        "SELECT * FROM pipeline.record_raw_source_registration_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)")
                        .bind(run).bind("one_step").bind(tenant).bind(&parent_run)
                        .bind(&child_run).bind(&dispatch).bind(&parent).bind(&input).bind(page);
                    let observation=json!({"capture_dispatch_key":fetch_dispatch,
                        "capture_sha256":capture_sha,"registration_dispatch_key":dispatch});
                    let trace=json!({"fixture":"SQL-only, not captured"});
                    let redirect_chain=vec![fetch.source_url.clone()];
                    let quote_hash=owner_content_hash(quote.as_bytes());
                    let sections=[RawSectionWrite{heading_path:"City",heading_level:1,
                        section_order:0,section_type:"fees",content_md:quote,content_hash:&quote_hash}];
                    let write=RawSnapshotWrite {
                        captured_at:RawSnapshotTime::CapturedUtc(&snapshot.captured_at_utc),
                        source_url:&fetch.source_url,domain:"example.org",dtype:"organic_competitor",
                        status_code:200,content_type:"text/html",final_url:&snapshot.final_url,
                        redirect_chain:&redirect_chain,robots_trace:&trace,source_observation:&observation,
                        title:"City",meta_desc:"",canonical:"",word_count:3,content:&trace,
                        body:RawSnapshotBody::Html(html),sections:&sections,
                    };
                    let mut tx=raw_owner_pg.begin().await.unwrap();
                    assert!(record(None).fetch_optional(&mut *tx).await.unwrap().is_none());
                    let inserted=insert_raw_snapshot_in_tx(&mut tx,&write).await.unwrap();
                    let recorded=record(Some(inserted.page_id)).fetch_one(&mut *tx).await.unwrap();
                    tx.commit().await.unwrap();
                    assert_eq!(record(None).fetch_one(&raw_owner_pg).await.unwrap(),recorded);
                    assert_eq!(recorded.1,inserted.page_id);
                    assert_eq!(recorded.2,inserted.section_ids);
                    let stored:(String,String)=sqlx::query_as(
                        "SELECT r.context_key,b.context_key FROM pipeline.raw_source_registration_receipts_v1 r
                         JOIN pipeline.operation_dag_business_runs_v1 b ON b.run_id=r.run_id WHERE r.run_id=$1")
                        .bind(run).fetch_one(&pg.pool).await.unwrap();
                    assert_eq!(stored,(topic_context.to_owned(),workspace.to_owned()));
                    assert!(sqlx::query("UPDATE pipeline.raw_source_registration_receipts_v1 SET context_key=$1 WHERE run_id=$2")
                        .bind(foreign_context).bind(run).execute(&pg.pool).await.is_err());
                    let identity=json!({"source_key":snapshot.final_url,
                        "snapshot_ref":format!("pg-page:{}:{}",inserted.page_id,inserted.content_hash),
                        "section_id":inserted.section_ids[0].to_string()});
                    for (target,read_tenant,expected) in [
                        (topic_context,tenant,true),(workspace,tenant,false),
                        (foreign_context,tenant,false),(topic_context,"foreign-tenant",false),
                    ] {
                        let rows:sqlx::types::Json<Value>=sqlx::query_scalar(
                            "SELECT pipeline.source_catalog_rows_v1($1,$2,$3,$4,NULL,NULL,2)")
                            .bind(target).bind(read_tenant).bind(&snapshot.final_url)
                            .bind(identity["snapshot_ref"].as_str().unwrap()).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(rows.0.as_array().unwrap().len(),if expected {1} else {0});
                        let observed:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.source_observation_rows_v1($1,$2,$3)")
                            .bind(target).bind(read_tenant).bind(&snapshot.final_url).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(observed,if expected {1} else {0});
                        let resolved:sqlx::types::Json<Value>=sqlx::query_scalar(
                            "SELECT pipeline.resolve_knowledge_source_section_v1($1,$2,$3,$4)")
                            .bind(target).bind(read_tenant).bind(sqlx::types::Json(json!(scope)))
                            .bind(sqlx::types::Json(identity.clone())).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(!resolved.0["captured"].is_null(),expected);
                        if expected {assert_eq!(resolved.0["captured"]["text"],quote);}
                    }
                }
                eprintln!("CI_WORKSPACE_RAW_SOURCE_SQL=PASS one_web_permit exact_target receipt_reuse foreign_denied source_catalog_history_section no_live_capture");
                let counts:(i64,i64,i64)=sqlx::query_as(
                    "SELECT (SELECT count(*) FROM pipeline.site_architect_execution_policies_v1 WHERE context_key IN ($1,$2)),
                            (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$3),
                            (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$3)")
                    .bind("site|ci-native-travel").bind("topic|ci-native-travel|cities")
                    .bind(Uuid::parse_str(&dag_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(counts,(0,0,0));
                eprintln!("CI_NATIVE_SITE_WORKSPACE=PASS second_site topic schema source signed_dag independent_catalog no_subject_grants");
                }).await;
                eprintln!("CI_SITE_WORKSPACE_PHASE_END=research_and_source");
        }).await;
        return;
    }

    // Independent read fixture: deliberately not the scope just built by
    // planning.commit. Existing persisted rows require no prior Workflow.
    let read_signature=truth_domain::site_scope::derive_scope(
        "ci-existing-read-site","en-US","ES","tourist","standard"
    ).unwrap().scope_signature;
    sqlx::query("INSERT INTO site.site_scopes(scope_signature,market,locale,country_code,visa_type,applicant_profile,context_key,page_count)
        VALUES($1,'ci-existing-read-site','en-US','ES','tourist','standard',$2,2)")
        .bind(&read_signature).bind(context).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO site.page_nodes(page_node_key,scope_signature,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state)
        VALUES('read-a',$1,'hub_page','informational','a','/a/','planned'),
              ('read-b',$1,'hub_page','informational','b','/b/','planned')")
        .bind(&read_signature).execute(&pg.pool).await.unwrap();
    let source="https://existing-evidence.example.test/document";
    let quote="A recorded candidate may require review.";
    let source_hash=owner_content_hash(quote.as_bytes());
    sqlx::query("INSERT INTO kb.sources(source_key,source_type,source_label,trust_level)
        VALUES($1,'government','Independent fixture',5)")
        .bind(source).execute(&pg.pool).await.unwrap();
    let page_id:i64=sqlx::query_scalar("INSERT INTO raw.pages(url,domain,dtype,tenant_id,content_hash)
        VALUES($1,'existing-evidence.example.test','government',$2,$3) RETURNING id")
        .bind(source).bind(tenant).bind(&source_hash).fetch_one(&pg.pool).await.unwrap();
    let section_id:i64=sqlx::query_scalar("INSERT INTO raw.sections(page_id,content_md,content_hash,tenant_id)
        VALUES($1,$2,$3,$4) RETURNING id")
        .bind(page_id).bind(quote).bind(&source_hash).bind(tenant).fetch_one(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO kb.concepts(concept_key,concept_type) VALUES('ci-existing-rule','rule')")
        .execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO extracted.rule_candidates
        (rule_candidate_id,context_key,raw_section_id,role,concept_canonical_key,
         raw_mention,confidence,evidence_section_id,evidence_quote,span_start,span_end,
         source_key,source_snapshot_hash,llm_provider,llm_model,prompt_version,epistemic_status,tenant_id)
        VALUES('read-candidate',$1,$2,'STEP','ci-existing-rule','candidate',0.98,$2,$3,0,$4,$5,$6,
               'chat_manual','fixture','fixture@1','needs_hitl',$7)")
        .bind(context).bind(section_id).bind(quote).bind(quote.len() as i32)
        .bind(source).bind(&source_hash).bind(tenant).execute(&pg.pool).await.unwrap();
    sqlx::query("INSERT INTO verified.rule_instances
        (rule_instance_id,context_key,rule_type_key,concept_key,role_type,status,source_key,
         evidence_section_id,evidence_quote,span_start,span_end,source_snapshot_hash)
        VALUES('read-rule',$1,'step','ci-existing-rule','step','pending',$2,$3,$4,0,$5,$6)")
        .bind(context).bind(source).bind(section_id).bind(quote).bind(quote.len() as i32)
        .bind(&source_hash).execute(&pg.pool).await.unwrap();
    let observation_scope=ObservationScopeV1 {tenant_id:tenant.into(),context_key:context.into()};
    let site_request=|after:Option<String>| SiteStateRequestV1 {
        tenant_id:tenant.into(),
        scope:PlanningScopeV1::Visa(planning_contracts::VisaPlanningScopeV1 {
            market:"ci-existing-read-site".into(),locale:"en-US".into(),
            country_code:"ES".into(),visa_type:"tourist".into(),applicant_profile:"standard".into(),
            raw_scope_tuple:None,scope_signature:None,
        }),
        page:ObservationPageV1 {after,limit:1},
    };
    let evidence_request=|kind| KnowledgeEvidenceQueryV1 {
        scope:observation_scope.clone(),kind,page:ObservationPageV1 {after:None,limit:10},
    };
    let mut schema_v2=schema_v1.clone();
    schema_v2.revision=2;
    schema_v2.entity_types.push("chair".into());
    let schema_read=|version| serde_json::to_vec(&KnowledgeSchemaReadRequestV1 {
        scope:schema_scope.clone(),schema_key:"warranty".into(),version,
    }).unwrap();
    let schema_commit=|schema:KnowledgeSchemaV1| serde_json::to_vec(&KnowledgeSchemaCommitRequestV1 {
        expected_revision:schema.revision-1,schema,
    }).unwrap();
    let project=SiteProjectV1 {site_key:"ci-new-catalog".into(),revision:1,title:"Catalog".into(),purpose:"Independent product catalog".into(),locales:vec!["en".into()]};
    let mut project_v2=project.clone();
    project_v2.revision=2;
    project_v2.title="Catalog revised".into();
    let project_commit=|p:SiteProjectV1| serde_json::to_vec(&SiteProjectCommitV1 {tenant_id:tenant.into(),expected_revision:p.revision-1,project:p}).unwrap();
    let project_list=serde_json::to_vec(&SiteProjectListV1 {tenant_id:tenant.into(),site_key:None,revision:None,after:None,limit:10}).unwrap();
    let new_topic=SiteTopicV1 {site_key:project.site_key.clone(),topic_key:"support".into(),revision:1,title:"Support".into(),purpose:"Product support knowledge".into()};
    let mut new_topic_v2=new_topic.clone();
    new_topic_v2.revision=2;
    new_topic_v2.title="Product support".into();
    let topic_commit=|t:SiteTopicV1| serde_json::to_vec(&SiteTopicCommitV1 {tenant_id:tenant.into(),expected_revision:t.revision-1,topic:t}).unwrap();
    let new_topic_v3=SiteTopicV1 {revision:3,purpose:"Troubleshooting".into(),..new_topic_v2.clone()};
    // A second site can independently create the same topic key at revision one.
    let repairs_topic=SiteTopicV1 {site_key:"ci-repairs".into(),topic_key:new_topic.topic_key.clone(),
        revision:1,title:"Repairs".into(),purpose:"Repair guides".into()};
    let repairs_create=serde_json::to_vec(&TopicRevisionPatch {tenant_id:tenant.into(),
        site_key:repairs_topic.site_key.clone(),topic_key:repairs_topic.topic_key.clone(),
        expected_revision:0,title:Some(repairs_topic.title.clone()),purpose:Some(repairs_topic.purpose.clone())}).unwrap();
    let topic_edit=serde_json::to_vec(&TopicRevisionPatch {tenant_id:tenant.into(),
        site_key:project.site_key.clone(),topic_key:new_topic.topic_key.clone(),
        expected_revision:2,title:None,purpose:Some(new_topic_v3.purpose.clone())}).unwrap();
    let topic_list=serde_json::to_vec(&SiteTopicListV1 {tenant_id:tenant.into(),site_key:project.site_key.clone(),topic_key:None,revision:None,after:None,limit:10}).unwrap();
    let new_scope=KnowledgeScopeV1 {tenant_id:tenant.into(),site_key:project.site_key.clone(),topic_key:new_topic.topic_key.clone()};
    let new_schema_read=serde_json::to_vec(&KnowledgeSchemaReadRequestV1 {
        scope:new_scope,schema_key:"support".into(),version:KnowledgeSchemaVersionV1::Current,
    }).unwrap();
    let identity=serde_json::json!({"tenant_id":tenant,"site_key":"ci-repairs","settings":{
        "title":"Catalog","purpose":"Maintain appliances","audience":"Home owners",
        "visitor_tasks":["Find a repair guide"],"markets":["GB"],"locales":["en"]}});
    let mut invalid_creation=identity.clone();
    invalid_creation["expected_revision"]=serde_json::json!(0);
    assert!(serde_json::from_value::<SiteIdentitySpec>(invalid_creation).is_err());
    let mut conflicting=identity.clone();
    conflicting["settings"]["purpose"]=serde_json::json!("Another purpose");
    let edit=serde_json::json!({"tenant_id":tenant,"site_key":"ci-repairs","expected_revision":1,"markets":["CA"]});
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=scoped_reads_and_schema");
    Box::pin(async {
    for (contract,bytes,case) in [
        (ListSiteProjects::contract(),project_list.clone(),"project_empty"),
        (CommitSiteProject::contract(),project_commit(project.clone()),"project_create"),
        (CommitSiteProject::contract(),project_commit(project_v2.clone()),"project_update"),
        (ListSiteProjects::contract(),serde_json::to_vec(&SiteProjectListV1 {
            tenant_id:tenant.into(),site_key:Some(project.site_key.clone()),revision:Some(1),
            after:None,limit:10}).unwrap(),"project_exact_1"),
        (ListSiteProjects::contract(),serde_json::to_vec(&SiteProjectListV1 {
            tenant_id:tenant.into(),site_key:Some(project.site_key.clone()),revision:Some(99),
            after:None,limit:10}).unwrap(),"project_missing_revision"),
        (CommitSiteProject::contract(),project_commit(project.clone()),"project_conflict"),
        (ListSiteProjects::contract(),project_list.clone(),"project_list"),
        (CreateSiteProject::contract(),serde_json::to_vec(&identity).unwrap(),"project_identity"),
        (EditSiteProject::contract(),serde_json::to_vec(&edit).unwrap(),"project_edit"),
        (CreateSiteProject::contract(),serde_json::to_vec(&identity).unwrap(),"project_retry"),
        (CreateSiteProject::contract(),serde_json::to_vec(&conflicting).unwrap(),"project_key_conflict"),
        (EditSiteProject::contract(),serde_json::to_vec(&edit).unwrap(),"project_stale_conflict"),
        (ReadSiteOverview::contract(),serde_json::to_vec(&serde_json::json!({
            "tenant_id":tenant,"site_key":"ci-repairs"})).unwrap(),"site_identity"),
        (ListSiteTopics::contract(),topic_list.clone(),"topic_empty"),
        (CommitSiteTopic::contract(),topic_commit(new_topic.clone()),"topic_create"),
        (CommitSiteTopic::contract(),topic_commit(new_topic_v2.clone()),"topic_update"),
        (ListSiteTopics::contract(),serde_json::to_vec(&SiteTopicListV1 {
            tenant_id:tenant.into(),site_key:project.site_key.clone(),topic_key:Some(new_topic.topic_key.clone()),
            revision:Some(1),after:None,limit:10}).unwrap(),"topic_exact_1"),
        (ListSiteTopics::contract(),serde_json::to_vec(&SiteTopicListV1 {
            tenant_id:tenant.into(),site_key:project.site_key.clone(),topic_key:Some(new_topic.topic_key.clone()),
            revision:Some(99),after:None,limit:10}).unwrap(),"topic_missing_revision"),
        (CommitSiteTopic::contract(),topic_commit(new_topic.clone()),"topic_conflict"),
        (ListSiteTopics::contract(),topic_list.clone(),"topic_list"),
        (CommitSiteTopicV2::contract(),topic_edit.clone(),"topic_edit"),
        (CommitSiteTopicV2::contract(),topic_edit,"topic_conflict"),
        (CommitSiteTopicV2::contract(),repairs_create.clone(),"topic_create_v2"),
        (CommitSiteTopicV2::contract(),repairs_create,"topic_conflict"),
        (ListSiteTopics::contract(),serde_json::to_vec(&SiteTopicListV1 {
            tenant_id:tenant.into(),site_key:repairs_topic.site_key.clone(),topic_key:Some(repairs_topic.topic_key.clone()),
            revision:None,after:None,limit:10}).unwrap(),"topic_repairs_current"),
        (ListSiteTopics::contract(),serde_json::to_vec(&SiteTopicListV1 {
            tenant_id:tenant.into(),site_key:project.site_key.clone(),topic_key:Some(new_topic.topic_key.clone()),
            revision:Some(3),after:None,limit:10}).unwrap(),"topic_exact_3"),
        (ReadKnowledgeSchema::contract(),new_schema_read,"workspace_read_new_topic"),
        (ReadKnowledgeSchema::contract(),schema_read(KnowledgeSchemaVersionV1::Current),"workspace_read_unowned_topic"),
        (ReadSiteState::contract(),serde_json::to_vec(&site_request(None)).unwrap(),"site_first"),
        (ReadSiteState::contract(),serde_json::to_vec(&site_request(Some("read-a".into()))).unwrap(),"site_second"),
        (ReadSiteState::contract(),serde_json::to_vec(&SiteStateRequestV1 {
            tenant_id:tenant.into(),scope:topic_scope.clone(),
            page:ObservationPageV1 {after:None,limit:10},
        }).unwrap(),"site_topic"),
        (ReadSiteOverview::contract(),serde_json::to_vec(&SiteOverviewQuery {
            tenant_id:tenant.into(),site_key:"furniture-shop".into(),topic_key:Some("warranty".into()),
            operation:Some("site.state.read".into()),object:None,since:None,before:None,
            page:ObservationPageV1 {after:None,limit:10},
        }).unwrap(),"site_overview"),
        (QueryKnowledgeEvidence::contract(),serde_json::to_vec(&evidence_request(EvidenceKindV1::Candidate)).unwrap(),"candidate"),
        (QueryKnowledgeEvidence::contract(),serde_json::to_vec(&evidence_request(EvidenceKindV1::Rule)).unwrap(),"rule"),
        (ReadKnowledgeSchema::contract(),schema_read(KnowledgeSchemaVersionV1::Current),"schema_missing"),
        (CommitKnowledgeSchema::contract(),schema_commit(schema_v1.clone()),"schema_commit_1"),
        (ReadKnowledgeSchema::contract(),schema_read(KnowledgeSchemaVersionV1::Current),"schema_current_1"),
        (CommitKnowledgeSchema::contract(),schema_commit(schema_v2.clone()),"schema_commit_2"),
        (ReadKnowledgeSchema::contract(),schema_read(KnowledgeSchemaVersionV1::Exact {revision:1}),"schema_exact_1"),
        (CommitKnowledgeSchema::contract(),schema_commit(schema_v1.clone()),"schema_conflict"),
        (ReadKnowledgeSchema::contract(),schema_read(KnowledgeSchemaVersionV1::Current),"schema_current_2"),
    ] {
        let is_project=case.starts_with("project_");
        let project_conflict=is_project && case.ends_with("_conflict");
        let is_topic=case.starts_with("topic_");
        let is_workspace_read=case.starts_with("workspace_read_");
        let is_schema=case.starts_with("schema_");
        let context=if is_project || is_topic || is_workspace_read || case=="site_identity" {workspace} else if matches!(case,"site_topic"|"site_overview") || is_schema {topic.context_key()} else {context};
        let run_id=Uuid::new_v4();
        let run_scope=RunScope {tenant_id:tenant.into(),run_id:run_id.to_string()};
        let input_schema=contract.inputs[&"input".into()].clone();
        let plan=ExecutionPlan {
            schema_revision:PLAN_SCHEMA_REVISION,scope:run_scope.clone(),
            allowed_effects:contract.effects.clone(),
            external_artifacts:BTreeMap::from([("source".into(),ExternalArtifact {
                schema:input_schema.clone(),scope:run_scope.clone(),provenance:"ci-independent-read".into(),
            })]),
            pinned_contracts:Vec::new(),
            nodes:vec![OperationNode {instance:"read".into(),operation:contract.reference.clone(),
                inputs:BTreeMap::from([("input".into(),ArtifactBinding::External {artifact:"source".into()})]),
                outputs:BTreeMap::from([("output".into(),"result".into())]),
                after:BTreeSet::new(),permitted_effects:contract.effects.clone()}],
            hash:PlanHash(String::new()),
        }.seal(&catalog).unwrap();
        let run=OperationDagRunV6 {
            schema_revision:OPERATION_DAG_RUN_SCHEMA_REVISION_V6,
            admitted:BTreeMap::from([("source".into(),AdmittedArtifactV1 {
                schema:input_schema,scope:run_scope,provenance:"ci-independent-read".into(),payload:bytes.clone(),
            })]),
            owner_commands:BTreeMap::from([("read".into(),OwnerCommandWireV1 {
                operation:contract.reference.clone(),owner:contract.owner.clone(),
                contract_hash:contract.fingerprint().unwrap(),command_bytes:b"{}".to_vec(),
            })]),
            pinned_routes:routes.trusted_snapshot_for([&contract.reference]).unwrap(),plan,
        };
        let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            // Direct SQL fence regression; the native CLI adapter is exercised
            // below against this same policy and actual Temporal History.
            let authorize=|scope:&str,principal:&str| {
                sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                    .bind(run_id).bind(scope.to_owned()).bind(principal.to_owned())
                    .bind(serde_json::to_vec(&run).unwrap())
            };
            for (scope,principal,pool,code) in [
                (foreign_topic.context_key(),"ci-native-principal",&policy_start_pg,"AV001"),
                (context,"wrong-principal",&policy_start_pg,"AV001"),
                (context,"ci-native-principal",&schema_writer_pg,"42501"),
            ] {
                let error=authorize(scope,principal).fetch_one(pool).await.unwrap_err();
                assert_eq!(error.as_database_error().unwrap().code().as_deref(),Some(code));
            }
            assert!(authorize(context,"ci-native-principal").fetch_one(&policy_start_pg).await.unwrap());
            assert!(!authorize(context,"ci-native-principal").fetch_one(&policy_start_pg).await.unwrap());
            // A different wire encoding or payload under the same run ID
            // cannot be treated as an exact duplicate or authorize a Start.
            let mut changed_start=serde_json::to_vec(&run).unwrap();
            changed_start.push(b' ');
            let conflict=sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(context).bind("ci-native-principal").bind(changed_start)
                .fetch_one(&policy_start_pg).await.unwrap_err();
            assert_eq!(conflict.as_database_error().unwrap().code().as_deref(),Some("AV001"));
        let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&run,&PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent.clone()).build())
            .await.unwrap();
        let parent_run=handle.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
        let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
        let parent_bytes=events.iter().find_map(|e|match &e.attributes {
            Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(&a.input.as_ref().unwrap().payloads[0].data),
            _=>None,
        }).unwrap();
        assert_eq!(parent_bytes,&serde_json::to_vec(&run).unwrap());
        let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
            .await.expect("independent observation timeout");
        let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
        let children=events.iter().filter_map(|event|match &event.attributes {
            Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
            _=>None,
        }).collect::<Vec<_>>();
        assert_eq!(children.len(),2);
        let validation_history=gate_a_validation_history(&client,&run,&parent_run,&children[0]).await;
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&history),vec![if is_schema || is_project || is_topic || is_workspace_read {
            "execute_knowledge_schema_owner_v1".to_string()
        } else { "read_scoped_observation_owner_v1".to_string() }]);
        if case=="workspace_read_unowned_topic" {
            assert!(completed.is_err(),"workspace must not read an unregistered topic");
            assert_owner_failure_code(&history,"knowledge.schema.admission_denied");
        } else if project_conflict || case=="topic_conflict" {
            assert!(completed.is_err(),"stale metadata revision must fail");
            assert_owner_failure_code(&history,"knowledge.schema.revision_conflict");
        } else if case=="schema_conflict" {
            assert!(completed.is_err(),"stale schema must fail");
            assert_owner_failure_code(&history,"knowledge.schema.revision_conflict");
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.knowledge_schema_commit_receipts_v1 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(count,0);
        } else {
        let receipt:OperationDagReceiptV1=completed.unwrap_or_else(|error| panic!("independent observation {case} failed: {error:?}")).to_value(&PayloadConverter::serde_json());
        let output=&receipt.artifacts[&"result".into()];
        assert_eq!(receipt.order,vec!["read".into()]);
        assert_eq!(output.schema,contract.outputs[&"output".into()]);
        assert_eq!(output.scope,run.plan.scope);
        let read_run=|input_bytes| postgres_store::scoped_observation::ObservationRun {
            run_id,instance:"read",parent_run:&parent_run,plan_hash:run.plan.hash.as_str(),
            parent_start:parent_bytes,input_bytes,
        };
        if is_topic || is_workspace_read {
            let schema_run=|input_bytes| postgres_store::knowledge_schema_store::KnowledgeSchemaRun {
                run_id,instance:"read",parent_run:&parent_run,parent_start:parent_bytes,input_bytes,tenant_id:tenant,
            };
            if is_workspace_read {
                let input:KnowledgeSchemaReadRequestV1=serde_json::from_slice(&bytes).unwrap();
                let observed:KnowledgeSchemaReadResultV1=serde_json::from_slice(&output.payload).unwrap();
                assert_eq!(observed,KnowledgeSchemaReadResultV1::NotFound);
                assert_eq!(postgres_store::knowledge_schema_store::read(&schema_reader_pg,&input,schema_run(&bytes)).await.unwrap(),observed);
            } else if matches!(case,"topic_edit"|"topic_create_v2") {
                let input:TopicRevisionPatch=serde_json::from_slice(&bytes).unwrap();
                let observed:SiteTopicRevision=serde_json::from_slice(&output.payload).unwrap();
                let dispatch=&receipt.owner_results[&"read".into()].dispatch_execution_key;
                observed.validate_for(&input,dispatch).unwrap();
                let expected=if case=="topic_edit" {&new_topic_v3} else {&repairs_topic};
                assert_eq!(&observed.topic,expected);
                assert_eq!(postgres_store::site_project::commit_site_topic_v2(&schema_writer_pg,&input,schema_run(&bytes),dispatch).await.unwrap(),observed);
                assert!(postgres_store::site_project::commit_site_topic_v2(&schema_reader_pg,&input,schema_run(&bytes),dispatch).await.is_err());
                assert!(postgres_store::site_project::commit_site_topic_v2(&schema_writer_pg,&input,schema_run(b"{}"),dispatch).await.is_err());
            } else if case=="topic_create" || case=="topic_update" {
                let input:SiteTopicCommitV1=serde_json::from_slice(&bytes).unwrap();
                let observed:SiteTopicReceiptV1=serde_json::from_slice(&output.payload).unwrap();
                let dispatch=&receipt.owner_results[&"read".into()].dispatch_execution_key;
                observed.validate_for(&input,dispatch).unwrap();
                assert_eq!(postgres_store::site_project::commit_site_topic(&schema_writer_pg,&input,schema_run(&bytes),dispatch).await.unwrap(),observed);
                assert!(postgres_store::site_project::commit_site_topic(&schema_reader_pg,&input,schema_run(&bytes),dispatch).await.is_err());
                assert!(postgres_store::site_project::commit_site_topic(&schema_writer_pg,&input,schema_run(b"{}"),dispatch).await.is_err());
                let owner:String=sqlx::query_scalar("SELECT tenant_id FROM pipeline.tenant_context_ownership WHERE context_key='topic|ci-new-catalog|support'")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(owner,tenant);
            } else {
                let input:SiteTopicListV1=serde_json::from_slice(&bytes).unwrap();
                let observed:SiteTopicPageV1=serde_json::from_slice(&output.payload).unwrap();
                observed.validate_for(&input).unwrap();
                assert_eq!(observed.topics,match case {
                    "topic_empty"|"topic_missing_revision"=>vec![],
                    "topic_exact_1"=>vec![new_topic.clone()],
                    "topic_exact_3"=>vec![new_topic_v3.clone()],
                    "topic_repairs_current"=>vec![repairs_topic.clone()],
                    _=>vec![new_topic_v2.clone()],
                });
                assert_eq!(postgres_store::site_project::list_site_topics(&schema_reader_pg,&input,schema_run(&bytes)).await.unwrap(),observed);
                assert!(postgres_store::site_project::list_site_topics(&schema_foreign_pg,&input,schema_run(&bytes)).await.is_err());
                assert!(postgres_store::site_project::list_site_topics(&schema_writer_pg,&input,schema_run(&bytes)).await.is_err());
            }
        } else if is_project {
            let schema_run=|input_bytes| postgres_store::knowledge_schema_store::KnowledgeSchemaRun {
                run_id,instance:"read",parent_run:&parent_run,parent_start:parent_bytes,input_bytes,tenant_id:tenant,
            };
            if matches!(case,"project_identity"|"project_retry"|"project_edit") {
                let snapshot:SiteSnapshot=serde_json::from_slice(&output.payload).unwrap();
                let dispatch=&receipt.owner_results[&"read".into()].dispatch_execution_key;
                let repeated=if case=="project_edit" {
                    let patch:SiteSettingsPatch=serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(snapshot.revision,2);
                    assert_eq!(snapshot.settings.markets,vec!["CA"]);
                    postgres_store::site_project::edit_site_project(&schema_writer_pg,&patch,schema_run(&bytes),dispatch).await.unwrap()
                } else {
                    let spec:SiteIdentitySpec=serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(snapshot.revision,1);
                    assert_eq!(snapshot.settings,spec.settings);
                    assert!(postgres_store::site_project::create_site_project(&schema_reader_pg,&spec,schema_run(&bytes),dispatch).await.is_err());
                    postgres_store::site_project::create_site_project(&schema_writer_pg,&spec,schema_run(&bytes),dispatch).await.unwrap()
                };
                assert_eq!(snapshot,repeated);
            } else if case=="project_create" || case=="project_update" {
                let input:SiteProjectCommitV1=serde_json::from_slice(&bytes).unwrap();
                let observed:SiteProjectReceiptV1=serde_json::from_slice(&output.payload).unwrap();
                let dispatch=&receipt.owner_results[&"read".into()].dispatch_execution_key;
                observed.validate_for(&input,dispatch).unwrap();
                let repeated=postgres_store::site_project::commit_site_project(&schema_writer_pg,&input,schema_run(&bytes),dispatch).await.unwrap();
                assert_eq!(observed,repeated);
                assert!(postgres_store::site_project::commit_site_project(&schema_reader_pg,&input,schema_run(&bytes),dispatch).await.is_err());
                assert!(postgres_store::site_project::commit_site_project(&schema_writer_pg,&input,schema_run(b"{}"),dispatch).await.is_err());
                let owner:String=sqlx::query_scalar("SELECT tenant_id FROM pipeline.tenant_context_ownership WHERE context_key='site|ci-new-catalog'")
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(owner,tenant);
            } else {
                let input:SiteProjectListV1=serde_json::from_slice(&bytes).unwrap();
                let observed:SiteProjectPageV1=serde_json::from_slice(&output.payload).unwrap();
                observed.validate_for(&input).unwrap();
                assert_eq!(observed.sites,match case {
                    "project_empty"|"project_missing_revision"=>vec![],
                    "project_exact_1"=>vec![project.clone()],
                    _=>vec![project_v2.clone()],
                });
                assert_eq!(postgres_store::site_project::list_site_projects(&schema_reader_pg,&input,schema_run(&bytes)).await.unwrap(),observed);
                assert!(postgres_store::site_project::list_site_projects(&schema_foreign_pg,&input,schema_run(&bytes)).await.is_err());
                assert!(postgres_store::site_project::list_site_projects(&schema_writer_pg,&input,schema_run(&bytes)).await.is_err());
            }
        } else if is_schema {
            let schema_run=|input_bytes| postgres_store::knowledge_schema_store::KnowledgeSchemaRun {
                run_id,instance:"read",parent_run:&parent_run,parent_start:parent_bytes,input_bytes,tenant_id:tenant,
            };
            if case.starts_with("schema_commit_") {
                let input:KnowledgeSchemaCommitRequestV1=serde_json::from_slice(&bytes).unwrap();
                let observed:KnowledgeSchemaCommitReceiptV1=serde_json::from_slice(&output.payload).unwrap();
                let dispatch=&receipt.owner_results[&"read".into()].dispatch_execution_key;
                observed.validate_for(&input,dispatch).unwrap();
                let persisted:(String,i64)=sqlx::query_as(
                    "SELECT dispatch_key,revision FROM pipeline.knowledge_schema_commit_receipts_v1 WHERE run_id=$1")
                    .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(persisted,(dispatch.clone(),input.schema.revision as i64));
                let repeated=postgres_store::knowledge_schema_store::commit(
                    &schema_writer_pg,&input,schema_run(&bytes),dispatch).await.unwrap();
                assert_eq!(observed,repeated);
                assert!(postgres_store::knowledge_schema_store::commit(
                    &schema_reader_pg,&input,schema_run(&bytes),dispatch).await.is_err());
                assert!(postgres_store::knowledge_schema_store::commit(
                    &schema_writer_pg,&input,schema_run(b"{}"),dispatch).await.is_err());
            } else {
                let input:KnowledgeSchemaReadRequestV1=serde_json::from_slice(&bytes).unwrap();
                let observed:KnowledgeSchemaReadResultV1=serde_json::from_slice(&output.payload).unwrap();
                observed.validate_for(&input).unwrap();
                let expected=match case {
                    "schema_missing"=>KnowledgeSchemaReadResultV1::NotFound,
                    "schema_current_1"|"schema_exact_1"=>KnowledgeSchemaReadResultV1::Found {schema:schema_v1.clone()},
                    "schema_current_2"=>KnowledgeSchemaReadResultV1::Found {schema:schema_v2.clone()},
                    _=>panic!("unexpected schema read case"),
                };
                assert_eq!(observed,expected);
                assert_eq!(postgres_store::knowledge_schema_store::read(
                    &schema_reader_pg,&input,schema_run(&bytes)).await.unwrap(),observed);
                assert_eq!(postgres_store::knowledge_schema_store::read(
                    &schema_foreign_pg,&input,schema_run(&bytes)).await,Err(KnowledgeSchemaFailureV1::AdmissionDenied));
                assert!(postgres_store::knowledge_schema_store::read(
                    &schema_writer_pg,&input,schema_run(&bytes)).await.is_err());
                assert!(postgres_store::knowledge_schema_store::read(
                    &schema_reader_pg,&input,schema_run(b"{}")).await.is_err());
            }
        } else if case=="site_identity" {
            let input:SiteOverviewQuery=serde_json::from_slice(&bytes).unwrap();
            let overview:SiteOverview=serde_json::from_slice(&output.payload).unwrap();
            let project=overview.project.unwrap();
            assert_eq!(project.revision,2);
            assert_eq!(project.settings.markets,vec!["CA"]);
            assert_eq!(project.settings.purpose,"Maintain appliances");
            assert!(overview.attempts.is_empty() && overview.topic_revision.is_none());
            assert!(postgres_store::scoped_observation::read_site_overview(&foreign_reader_pg,&input,read_run(&bytes)).await.is_err());
        } else if case=="site_overview" {
            let input:SiteOverviewQuery=serde_json::from_slice(&bytes).unwrap();
            let observed:SiteOverview=serde_json::from_slice(&output.payload).unwrap();
            assert!(observed.history_required && !observed.historical_coverage_complete);
            assert!(!observed.attempts.is_empty());
            let sql=postgres_store::scoped_observation::read_site_overview(&reader_pg,&input,read_run(&bytes)).await.unwrap();
            assert_eq!(sql.attempts[0].request_id,observed.attempts[0].request_id);
            assert!(postgres_store::scoped_observation::read_site_overview(&foreign_reader_pg,&input,read_run(&bytes)).await.is_err());
            assert!(postgres_store::scoped_observation::read_site_overview(&reader_pg,&input,read_run(b"{}")).await.is_err());
        } else if case.starts_with("site_") {
            let input:SiteStateRequestV1=serde_json::from_slice(&bytes).unwrap();
            let observed:SiteStateSnapshotV1=serde_json::from_slice(&output.payload).unwrap();
            observed.validate_for(&input).unwrap();
            assert_eq!(observed.scope_signature, input.scope.signature().unwrap());
            if case=="site_topic" {
                assert_eq!(observed.pages.len(),2);
                assert_eq!(observed.pages[0].page_key,"ci-topic-care");
                assert_eq!(observed.pages[1].page_key,"ci-topic-root");
                assert_eq!(observed.pages[0].parent_page_key.as_deref(),Some("ci-topic-root"));
                assert_eq!(observed.next_after,None);
            } else {
                assert_eq!(observed.pages.len(),1);
                let first=case=="site_first";
                assert_eq!(observed.pages[0].page_key,if first {"read-a"} else {"read-b"});
                assert_eq!(observed.next_after,if first {Some("read-a".into())} else {None});
            }
            let sql=postgres_store::scoped_observation::read_site_state(&reader_pg,&input,read_run(&bytes)).await.unwrap();
            assert_eq!(sql.pages,observed.pages);
            assert_eq!(sql.next_after,observed.next_after);
            assert_eq!(postgres_store::scoped_observation::read_site_state(&foreign_reader_pg,&input,read_run(&bytes)).await,
                Err(ObservationFailureV1::ReadDenied));
            assert!(postgres_store::scoped_observation::read_site_state(&reader_pg,&input,read_run(b"{}")).await.is_err());
        } else {
            let input:KnowledgeEvidenceQueryV1=serde_json::from_slice(&bytes).unwrap();
            let observed:KnowledgeEvidencePageV1=serde_json::from_slice(&output.payload).unwrap();
            observed.validate_for(&input).unwrap();
            assert_eq!(observed.rows.len(),1);
            let row=&observed.rows[0];
            assert_eq!(row.record_id,if case=="candidate" {"read-candidate"} else {"read-rule"});
            assert!(!row.source_policy_confirmed);
            if case=="candidate" {
                assert!(matches!(&row.state,EvidenceStateV1::Candidate {status:CandidateStatusV1::NeedsHitl}));
            } else {
                assert!(matches!(&row.state,EvidenceStateV1::Rule {status:RecordedRuleStatusV1::Pending,..}));
            }
            assert_eq!(row.evidence.as_ref().unwrap().section_id,section_id);
            assert_eq!(row.evidence.as_ref().unwrap().quote,quote);
            assert_eq!(row.evidence.as_ref().unwrap().url,source);
            let sql=postgres_store::scoped_observation::query_knowledge_evidence(&reader_pg,&input,read_run(&bytes)).await.unwrap();
            assert_eq!(sql.rows,observed.rows);
            assert_eq!(postgres_store::scoped_observation::query_knowledge_evidence(&foreign_reader_pg,&input,read_run(&bytes)).await,
                Err(ObservationFailureV1::ReadDenied));
            assert!(postgres_store::scoped_observation::query_knowledge_evidence(&reader_pg,&input,read_run(b"{}")).await.is_err());
        }
        gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
        }
        for bytes in [validation_history,history] {
            fs::write(&files.history,bytes).unwrap();
            let replay=Command::new(&worker_bin).arg("--replay-owner-history").arg(&files.history)
                .env_remove("PG_SCOPED_OBSERVATION_READER_DATABASE_URL_FILE")
                .env_remove("PG_KNOWLEDGE_WRITER_DATABASE_URL_FILE")
                .env_remove("PG_KNOWLEDGE_READER_DATABASE_URL_FILE")
                .env_remove("PG_SITE_PLAN_WRITER_DATABASE_URL_FILE")
                .env_remove("PG_EFFECT_WORKER_DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
                .output().unwrap();
            assert!(replay.status.success(),"observation SDK replay failed: {}",String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
        }
        {
            let legacy_count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(legacy_count,0);
            let approval_count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(approval_count,0);
            if !project_conflict && !matches!(case,"schema_conflict"|"topic_conflict"|"workspace_read_unowned_topic") {
                let bound:String=sqlx::query_scalar("SELECT parent_workflow_run_id FROM pipeline.operation_dag_run_governance_v2 WHERE canonical_run_id=$1")
                    .bind(run_id).fetch_one(&pg.pool).await.unwrap();
                assert_eq!(bound,parent_run);
            }
        }
        if project_conflict || matches!(case,"topic_conflict"|"schema_conflict"|"workspace_read_unowned_topic") {
            // Exact failure code was checked in native History above; both owner replays passed.
            gate_a_pg_evidence(&contract.reference,"typed_owner_diagnostic_readback");
        }
        if is_topic || is_workspace_read {
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
            gate_a_pg_evidence(&contract.reference,if matches!(case,"topic_conflict"|"workspace_read_unowned_topic") {
                "native_effect_refused_execution_replay"
            } else if matches!(case,"topic_create"|"topic_update"|"topic_edit"|"topic_create_v2") {
                "sql_receipt_readback_and_execution_replay"
            } else {"native_read_scope_and_execution_replay"});
            eprintln!("CI_SITE_TOPIC_WORKSPACE=PASS case={case} no_approval_no_grant");
        } else if is_project {
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
            gate_a_pg_evidence(&contract.reference,if project_conflict {
                "native_effect_refused_execution_replay"
            } else if matches!(case,"project_create"|"project_update"|"project_identity"|"project_edit"|"project_retry") {
                "sql_receipt_readback_and_execution_replay"
            } else {"native_read_scope_and_execution_replay"});
            eprintln!("CI_SITE_PROJECT=PASS case={case} no_approval_no_grant");
        } else if is_schema {
            eprintln!("CI_INSTALLED_POLICY_KNOWLEDGE_SCHEMA=PASS case={case} no_approval_no_grant");
            // Emit only the canonical evidence vocabulary, after both SDK
            // replays and all independent SQL/History assertions succeeded.
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
            gate_a_pg_evidence(&contract.reference,if case=="schema_conflict" {
                "native_effect_refused_execution_replay"
            } else if case.starts_with("schema_commit_") {
                "sql_receipt_readback_and_execution_replay"
            } else {
                "native_read_scope_and_execution_replay"
            });
            eprintln!("CI_AUTHORED_KNOWLEDGE_SCHEMA_NATIVE=PASS case={case}");
        } else {
            gate_a_pg_evidence(&contract.reference,"validate_only_readback_and_replay");
            gate_a_pg_evidence(&contract.reference,"native_read_scope_and_execution_replay");
            eprintln!("CI_PG_SCOPED_OBSERVATION=PASS case={case} no_approval_no_grant");
        }
    }
    let count:(i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM kb.knowledge_schema_revisions_v1 WHERE context_key=$1),
                (SELECT count(*) FROM pipeline.knowledge_schema_commit_receipts_v1 WHERE context_key=$1)")
        .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
    assert_eq!(count,(2,2));
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=scoped_reads_and_schema");
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=local_pg_owner_wire_refusals");
    Box::pin(async {
        use operation_protocol::{compile_unadmitted_inline_step_v1,OperationRef};
        for id in [
            "cms.content.read",
            "cms.content.history",
            "cms.content.compare",
            "cms.content.review_history",
            "cms.content.approved",
            "cms.content.review",
            "design.site_spec.read",
            "design.site_spec.history",
            "design.site_spec.resolve",
            "media.library.read",
            "media.library.list",
            "media.library.usage",
            "planning.page_route.commit",
            "planning.page_route.read",
            "planning.site_inventory.read",
            "site.project.list",
            "site.topic.list",
            "site.state.read",
            "knowledge.evidence.query",
        ] {
            let operation:OperationRef=serde_json::from_value(
                serde_json::json!({"id":id,"revision":1})).unwrap();
            let run_id=Uuid::new_v4();
            let (run,_)=compile_unadmitted_inline_step_v1(&routes,tenant,&run_id.to_string(),
                &operation,b"{}").unwrap();
            let start=serde_json::to_vec(&run).unwrap();
            let admission_context=match id {
                "site.project.list"|"site.topic.list"=>workspace,
                "site.state.read"|"knowledge.evidence.query"=>context,
                _=>topic.context_key(),
            };
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(admission_context).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap(),"admit validation test {id}");
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent.clone()).build()).await.unwrap();
            assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().is_err(),"invalid input executed: {id}");
            verify_knowledge_owner_refusal(&client,&run,parent,&worker_bin,&files.history).await;
        }
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=local_pg_owner_wire_refusals");
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=publication_wire_refusals");
    Box::pin(async {
        use operation_protocol::{compile_unadmitted_inline_step_v1,OperationRef,OperationContract};
        let mut publication_routes=TrustedRouteCatalog::default();
        for entry in publication_entries {
            let contract:OperationContract=serde_json::from_value(entry["contract"].clone()).unwrap();
            let route:PinnedOwnerRouteV1=serde_json::from_value(entry["route"].clone()).unwrap();
            publication_routes.register(contract,route).unwrap();
        }
        for (id,revision) in [
            ("media.asset.inspect",2),
            ("media.asset.materialize",2),
            ("media.asset.rendition",1),
            ("publishing.preview.build",1),
            ("publishing.preview.read",1),
            ("publishing.release.prepare",1),
            ("publishing.release.check_astro",1),
            ("quality.browser.observe_private",1),
        ] {
            let operation:OperationRef=serde_json::from_value(
                serde_json::json!({"id":id,"revision":revision})).unwrap();
            let run_id=Uuid::new_v4();
            let (run,_)=compile_unadmitted_inline_step_v1(&publication_routes,tenant,&run_id.to_string(),
                &operation,b"{}").unwrap_or_else(|error| panic!("compile publication refusal {id}@{revision}: {error:?}"));
            let start=serde_json::to_vec(&run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(workspace).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap(),"admit validation test {id}");
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            assert!(timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().is_err(),"invalid publication input executed: {id}");
            let attempts:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.publishing_owner_attempts_v1 WHERE run_id=$1")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(attempts,0);
            verify_publication_owner_history(&client,&run_id.to_string(),id,revision,PublicationHistoryOutcome::InvalidInput,
                &publishing_bin,&files.history).await;
        }
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=publication_wire_refusals");
    // One policy, repeated commit and identical read DTOs in one actual DAG.
    // Every child has its own identity and no one-use permission.
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=schema_composition_and_mcp");
    Box::pin(async {
        use operation_protocol::{
            compile_unadmitted_inline_recipe, InlinePureRecipe, InlinePureRecipeStep, InlinePureSource,
        };
        let run_id=Uuid::new_v4();
        let mut next_schema=schema_v2.clone();
        next_schema.revision=3;
        let mut final_schema=next_schema.clone();
        final_schema.revision=4;
        let recipe=InlinePureRecipe {steps:vec![
            InlinePureRecipeStep {
                id:"commit".into(),operation:CommitKnowledgeSchema::contract().reference,
                inputs:BTreeMap::from([("input".into(),InlinePureSource::Literal {
                    payload:serde_json::to_vec(&serde_json::from_slice::<serde_json::Value>(&schema_commit(next_schema.clone())).unwrap()).unwrap(),
                })]),after:BTreeSet::new(),
            },
            InlinePureRecipeStep {
                id:"commit_again".into(),operation:CommitKnowledgeSchema::contract().reference,
                inputs:BTreeMap::from([("input".into(),InlinePureSource::Literal {
                    payload:serde_json::to_vec(&serde_json::from_slice::<serde_json::Value>(&schema_commit(final_schema.clone())).unwrap()).unwrap(),
                })]),after:BTreeSet::from(["commit".into()]),
            },
            InlinePureRecipeStep {
                id:"read".into(),operation:ReadKnowledgeSchema::contract().reference,
                inputs:BTreeMap::from([("input".into(),InlinePureSource::Literal {
                    payload:serde_json::to_vec(&serde_json::from_slice::<serde_json::Value>(&schema_read(KnowledgeSchemaVersionV1::Current)).unwrap()).unwrap(),
                })]),after:BTreeSet::from(["commit_again".into()]),
            },
            InlinePureRecipeStep {
                id:"read_again".into(),operation:ReadKnowledgeSchema::contract().reference,
                inputs:BTreeMap::from([("input".into(),InlinePureSource::Literal {
                    payload:serde_json::to_vec(&serde_json::from_slice::<serde_json::Value>(&schema_read(KnowledgeSchemaVersionV1::Current)).unwrap()).unwrap(),
                })]),after:BTreeSet::from(["read".into()]),
            },
            InlinePureRecipeStep {
                id:"site".into(),operation:ReadSiteState::contract().reference,
                inputs:BTreeMap::from([("input".into(),InlinePureSource::Literal {
                    payload:serde_json::to_vec(&serde_json::to_value(&SiteStateRequestV1 {
                        tenant_id:tenant.into(),scope:topic_scope.clone(),
                        page:ObservationPageV1 {after:None,limit:10},
                    }).unwrap()).unwrap(),
                })]),after:BTreeSet::from(["read_again".into()]),
            },
        ]};
        let (run,_)=compile_unadmitted_inline_recipe(&routes,tenant,&run_id.to_string(),&recipe).unwrap();
        assert_eq!(run.plan.nodes.len(),5);
        assert_eq!(run.plan.allowed_effects.len(),3);
        let native_command=|| native_command_for(run_id);
        let steps:Vec<_>=recipe.steps.iter().map(|step| {
            let inputs:BTreeMap<_,_>=step.inputs.iter().map(|(port,source)| {
                let InlinePureSource::Literal {payload}=source else {panic!("fixture requires literal")};
                (port.as_str(),serde_json::json!({"kind":"literal",
                    "value":serde_json::from_slice::<serde_json::Value>(payload).unwrap()}))
            }).collect();
            serde_json::json!({"id":step.id,"operation":step.operation,"inputs":inputs,"after":step.after})
        }).collect();
        let command_bytes=serde_json::to_vec(&serde_json::json!({"steps":steps})).unwrap();
        let start=|| {
            let mut child=native_command().arg("--start-pure-recipe")
                .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(&command_bytes).unwrap();
            child.wait_with_output().unwrap()
        };
        let started=start();
        assert!(started.status.success(),"native installed-policy Start failed: {}",String::from_utf8_lossy(&started.stderr));
        let reply:serde_json::Value=serde_json::from_slice(&started.stdout).unwrap();
        assert_eq!(reply["status"],"accepted");
        let repeated=start();
        assert!(!repeated.status.success());
        assert!(String::from_utf8_lossy(&repeated.stderr).contains("request_already_recorded"));
        let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
        let handle=client.get_workflow_handle::<UntypedWorkflow>(parent);
        assert_eq!(reply["parent_workflow_id"],operation_dag_parent_workflow_id_v2(&run_id.to_string()));
        let parent_run=handle.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
        let result=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap().unwrap();
        let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
        let parent_bytes=events.iter().find_map(|e|match &e.attributes {
            Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(&a.input.as_ref().unwrap().payloads[0].data),
            _=>None,
        }).unwrap();
        assert_eq!(parent_bytes,&serde_json::to_vec(&run).unwrap());
        let receipt:OperationDagReceiptV1=result.to_value(&PayloadConverter::serde_json());
        assert_eq!(receipt.order,vec!["commit".into(),"commit_again".into(),"read".into(),"read_again".into(),"site".into()]);
        let site:SiteStateSnapshotV1=serde_json::from_slice(
            &receipt.artifacts[&"produced:site:output".into()].payload).unwrap();
        assert_eq!(site.pages.len(),2);
        assert_eq!(site.pages[0].page_key,"ci-topic-care");
        assert_eq!(site.pages[1].page_key,"ci-topic-root");
        for id in ["produced:read:output","produced:read_again:output"] {
            let output=&receipt.artifacts[&id.into()];
            let observed:KnowledgeSchemaReadResultV1=serde_json::from_slice(&output.payload).unwrap();
            assert_eq!(observed,KnowledgeSchemaReadResultV1::Found {schema:final_schema.clone()});
        }
        let stored:Vec<(String,String,i64)>=sqlx::query_as(
            "SELECT instance,dispatch_key,revision FROM pipeline.knowledge_schema_commit_receipts_v1
             WHERE run_id=$1 ORDER BY revision")
            .bind(run_id).fetch_all(&pg.pool).await.unwrap();
        assert_eq!(stored,vec![
            ("commit".into(),receipt.owner_results[&"commit".into()].dispatch_execution_key.clone(),3),
            ("commit_again".into(),receipt.owner_results[&"commit_again".into()].dispatch_execution_key.clone(),4),
        ]);
        let counts:(i64,i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM pipeline.knowledge_schema_commit_receipts_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
        // A replay of the first committed node returns its original revision,
        // even though the next node has already advanced the schema.
        let first_bytes=serde_json::to_vec(&serde_json::from_slice::<serde_json::Value>(&schema_commit(next_schema.clone())).unwrap()).unwrap();
        let first_input:KnowledgeSchemaCommitRequestV1=serde_json::from_slice(&first_bytes).unwrap();
        let schema_run=|instance| postgres_store::knowledge_schema_store::KnowledgeSchemaRun {
            run_id,instance,parent_run:&parent_run,parent_start:parent_bytes,
            input_bytes:&first_bytes,tenant_id:tenant,
        };
        let dispatch=&stored[0].1;
        let replay=postgres_store::knowledge_schema_store::commit(
            &schema_writer_pg,&first_input,schema_run("commit"),dispatch).await.unwrap();
        assert_eq!(replay.schema,next_schema);
        assert!(postgres_store::knowledge_schema_store::commit(
            &schema_writer_pg,&first_input,schema_run("commit_again"),dispatch).await.is_err());
        assert!(postgres_store::knowledge_schema_store::commit(
            &schema_writer_pg,&first_input,schema_run("missing"),dispatch).await.is_err());
        let total:i64=sqlx::query_scalar(
            "SELECT count(*) FROM pipeline.knowledge_schema_commit_receipts_v1 WHERE run_id=$1")
            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(total,2);
        assert_eq!(counts,(2,0,0));
        let status=native_command().arg("--read-pure-run").output().unwrap();
        assert!(status.status.success(),"native policy History read failed: {}",String::from_utf8_lossy(&status.stderr));
        let observation:serde_json::Value=serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(observation["history_receipt_plan_consistency_verified"],true);
        let foreign=native_command().env("SITE_ARCHITECT_NATIVE_POLICY_CONTEXT",foreign_topic.context_key())
            .arg("--read-pure-run").output().unwrap();
        assert!(!foreign.status.success());
        // Exercise the same policy-enabled executable over the actual signed
        // native MCP HTTP boundary. Use PostgreSQL's existing pgcrypto only
        // as an independent test signer; production never calls it for HMAC.
        {
            use operation_protocol::signed_native_mcp_v1::NativeMcpAction;
            use serde_json::{json,Value};
            use std::{io::BufRead,process::Stdio};

            let subject="ci-native-principal";
            let mut http=ChildGuard {child:native_command()
                .arg("--serve-native-mcp")
                .env("ALEGRIA_ENABLE_SITE_ARCHITECT_NATIVE_MCP","true")
                .env("SITE_ARCHITECT_NATIVE_MCP_ISSUER",issuer)
                .env("SITE_ARCHITECT_NATIVE_MCP_RESOURCE",resource)
                .env("SITE_ARCHITECT_NATIVE_MCP_SIGNING_KEY_FILE",&files.native_key)
                .env("SITE_ARCHITECT_NATIVE_MCP_BIND","127.0.0.1:0")
                .stdout(Stdio::piped()).spawn().unwrap()};
            let stdout=http.child.stdout.take().unwrap();
            let line=timeout(Duration::from_secs(10),tokio::task::spawn_blocking(move || {
                let mut line=String::new();
                std::io::BufReader::new(stdout).read_line(&mut line).unwrap();
                line
            })).await.unwrap().unwrap();
            let address:std::net::SocketAddr=line.trim_end()
                .strip_prefix("NATIVE_MCP_LISTENING=").unwrap().parse().unwrap();
            assert!(address.ip().is_loopback());

            // CLI and MCP share one request identity and one History.
            let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,
                &run_id.to_string(),json!({})).await;
            assert_eq!(observed["status"],"observed");
            assert_eq!(observed["result"]["parent_workflow_run_id"],parent_run);
            assert_eq!(observed["result"]["receipt"],observation["receipt"]);
            // Exercise a new effectful single operation over signed HTTP.
            let read_id=Uuid::new_v4().to_string();
            let work=json!({"site_key":"furniture-shop","topic_key":"warranty","object":"schema-recovery"});
            let mut short=serde_json::from_slice::<Value>(&schema_read(KnowledgeSchemaVersionV1::Current)).unwrap();
            short.as_object_mut().unwrap().remove("scope");
            let request=json!({"operation":ReadKnowledgeSchema::contract().reference,
                "work":work,"installed_scope":true,"input":short});
            let mut forged=request.clone();
            forged["input"]["scope"]=json!({"tenant_id":"other"});
            let refused=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,
                &read_id,forged).await;
            assert_eq!(refused["status"],"invalid");
            let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,
                &read_id,request.clone()).await;
            assert_eq!(accepted["status"],"accepted");
            let duplicate=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,
                &read_id,request).await;
            assert_eq!(duplicate["status"],"start_outcome_unknown");
            assert_eq!(duplicate["diagnostic"]["code"],"request_already_recorded");
            let handle=client.get_workflow_handle::<UntypedWorkflow>(
                operation_dag_parent_workflow_id_v2(&read_id));
            let completed=timeout(Duration::from_secs(90),
                handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
            let read_receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
            Box::pin(observe_native_receipt(&client,&read_receipt)).await;
            let actual:KnowledgeSchemaReadResultV1=serde_json::from_slice(
                &read_receipt.artifacts[&"result".into()].payload).unwrap();
            assert_eq!(actual,KnowledgeSchemaReadResultV1::Found {schema:final_schema});
            let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,
                &read_id,json!({})).await;
            assert_eq!(observed["status"],"observed");
            assert_eq!(observed["result"]["parent_workflow_run_id"],
                accepted["result"]["parent_workflow_run_id"]);
            assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
            // Signed native read must not reinterpret a successful non-paid
            // operation as a paid archive, even with valid run and step IDs.
            for selection in [
                json!({"archive_page":{"step":"one_step","offset":0,"limit":1}}),
                json!({"archive_page":{"step":"missing_step","offset":0,"limit":1}}),
            ] {
                let refused=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,
                    &read_id,selection).await;
                assert_eq!(refused["status"],"unavailable","{refused}");
                assert_eq!(refused["code"],"paid_archive_unavailable_or_untrusted");
                assert!(refused.get("result").is_none());
            }
            let malformed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&read_id,
                json!({"archive_page":{"step":"one_step","offset":0,"limit":251}})).await;
            assert_eq!(malformed["status"],"invalid");
            assert!(malformed.get("result").is_none());
            eprintln!("CI_NATIVE_PAID_ARCHIVE_DENIAL=PASS exact_nonpaid_history wrong_step invalid_page");
            // Simulate a fresh client knowing only the task and its object.
            // Find the original pre-Start reservation, then read the exact
            // completed output. No second schema operation is authorized.
            {
                let overview_id=Uuid::new_v4().to_string();
                let query=json!({"operation":ReadSiteOverview::contract().reference,
                    "installed_scope":true,"work":work,
                    "input":{"site_key":"furniture-shop","topic_key":"warranty",
                        "operation":"knowledge.schema.read","object":"schema-recovery","page":{"limit":10}}});
                let started=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&overview_id,query).await;
                assert_eq!(started["status"],"accepted","{started}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&overview_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let page:SiteOverview=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(page.attempts.len(),1);
                let recovered=&page.attempts[0].request_id;
                assert_eq!(recovered,&read_id);
                let index=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,
                    recovered,json!({"view":"outputs"})).await;
                let locator=&index["result"]["outputs"][0]["source"];
                assert_eq!(&locator["request_id"],recovered);
                let selected=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,
                    recovered,json!({"output":{"step":locator["step"],"port":locator["port"]}})).await;
                let output=&selected["result"]["outputs"][0];
                assert_eq!(output["json_text"].as_str().unwrap().as_bytes(),
                    read_receipt.artifacts[&"result".into()].payload.as_slice());
                assert!(output["result_ref"]["dispatch_key"].is_string());
                eprintln!("CI_NAMED_WORK_RECOVERY=PASS one_reservation exact_readback forged_scope_refused");
            }
            let counts:(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(Uuid::parse_str(&read_id).unwrap()).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0));
            // Full-size authored material traverses the actual signed
            // native HTTP path, Temporal and PostgreSQL without a split.
            {
                use truth_domain::authored_source::{
                    AuthoredSourceImportV1,AuthoredSourceOriginV1,AuthoredSourceReceiptV1,
                    DeclaredMaterialPermissionV1,
                };
                let material=AuthoredSourceImportV1 {
                    scope:schema_scope.clone(),origin:AuthoredSourceOriginV1::SuppliedDocument,
                    origin_reference:"native-large-document".into(),
                    permission:DeclaredMaterialPermissionV1::InternalResearch,
                    observed_at_utc_seconds:123,text:"Ж".repeat(128*1024),
                };
                assert_eq!(material.text.len(),256*1024);
                material.validate(tenant).unwrap();
                let request=json!({"operation":ImportAuthoredSource::contract().reference,
                    "input":&material});
                let import_id=Uuid::new_v4().to_string();
                let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,
                    &import_id,request).await;
                assert_eq!(accepted["status"],"accepted","{accepted}");
                let handle=client.get_workflow_handle::<UntypedWorkflow>(
                    operation_dag_parent_workflow_id_v2(&import_id));
                let completed=timeout(Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
                let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
                Box::pin(observe_native_receipt(&client,&receipt)).await;
                let result:AuthoredSourceReceiptV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(result.source,material.summary());
                let stored:String=sqlx::query_scalar(
                    "SELECT material->>'text' FROM kb.authored_source_snapshots_v1
                        WHERE context_key=$1 AND source_key=$2 AND snapshot_key=$3")
                    .bind(topic.context_key()).bind(material.source_key()).bind(material.snapshot_key())
                    .fetch_one(&pg.pool).await.unwrap();
                assert_eq!(stored,material.text);
                let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,
                    &import_id,json!({})).await;
                assert_eq!(observed["status"],"observed");
                assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
                assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
                eprintln!("CI_NATIVE_LARGE_AUTHORED_SOURCE=PASS 262144_utf8_bytes signed_http temporal postgresql exact_history");
            }
            // Independently observe the exact populated plan from the same
            // canonical projection that the writer uses for stale detection.
            let plan_request=SitePlanReadV1 {tenant_id:tenant.into(),scope:topic_scope.clone()};
            let plan_id=Uuid::new_v4().to_string();
            let accepted=signed_call(&pg.pool,address,&key,NativeMcpAction::Execute,&plan_id,
                json!({"operation":ReadSitePlan::contract().reference,"input":plan_request})).await;
            assert_eq!(accepted["status"],"accepted","{accepted}");
            let handle=client.get_workflow_handle::<UntypedWorkflow>(
                operation_dag_parent_workflow_id_v2(&plan_id));
            let completed=timeout(Duration::from_secs(90),
                handle.get_result(WorkflowGetResultOptions::default())).await.unwrap().unwrap();
            let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
            Box::pin(observe_native_receipt(&client,&receipt)).await;
            let saved:SiteSnapshotV1=serde_json::from_slice(
                &receipt.artifacts[&"result".into()].payload).unwrap();
            let canonical:sqlx::types::Json<SiteSnapshotV1>=sqlx::query_scalar(
                "SELECT pipeline.site_plan_snapshot_rows_v1($1)")
                .bind(&topic_signature).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(saved,canonical.0);
            assert_eq!(saved.tree.page_nodes.len(),2);
            assert_eq!(saved.tree.keyword_clusters.len(),1);
            assert_eq!(saved.links.links.len(),2);
            assert!(saved.tree.page_nodes.iter().any(|page|
                page.page_node_key=="ci-topic-care" && page.parent_page_node_key=="ci-topic-root"));
            assert!(ReconcileSite::evaluate(&SiteReconcileInputV1 {
                tree:saved.tree.clone(),links:saved.links.clone(),current:saved,
            }).is_ok());
            let observed=signed_call(&pg.pool,address,&key,NativeMcpAction::GetRun,&plan_id,json!({})).await;
            assert_eq!(observed["status"],"observed");
            assert_eq!(observed["result"]["history_receipt_plan_consistency_verified"],true);
            assert_eq!(observed["result"]["receipt"],serde_json::to_value(&receipt).unwrap());
            assert!(sqlx::query_scalar::<_,Value>("SELECT pipeline.site_plan_snapshot_rows_v1($1)")
                .bind(&topic_signature).fetch_one(&schema_reader_pg).await.is_err());
            eprintln!("CI_NATIVE_SITE_PLAN_READ=PASS exact_snapshot clusters pages links history reconcile_input");
            eprintln!("CI_NATIVE_INSTALLED_POLICY_HTTP=PASS cli_history shared_signed_start duplicate_no_grant");

        }
        eprintln!("CI_NATIVE_INSTALLED_POLICY_START=PASS cli exact_history duplicate_refused foreign_scope_refused");
        eprintln!("CI_INSTALLED_POLICY_KNOWLEDGE_SCHEMA_DAG=PASS repeated_commit_and_read exact_node_replay no_approval_no_grant");
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=schema_composition_and_mcp");
    // Real native independent dictionary Starts under the installed policy.
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=entity_dictionary");
    Box::pin(async {
        use operation_protocol::compile_unadmitted_inline_step_v1;
        use truth_domain::knowledge_model::EntityRefV1;
        let entity=|key:&str,label:&str| AuthoredEntityV1 {
            identity:EntityRefV1 {entity_key:key.into(),entity_type:"table".into()},
            label:label.into(),aliases:vec!["Classic".into()],
        };
        let dictionary=EntityDictionaryV1 {
            scope:schema_scope.clone(),schema_key:"warranty".into(),schema_revision:4,revision:1,
            entities:vec![entity("a","Table A"),entity("b","Table B")],relations:Vec::new(),
        };
        let write=EntityDictionaryCommitRequestV1 {expected_revision:0,dictionary:dictionary.clone()};
        let mut next=write.clone();
        next.expected_revision=1;next.dictionary.revision=2;
        next.dictionary.entities[0].label="Updated table".into();
        let mut invalid=next.clone();
        invalid.dictionary.entities.pop();
        let query=|version| EntityDictionaryReadRequestV1 {
            scope:schema_scope.clone(),schema_key:"warranty".into(),version,
            lookup:Some(EntityLookupV1::Name {value:" CLASSIC ".into()}),
        };
        for (case,contract,bytes) in [
            ("knowledge_owner_invalid_wire",CommitEntityDictionary::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ReadEntityDictionary::contract(),b"{}".to_vec()),
            ("missing",ReadEntityDictionary::contract(),serde_json::to_vec(&query(KnowledgeSchemaVersionV1::Current)).unwrap()),
            ("commit",CommitEntityDictionary::contract(),serde_json::to_vec(&write).unwrap()),
            ("invalid",CommitEntityDictionary::contract(),serde_json::to_vec(&invalid).unwrap()),
            ("next",CommitEntityDictionary::contract(),serde_json::to_vec(&next).unwrap()),
            ("exact",ReadEntityDictionary::contract(),serde_json::to_vec(&query(KnowledgeSchemaVersionV1::Exact {revision:1})).unwrap()),
            ("current",ReadEntityDictionary::contract(),serde_json::to_vec(&query(KnowledgeSchemaVersionV1::Current)).unwrap()),
        ] {
            let run_id=Uuid::new_v4();
            eprintln!("CI_ENTITY_DICTIONARY_CASE={case} run={run_id}");
            let (run,_)=compile_unadmitted_inline_step_v1(&routes,tenant,&run_id.to_string(),
                &contract.reference,&bytes).unwrap();
            let start=serde_json::to_vec(&run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(topic.context_key()).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap());
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap();
            if case=="knowledge_owner_invalid_wire" {
                assert!(completed.is_err());
                verify_knowledge_owner_refusal(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
                continue;
            }
            let completed=completed.unwrap();
            let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
            let output=&receipt.artifacts[&"result".into()].payload;
            if contract.reference==CommitEntityDictionary::contract().reference {
                let result:EntityDictionaryCommitResultV1=serde_json::from_slice(output).unwrap();
                if case=="invalid" {
                    assert!(matches!(result,EntityDictionaryCommitResultV1::Rejected {findings}
                        if findings.iter().any(|f| f.code==truth_domain::knowledge_entities::EntityDictionaryIssueV1::EntityIdentityChanged)));
                } else {
                    assert!(matches!(result,EntityDictionaryCommitResultV1::Committed {receipt}
                        if receipt.revision==(if case=="commit" {1} else {2})));
                }
            } else {
                let result:EntityDictionaryReadResultV1=serde_json::from_slice(output).unwrap();
                if case=="missing" { assert_eq!(result,EntityDictionaryReadResultV1::NotFound); }
                else {
                    let EntityDictionaryReadResultV1::Found {dictionary:stored,lookup:Some(lookup)}=result else { panic!("missing dictionary"); };
                    assert_eq!(stored,if case=="exact" {dictionary.clone()} else {next.dictionary.clone()});
                    assert_eq!(lookup.status,EntityLookupStatusV1::Ambiguous);
                    assert_eq!(lookup.matches.len(),2);
                }
            }
            let counts:(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0));
            gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
            if matches!(case,"commit"|"current") {
                verify_knowledge_owner_replays(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
            }
        }
        let count:(i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM kb.knowledge_entity_dictionary_revisions_v1 WHERE context_key=$1),
                    (SELECT count(*) FROM pipeline.knowledge_entity_dictionary_receipts_v1 WHERE context_key=$1)")
            .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,(2,2));
        eprintln!("CI_AUTHORED_ENTITY_DICTIONARY=PASS independent_commit_read ambiguous_alias revision_fence no_approval_no_grant");
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=entity_dictionary");
    // Authored-source independent starts: duplicate import retains one immutable
    // snapshot, distinct missing section/snapshot, conflict cannot replace bytes.
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=authored_sources");
    Box::pin(async {
        use operation_protocol::compile_unadmitted_inline_step_v1;
        use truth_domain::authored_source::{
            AuthoredSourceImportV1,AuthoredSourceOriginV1,AuthoredSourceReceiptV1,
            DeclaredMaterialPermissionV1,
        };
        use truth_domain::source_catalog::{SourceCatalogReadV1,SourceCatalogReadResultV1,
            SourceCatalogSelectionV1,SourceSnapshotRefV1,SourceProvenanceV1,SourceCatalogFilterV1,SourceCatalogOriginV1};
        let material=AuthoredSourceImportV1 {
            scope:schema_scope.clone(),origin:AuthoredSourceOriginV1::CustomerQuestion,
            origin_reference:"interview 1".into(),
            permission:DeclaredMaterialPermissionV1::InternalResearch,
            observed_at_utc_seconds:123,text:"  Exact question\r\nСколько стоит стол?  ".into(),
        };
        let cursor=SourceSnapshotRefV1 {source_key:format!("authored:{}",material.source_key()),snapshot_ref:material.snapshot_key()};
        let read=|section_order:usize| SourceCatalogReadV1 {
            scope:material.scope.clone(),selection:SourceCatalogSelectionV1::ExactSection {
                reference:cursor.fragment(section_order.to_string()),
            },
        };
        use truth_domain::source_catalog::SourceCorpusCursorV1;
        let corpus_page=|after| SourceCatalogReadV1 {
            scope:material.scope.clone(),selection:SourceCatalogSelectionV1::ListCorpusSections {after,limit:1},
        };
        let section_page=|snapshot,offset,limit| SourceCatalogReadV1 {
            scope:material.scope.clone(),selection:SourceCatalogSelectionV1::ListSections {
                snapshot,offset,limit,
            },
        };
        let list=|after| SourceCatalogReadV1 {
            scope:material.scope.clone(),selection:SourceCatalogSelectionV1::ListSnapshots {
                source_key:Some(cursor.source_key.clone()),filter:None,after,limit:1,
            },
        };
        let search=|origin,query:&str,from,to| SourceCatalogReadV1 {
            scope:material.scope.clone(),selection:SourceCatalogSelectionV1::ListSnapshots {
                source_key:None,after:None,limit:1,filter:Some(SourceCatalogFilterV1 {
                    query:Some(query.into()),origin:Some(origin),
                    observed_from_utc_seconds:from,observed_to_utc_seconds:to,
                }),
            },
        };
        let mut second=material.clone();second.text="Second question".into();
        let mut mirror=material.clone();mirror.origin_reference="interview 1 archived copy".into();
        let mut reobserved=material.clone();reobserved.observed_at_utc_seconds=124;
        let (first_page,second_page)=if material.snapshot_key()<second.snapshot_key() {
            (&material,&second)
        } else {(&second,&material)};
        let page_cursor=SourceSnapshotRefV1 {source_key:cursor.source_key.clone(),snapshot_ref:first_page.snapshot_key()};
        let history=|after| SourceCatalogReadV1 {
            scope:material.scope.clone(),selection:SourceCatalogSelectionV1::ListObservations {
                source_key:cursor.source_key.clone(),after,limit:2,
            },
        };
        let history_cursor=truth_domain::source_catalog::SourceObservationCursorV1 {
            observed_at_utc_seconds:123,snapshot_ref:second_page.snapshot_key(),
        };
        use truth_domain::vector_embedding_contract::{
            EmbeddingRequestV1,EmbeddingCorpusV1,EmbeddingProfileV1,
            EmbeddingModelV1,EmbeddingDimensionV1,EmbeddingModeV1,
        };
        use truth_domain::vector_sources::{PrepareSourceEmbeddingsV1,SourceEmbeddingDocumentV1};
        let preparation=PrepareSourceEmbeddingsV1 {
            scope:material.scope.clone(),
            profile:EmbeddingProfileV1 {
                model:EmbeddingModelV1::Voyage4,
                dimension:EmbeddingDimensionV1::D256,
                mode:EmbeddingModeV1::Document,
            },
            documents:vec![SourceEmbeddingDocumentV1 {
                sections:vec![cursor.fragment("0".into())],
            }],
        };
        use truth_domain::vector_rerank::{PrepareSourceRerankV1,RerankModelV1,RerankSourceFreshnessV1,RerankRequestV1};
        let rank_preparation=PrepareSourceRerankV1 {
            scope:material.scope.clone(),model:RerankModelV1::Rerank3,query:"Сколько стоит стол?".into(),
            sections:vec![cursor.fragment("0".into()),second.section(0).unwrap().source],
            freshness:RerankSourceFreshnessV1::IncludeHistorical,
        };
        use truth_domain::vector_sources::{SourceSearchCandidatesV1,SourceSearchFreshnessV1,
            SourceVectorHitV1,SourceVectorScoreKindV1,ReviewedSourceSearchV1,SourceSearchExclusionV1,
            exact_source_read,source_point_id};
        use truth_domain::vector_embedding_contract::EmbeddingIdentityV1;
        let hit=|source:truth_domain::operations::FactSourceV1,text:&str,score:f32| {
            let mut identity=EmbeddingIdentityV1 {key:String::new(),
                source:Some(source.clone()),text_hash:blake3::hash(text.as_bytes()).to_hex().to_string(),
                context:None};
            identity.key=source_point_id(&material.scope,preparation.profile,&identity).unwrap();
            SourceVectorHitV1 {identity,score,read:exact_source_read(&material.scope,source)}
        };
        let exact=material.section(0).unwrap();
        let other=second.section(0).unwrap();
        let mut missing=exact.source.clone();missing.snapshot_ref="missing-snapshot".into();
        let mut missing_section=exact.source.clone();missing_section.section_id="999".into();
        let current_review=SourceSearchCandidatesV1 {
            query:None,query_hash:blake3::hash(b"warranty").to_hex().to_string(),
            profile:preparation.profile,scope:material.scope.clone(),
            score_kind:SourceVectorScoreKindV1::LexicalBm25,
            freshness:SourceSearchFreshnessV1::CurrentLatest,limit:10,exclude:vec![],index_observation:None,
            hits:vec![hit(exact.source.clone(),&exact.text,5.0),
                hit(other.source.clone(),&other.text,4.0),
                hit(exact.source.clone(),"tampered",3.0),
                hit(missing,&exact.text,2.0),hit(missing_section,&exact.text,1.0)],
        };
        current_review.validate(tenant).unwrap();
        let mut historical_review=current_review.clone();
        historical_review.freshness=SourceSearchFreshnessV1::IncludeHistorical;
        use truth_domain::vector_sources::{ExpectedSourceSectionV1,SourceIndexObservationV1,
            SourceIndexSectionObservationV1,SourceIndexSectionStateV1};
        let observation=|source:truth_domain::operations::FactSourceV1,text:&str,active_points,inactive_points| {
            SourceIndexSectionObservationV1 {
                expected:ExpectedSourceSectionV1 {source,text_hash:blake3::hash(text.as_bytes()).to_hex().to_string()},
                active_points,inactive_points,
            }
        };
        let inspection=SourceIndexObservationV1 {collection_present:true,active_points:1,sections:vec![
            observation(exact.source.clone(),&exact.text,0,1),
            observation(other.source.clone(),&other.text,0,0),
            observation(current_review.hits[3].identity.source.clone().unwrap(),&exact.text,1,0),
            observation(current_review.hits[4].identity.source.clone().unwrap(),&exact.text,0,0),
        ]};
        historical_review.index_observation=Some(inspection.clone());
        let mut empty_review=current_review.clone();empty_review.hits.clear();
        empty_review.index_observation=Some(inspection.clone());
        let mut mirrored_review=historical_review.clone();
        let mirror_section=mirror.section(0).unwrap();
        mirrored_review.hits.push(hit(mirror_section.source.clone(),&mirror_section.text,0.5));
        let mut changed_hash=historical_review.clone();
        changed_hash.index_observation.as_mut().unwrap().sections[0].expected.text_hash="a".repeat(64);
        let mut current_only=rank_preparation.clone();current_only.freshness=RerankSourceFreshnessV1::CurrentOnly;
        let mut missing_rank=rank_preparation.clone();missing_rank.sections[0].section_id="999".into();
        for (case,contract,bytes) in [
            ("knowledge_owner_invalid_wire",ImportAuthoredSource::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ImportSuppliedPdf::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ImportSuppliedOffice::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",PrepareSourceEmbeddings::contract(),b"{}".to_vec()),
            ("missing",ReadSourceCatalog::contract(),serde_json::to_vec(&read(0)).unwrap()),
            ("import",ImportAuthoredSource::contract(),serde_json::to_vec(&material).unwrap()),
            ("repeat",ImportAuthoredSource::contract(),serde_json::to_vec(&material).unwrap()),
            ("second",ImportAuthoredSource::contract(),serde_json::to_vec(&second).unwrap()),
            ("review_tie",ReviewSourceSearch::contract(),serde_json::to_vec(&current_review).unwrap()),
            ("reobserved",ImportAuthoredSource::contract(),serde_json::to_vec(&reobserved).unwrap()),
            ("review_current",ReviewSourceSearch::contract(),serde_json::to_vec(&current_review).unwrap()),
            ("review_v2_historical",ReviewSourceSearchV2::contract(),serde_json::to_vec(&historical_review).unwrap()),
            ("review_v2_current",ReviewSourceSearchV2::contract(),serde_json::to_vec(&current_review).unwrap()),
            ("knowledge_owner_invalid_wire",ReviewSourceSearchV2::contract(),b"{}".to_vec()),
            ("review_historical",ReviewSourceSearch::contract(),serde_json::to_vec(&historical_review).unwrap()),
            ("review_empty",ReviewSourceSearch::contract(),serde_json::to_vec(&empty_review).unwrap()),
            ("review_changed_hash",ReviewSourceSearch::contract(),serde_json::to_vec(&changed_hash).unwrap()),
            ("history1",ReadSourceCatalog::contract(),serde_json::to_vec(&history(None)).unwrap()),
            ("history2",ReadSourceCatalog::contract(),serde_json::to_vec(&history(Some(history_cursor.clone()))).unwrap()),
            ("page1",ReadSourceCatalog::contract(),serde_json::to_vec(&list(None)).unwrap()),
            ("page2",ReadSourceCatalog::contract(),serde_json::to_vec(&list(Some(page_cursor.clone()))).unwrap()),
            ("search",ReadSourceCatalog::contract(),serde_json::to_vec(&search(SourceCatalogOriginV1::CustomerQuestion,"EXACT QUESTION",Some(123),Some(123))).unwrap()),
            ("search_origin_miss",ReadSourceCatalog::contract(),serde_json::to_vec(&search(SourceCatalogOriginV1::Captured,"Exact question",None,None)).unwrap()),
            ("search_date_miss",ReadSourceCatalog::contract(),serde_json::to_vec(&search(SourceCatalogOriginV1::CustomerQuestion,"Exact question",Some(124),None)).unwrap()),
            ("exact",ReadSourceCatalog::contract(),serde_json::to_vec(&read(0)).unwrap()),
            ("section_page",ReadSourceCatalog::contract(),serde_json::to_vec(&section_page(cursor.clone(),0,1)).unwrap()),
            ("section_end",ReadSourceCatalog::contract(),serde_json::to_vec(&section_page(cursor.clone(),material.summary().section_count as u32,1)).unwrap()),
            ("section_missing",ReadSourceCatalog::contract(),serde_json::to_vec(&section_page(SourceSnapshotRefV1 {snapshot_ref:"missing".into(),..cursor.clone()},0,1)).unwrap()),
            ("corpus_next",ReadSourceCatalog::contract(),serde_json::to_vec(&corpus_page(Some(SourceCorpusCursorV1::AfterSnapshot {snapshot:page_cursor.clone()}))).unwrap()),
            ("prepare",PrepareSourceEmbeddings::contract(),serde_json::to_vec(&preparation).unwrap()),
            ("prepare_rank",PrepareSourceRerank::contract(),serde_json::to_vec(&rank_preparation).unwrap()),
            ("rank_unassessed_denied",PrepareSourceRerank::contract(),serde_json::to_vec(&current_only).unwrap()),
            ("rank_missing_denied",PrepareSourceRerank::contract(),serde_json::to_vec(&missing_rank).unwrap()),
            ("missing_section",ReadSourceCatalog::contract(),serde_json::to_vec(&read(9)).unwrap()),
            ("import_mirror",ImportAuthoredSource::contract(),serde_json::to_vec(&mirror).unwrap()),
            ("review_v2_mirrors",ReviewSourceSearchV2::contract(),serde_json::to_vec(&mirrored_review).unwrap()),
        ] {
            let run_id=Uuid::new_v4();
            let (run,_)=compile_unadmitted_inline_step_v1(&routes,tenant,&run_id.to_string(),
                &contract.reference,&bytes).unwrap();
            let start=serde_json::to_vec(&run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(topic.context_key()).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap());
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap();
            if case=="knowledge_owner_invalid_wire" {
                assert!(completed.is_err());
                verify_knowledge_owner_refusal(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
                continue;
            }
            if matches!(case,"rank_unassessed_denied"|"rank_missing_denied") {
                assert!(completed.is_err(),"{case}");
                continue;
            }
            let receipt:OperationDagReceiptV1=completed.unwrap().to_value(&PayloadConverter::serde_json());
            let output=&receipt.artifacts[&"result".into()].payload;
            if contract.reference==ImportAuthoredSource::contract().reference {
                let result:AuthoredSourceReceiptV1=serde_json::from_slice(output).unwrap();
                let expected=match case {"second"=>&second,"reobserved"=>&reobserved,"import_mirror"=>&mirror,_=>&material};
                assert_eq!(result.source,expected.summary());
            } else if contract.reference==ReviewSourceSearchV2::contract().reference {
                let reviewed:ReviewedSourceSearchV2=serde_json::from_slice(output).unwrap();
                if case=="review_v2_historical" {
                    assert_eq!(reviewed.review.accepted_count,2);
                    assert_eq!(reviewed.quotes.len(),2);
                    assert_eq!(reviewed.quotes[0].quote,exact.text);
                    assert_eq!(reviewed.quotes[0].byte_end,exact.text.len());
                    assert_eq!(reviewed.quotes[0].source.reference,cursor);
                    assert_eq!(reviewed.quotes[1].quote,other.text);
                    assert_eq!(reviewed.content_groups.len(),2);
                } else if case=="review_v2_mirrors" {
                    assert_eq!(reviewed.review.accepted_count,3);
                    assert_eq!(reviewed.content_groups.len(),2);
                    assert_eq!(reviewed.content_groups[0].candidate_indices,vec![0,5]);
                    assert_eq!(reviewed.content_groups[0].source_count,2);
                    assert_ne!(reviewed.quotes[0].source.provenance,reviewed.quotes[2].source.provenance);
                } else {
                    assert_eq!(reviewed.review.accepted_count,0);
                    assert!(reviewed.quotes.is_empty());
                }
                gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
                verify_knowledge_owner_replays(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
                eprintln!("CI_STAGE3_SOURCE_REVIEW_V2=PASS {case} exact_quote revision coverage replay");
            } else if contract.reference==ReviewSourceSearch::contract().reference {
                let reviewed:ReviewedSourceSearchV1=serde_json::from_slice(output).unwrap();
                assert_eq!(reviewed.query_hash,current_review.query_hash);
                assert!(reviewed.assessed_at_utc_seconds>124);
                if matches!(case,"review_empty"|"review_historical"|"review_changed_hash") {
                    let index=reviewed.index_observation.as_ref().unwrap();
                    assert_eq!(index.active_points,1);
                    assert_eq!(index.sections.len(),4);
                    use SourceIndexSectionStateV1 as S;
                    use SourceSearchExclusionV1 as E;
                    let actual=index.sections.iter().map(|s|(s.state,s.catalog.exclusion)).collect::<Vec<_>>();
                    let expected=match case {
                        "review_empty"=>vec![(S::NotEligible,Some(E::PolicyUnknown)),(S::NotEligible,Some(E::Superseded)),(S::NotEligible,Some(E::SnapshotMissing)),(S::NotEligible,Some(E::SectionMissing))],
                        "review_historical"=>vec![(S::AwaitingActivation,None),(S::NoMatchingPoint,None),(S::NotEligible,Some(E::SnapshotMissing)),(S::NotEligible,Some(E::SectionMissing))],
                        "review_changed_hash"=>vec![(S::NotEligible,Some(E::TextChanged)),(S::NoMatchingPoint,None),(S::NotEligible,Some(E::SnapshotMissing)),(S::NotEligible,Some(E::SectionMissing))],
                        _=>unreachable!(),
                    };
                    assert_eq!(actual,expected);
                    assert_eq!(index.sections[0].catalog.catalog_text_hash.as_ref(),Some(&inspection.sections[0].expected.text_hash));
                    assert_eq!(index.sections[2].observation.active_points,1);
                    assert_eq!(index.sections[2].catalog.catalog_text_hash,None);
                    eprintln!("CI_SOURCE_INDEX_CATALOG_REVIEW=PASS {case}");
                } else {
                    assert!(reviewed.index_observation.is_none());
                }
                if case=="review_empty" {
                    assert_eq!(reviewed.candidate_count,0);
                    assert_eq!(reviewed.accepted_count,0);
                    assert!(reviewed.assessments.is_empty());
                    assert_eq!(reviewed.continuation,truth_domain::vector_sources::SourceSearchContinuationV1::NoNewCandidates);
                } else {
                    use SourceSearchExclusionV1 as E;
                    assert_eq!(reviewed.candidate_count,5);
                    let exclusions=reviewed.assessments.iter().map(|a|a.exclusion).collect::<Vec<_>>();
                    let expected=match case {
                        "review_tie"=>vec![Some(E::AmbiguousLatest),Some(E::AmbiguousLatest),Some(E::TextChanged),Some(E::SnapshotMissing),Some(E::SectionMissing)],
                        "review_current"=>vec![Some(E::PolicyUnknown),Some(E::Superseded),Some(E::TextChanged),Some(E::SnapshotMissing),Some(E::SectionMissing)],
                        "review_historical"|"review_changed_hash"=>vec![None,None,Some(E::TextChanged),Some(E::SnapshotMissing),Some(E::SectionMissing)],
                        _=>panic!("unexpected review case"),
                    };
                    assert_eq!(exclusions,expected);
                    assert_eq!(reviewed.accepted_count,if matches!(case,"review_historical"|"review_changed_hash") {2} else {0});
                    let truth_domain::vector_sources::SourceSearchContinuationV1::Retry {exclude}=reviewed.continuation else {panic!("expected continuation")};
                    let mut expected=current_review.hits.iter().map(|h|h.identity.key.clone()).collect::<Vec<_>>();
                    expected.sort();assert_eq!(exclude,expected);
                }
                eprintln!("CI_SOURCE_SEARCH_REVIEW=PASS {case} exact_section newest_observation policy no_silent_refill");
            } else if contract.reference==PrepareSourceEmbeddings::contract().reference {
                let prepared:EmbeddingRequestV1=serde_json::from_slice(output).unwrap();
                assert_eq!(prepared.scope,preparation.scope);
                assert_eq!(prepared.profile,preparation.profile);
                assert_eq!(prepared.identities(tenant).unwrap().len(),1);
                let EmbeddingCorpusV1::Text {items}=prepared.corpus else {
                    panic!("expected prepared text corpus");
                };
                assert_eq!(items.len(),1);
                let section=material.section(0).unwrap();
                assert_eq!(items[0].text,section.text);
                assert_eq!(items[0].source.as_ref(),Some(&section.source));
            } else if contract.reference==PrepareSourceRerank::contract().reference {
                let prepared:RerankRequestV1=serde_json::from_slice(output).unwrap();
                prepared.validate(tenant).unwrap();
                assert_eq!(prepared.scope,rank_preparation.scope);
                assert_eq!(prepared.query,rank_preparation.query);
                assert_eq!(prepared.model,rank_preparation.model);
                assert_eq!(prepared.documents.len(),2);
                for (doc,section) in prepared.documents.iter().zip([material.section(0).unwrap(),second.section(0).unwrap()]) {
                    assert_eq!(doc.text,section.text);
                    assert_eq!(doc.source.as_ref(),Some(&section.source));
                }
                assert_ne!(prepared.documents[0].key,prepared.documents[1].key);
                eprintln!("CI_SOURCE_RERANK_PREPARE=PASS exact_saved_sections two_snapshots stable_ids");
            } else {
                let result:SourceCatalogReadResultV1=serde_json::from_slice(output).unwrap();
                let check_summary=|source:&truth_domain::source_catalog::SourceSnapshotSummaryV1,
                                   expected:&AuthoredSourceImportV1| {
                    let summary=expected.summary();
                    assert_eq!(source.reference.source_key,format!("authored:{}",summary.source_key));
                    assert_eq!(source.reference.snapshot_ref,summary.snapshot_key);
                    assert_eq!(source.content_hash,summary.content_hash);
                    assert_eq!(source.observed_at_utc_seconds,summary.observed_at_utc_seconds);
                    let original=expected.snapshot_key()==material.snapshot_key();
                    assert_eq!(source.latest_observed_at_utc_seconds,if original {124} else {123});
                    assert_eq!(source.observation_count,if original {2} else {1});
                    assert!(source.recorded_at_utc_seconds>0);
                    assert_eq!(source.published_at_utc_seconds,None);
                    assert!(source.assessment.policy.is_none());
                    assert!(source.assessment.assessed_at_utc_seconds>0);
                    assert_eq!(source.assessment.freshness,truth_domain::source_catalog::SourceFreshnessV1::PolicyUnknown);
                    assert_eq!(source.first_section,expected.section(0).map(|s|s.source));
                    assert_eq!(source.provenance,SourceProvenanceV1::Authored {
                        origin:summary.origin,origin_reference:summary.origin_reference,permission:summary.permission});
                };
                match (case,result) {
                    ("missing"|"section_missing",SourceCatalogReadResultV1::SnapshotNotFound)=>{},
                    ("section_page",SourceCatalogReadResultV1::Sections {source,sections,next_offset})=>{
                        check_summary(&source,&material);
                        let exact=material.section(0).unwrap();
                        assert_eq!(sections.len(),1);
                        assert_eq!(sections[0].source,exact.source);
                        assert_eq!(sections[0].text_hash,blake3::hash(exact.text.as_bytes()).to_hex().to_string());
                        assert_eq!(next_offset,if source.section_count>1 {Some(1)} else {None});
                    }
                    ("corpus_next",SourceCatalogReadResultV1::CorpusSections {scope,source,sections,next_after})=>{
                        assert_eq!(scope,material.scope);
                        assert_eq!(sections.len(),usize::from(source.section_count>0));
                        check_summary(&source,second_page);
                        let exact=second_page.section(0).unwrap();
                        assert_eq!(sections[0].source,exact.source);
                        assert_eq!(sections[0].text_hash,blake3::hash(exact.text.as_bytes()).to_hex().to_string());
                        let expected=if source.section_count>1 {
                            SourceCorpusCursorV1::WithinSnapshot {snapshot:source.reference,offset:1}
                        } else {SourceCorpusCursorV1::AfterSnapshot {snapshot:source.reference}};
                        assert_eq!(next_after,expected);
                    }
                    ("section_end",SourceCatalogReadResultV1::Sections {source,sections,next_offset})=>{
                        check_summary(&source,&material);
                        assert!(sections.is_empty());
                        assert_eq!(next_offset,None);
                        eprintln!("CI_SOURCE_CATALOG_SECTION_PAGE=PASS exact_hash immutable_offset end missing");
                    }
                    ("history1",SourceCatalogReadResultV1::Observations {observations,next_after})=>{
                        assert_eq!(observations.len(),2);
                        assert_eq!(observations[0].reference.snapshot_ref,first_page.snapshot_key());
                        assert_eq!(observations[1].reference.snapshot_ref,second_page.snapshot_key());
                        assert!(observations.iter().all(|o|o.observed_at_utc_seconds==123 && o.recorded_at_utc_seconds>0));
                        assert_eq!(next_after,Some(history_cursor.clone()));
                    }
                    ("history2",SourceCatalogReadResultV1::Observations {observations,next_after})=>{
                        assert_eq!(observations.len(),1);
                        assert_eq!(observations[0].reference,cursor);
                        assert_eq!(observations[0].observed_at_utc_seconds,124);
                        assert!(next_after.is_none());
                    }
                    ("page1",SourceCatalogReadResultV1::Listed {sources,next_after})=>{
                        assert_eq!(sources.len(),1);check_summary(&sources[0],first_page);
                        assert_eq!(next_after,Some(page_cursor.clone()));
                    }
                    ("page2",SourceCatalogReadResultV1::Listed {sources,next_after})=>{
                        assert_eq!(sources.len(),1);check_summary(&sources[0],second_page);assert!(next_after.is_none());
                    }
                    ("search",SourceCatalogReadResultV1::Listed {sources,next_after})=>{
                        assert_eq!(sources.len(),1);check_summary(&sources[0],&material);assert!(next_after.is_none());
                    }
                    ("search_origin_miss"|"search_date_miss",SourceCatalogReadResultV1::Listed {sources,next_after})=>{
                        assert!(sources.is_empty());assert!(next_after.is_none());
                    }
                    ("exact",SourceCatalogReadResultV1::Found {source,section,section_content_hash,next_section})=>{
                        check_summary(&source,&material);assert_eq!(section,material.section(0).unwrap());
                        assert_eq!(section_content_hash,blake3::hash(section.text.as_bytes()).to_hex().to_string());
                        assert_eq!(next_section,material.section(1).map(|s|s.source));
                    }
                    ("missing_section",SourceCatalogReadResultV1::SectionNotFound {source})=>check_summary(&source,&material),
                    _=>panic!("unknown read case"),
                }
            }
            let counts:(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0));
            gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
            if matches!(case,"import"|"prepare") {
                verify_knowledge_owner_replays(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
            }
        }
        let count:(i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM kb.authored_source_snapshots_v1 WHERE context_key=$1),
                    (SELECT count(*) FROM pipeline.authored_source_receipts_v1 WHERE context_key=$1)")
            .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
        // The signed HTTP fixture also imported one distinct full-size source.
        let large_count:(i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM kb.authored_source_snapshots_v1
                        WHERE context_key=$1 AND material->>'origin_reference'='native-large-document'),
                    (SELECT count(*) FROM pipeline.authored_source_receipts_v1 r
                        JOIN kb.authored_source_snapshots_v1 a USING(context_key,source_key,snapshot_key)
                        WHERE r.context_key=$1 AND a.material->>'origin_reference'='native-large-document')")
            .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(large_count,(1,1));
        assert_eq!(count,(4,6));
        let compact:sqlx::types::Json<serde_json::Value>=sqlx::query_scalar(
            "SELECT pipeline.source_catalog_rows_v1($1,$2,$3,NULL,NULL,NULL,16)")
            .bind(topic.context_key()).bind(tenant).bind(&cursor.source_key)
            .fetch_one(&pg.pool).await.unwrap();
        let rows=compact.0.as_array().unwrap();
        assert_eq!(rows.len(),2);
        for row in rows {
            assert!(row.get("material").is_none());
            assert!(row["summary"].get("text").is_none());
            let summary:truth_domain::authored_source::AuthoredSourceSummaryV1=serde_json::from_value(row["summary"].clone()).unwrap();
            assert!(summary==material.summary() || summary==second.summary());
        }
        // Walk from the beginning with exactly the returned continuation.
        // Compare the entire registered fixture against the authoritative
        // snapshot catalog, including the independently imported large source.
        let catalog_rows:sqlx::types::Json<serde_json::Value>=sqlx::query_scalar(
            "SELECT pipeline.source_catalog_rows_v1($1,$2,NULL,NULL,NULL,NULL,128)")
            .bind(topic.context_key()).bind(tenant).fetch_one(&pg.pool).await.unwrap();
        let mut expected_counts=std::collections::BTreeMap::new();
        for row in catalog_rows.0.as_array().unwrap() {
            let (reference,count)=if row["kind"]=="authored" {
                let summary:truth_domain::authored_source::AuthoredSourceSummaryV1=serde_json::from_value(row["summary"].clone()).unwrap();
                (SourceSnapshotRefV1 {source_key:format!("authored:{}",summary.source_key),snapshot_ref:summary.snapshot_key},summary.section_count)
            } else {
                (SourceSnapshotRefV1 {source_key:row["source_key"].as_str().unwrap().into(),snapshot_ref:row["snapshot_ref"].as_str().unwrap().into()},row["section_ids"].as_array().unwrap().len())
            };
            assert!(expected_counts.insert(reference,count).is_none());
        }
        let mut seen_counts=std::collections::BTreeMap::<SourceSnapshotRefV1,usize>::new();
        let mut seen_sections=std::collections::BTreeSet::new();
        let mut after=None;
        let mut completed_walk=false;
        let mut continued_within=false;
        let contract=ReadSourceCatalog::contract();
        // This cap is only a fixture termination assertion, not a product limit.
        for _ in 0..128 {
            let request=SourceCatalogReadV1 {scope:material.scope.clone(),
                selection:SourceCatalogSelectionV1::ListCorpusSections {after:after.clone(),limit:16}};
            let run_id=Uuid::new_v4();
            let bytes=serde_json::to_vec(&request).unwrap();
            let (run,_)=compile_unadmitted_inline_step_v1(&routes,tenant,&run_id.to_string(),
                &contract.reference,&bytes).unwrap();
            let start=serde_json::to_vec(&run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(topic.context_key()).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap());
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().unwrap();
            let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
            let page:SourceCatalogReadResultV1=serde_json::from_slice(&receipt.artifacts[&"result".into()].payload).unwrap();
            gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
            match page {
                SourceCatalogReadResultV1::CorpusSections {scope,source,sections,next_after}=>{
                    assert_eq!(scope,material.scope);
                    assert!(sections.len()<=16);
                    assert_eq!(expected_counts.get(&source.reference),Some(&source.section_count));
                    let count=seen_counts.entry(source.reference.clone()).or_default();
                    *count+=sections.len();
                    for section in sections {
                        assert_eq!(section.source.source_key,source.reference.source_key);
                        assert_eq!(section.source.snapshot_ref,source.reference.snapshot_ref);
                        assert!(seen_sections.insert((section.source.source_key,section.source.snapshot_ref,section.source.section_id)));
                    }
                    assert_ne!(after.as_ref(),Some(&next_after));
                    if matches!(&next_after,SourceCorpusCursorV1::WithinSnapshot {..}) {
                        continued_within=true;
                    }
                    after=Some(next_after);
                }
                SourceCatalogReadResultV1::CorpusEnd {scope}=>{
                    assert_eq!(scope,material.scope);
                    completed_walk=true;
                    break;
                }
                _=>panic!("unexpected corpus page"),
            }
        }
        assert!(completed_walk);
        assert!(continued_within);
        assert_eq!(seen_counts,expected_counts);
        eprintln!("CI_SOURCE_CATALOG_CORPUS_CURSOR=PASS full_walk exact_counts unique_sections continuation end");
        eprintln!("CI_AUTHORED_SOURCE=PASS import automatic_identity repeated_observation changed_snapshot exact_section keyset_pages missing no_approval_no_grant");

        // A real multi-node installed-policy DAG, not three unrelated Starts.
        // Authored input is known before execution; ordering does not falsely
        // label the read requests as Produced output of the import.
        use operation_protocol::{compile_unadmitted_inline_recipe, InlinePureRecipe,
            InlinePureRecipeStep, InlinePureSource, OwnerResultV1};
        let mut composed=material.clone();
        composed.origin_reference="composition interview".into();
        let reference=SourceSnapshotRefV1 {
            source_key:format!("authored:{}",composed.source_key()),
            snapshot_ref:composed.snapshot_key(),
        };
        let exact=SourceCatalogReadV1 {
            scope:composed.scope.clone(),selection:SourceCatalogSelectionV1::ExactSection {
                reference:reference.fragment("0".into()),
            },
        };
        let observations=SourceCatalogReadV1 {
            scope:composed.scope.clone(),selection:SourceCatalogSelectionV1::ListObservations {
                source_key:reference.source_key.clone(),after:None,limit:2,
            },
        };
        let steps=[
            ("save",ImportAuthoredSource::contract(),serde_json::to_vec(&composed).unwrap(),BTreeSet::new()),
            ("section",ReadSourceCatalog::contract(),serde_json::to_vec(&exact).unwrap(),BTreeSet::from(["save".into()])),
            ("history",ReadSourceCatalog::contract(),serde_json::to_vec(&observations).unwrap(),BTreeSet::from(["save".into()])),
        ].into_iter().map(|(id,contract,payload,after)| InlinePureRecipeStep {
            id:id.into(),operation:contract.reference,
            inputs:BTreeMap::from([(contract.inputs.keys().next().unwrap().clone(),InlinePureSource::Literal {payload})]),
            after,
        }).collect();
        let run_id=Uuid::new_v4();
        let (run,_)=compile_unadmitted_inline_recipe(&routes,tenant,&run_id.to_string(),&InlinePureRecipe {steps}).unwrap();
        let start=serde_json::to_vec(&run).unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run_id).bind(topic.context_key()).bind("ci-native-principal").bind(&start)
            .fetch_one(&policy_start_pg).await.unwrap());
        let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&run,&PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,
                operation_dag_parent_workflow_id_v2(&run_id.to_string())).build()).await.unwrap();
        let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
            .await.unwrap().unwrap();
        let receipt:OperationDagReceiptV1=completed.to_value(&PayloadConverter::serde_json());
        Box::pin(observe_native_receipt(&client,&receipt)).await;
        assert_eq!(receipt.plan_hash,run.plan.hash);
        assert_eq!(receipt.owner_results.len(),3);
        assert_eq!(receipt.order[0].as_str(),"save");
        for (instance,result) in &receipt.owner_results {
            let child=client.get_workflow_handle::<UntypedWorkflow>(
                operation_protocol::owner_child_workflow_id_v2(&result.dispatch_execution_key));
            let completed=timeout(Duration::from_secs(90),child.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap().unwrap();
            let actual:OwnerResultV1=completed.to_value(&PayloadConverter::serde_json());
            assert_eq!(operation_protocol::canonical_owner_result_hash(&actual).unwrap(),
                operation_protocol::canonical_owner_result_hash(result).unwrap());
            let payload=&result.outputs.values().next().unwrap().payload;
            match instance.as_str() {
                "save"=>{
                    let saved:AuthoredSourceReceiptV1=serde_json::from_slice(payload).unwrap();
                    assert_eq!(saved.source,composed.summary());
                }
                "section"=>{
                    let read:SourceCatalogReadResultV1=serde_json::from_slice(payload).unwrap();
                    assert!(matches!(read,SourceCatalogReadResultV1::Found {section,..}
                        if section==composed.section(0).unwrap()));
                }
                "history"=>{
                    let read:SourceCatalogReadResultV1=serde_json::from_slice(payload).unwrap();
                    assert!(matches!(read,SourceCatalogReadResultV1::Observations {observations,next_after}
                        if observations.len()==1 && observations[0].reference==reference && next_after.is_none()));
                }
                _=>panic!("unexpected composed node"),
            }
        }
        let counts:(i64,i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM pipeline.authored_source_receipts_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                    (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(counts,(1,0,0));
        eprintln!("CI_KNOWLEDGE_COMPOSITION=PASS one_parent three_native_children external_ordering independent_readback no_approval_no_grant");
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=authored_sources");
    // Versioned source policy does not mutate prior decisions or source content.
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=source_policy");
    Box::pin(async {
        use operation_protocol::compile_unadmitted_inline_step_v1;
        use truth_domain::operations::{FactAuthorityClassV1,FactSourcePolicyV1};
        use truth_domain::source_policy::{
            PolicySourceV1,SourcePolicyCommitV1,SourcePolicyReadV1,SourcePolicyReadResultV1,
            SourcePolicyReceiptV1,SourcePolicyStatusV1,SourcePolicyV1,
        };
        let source=PolicySourceV1::Authored {key:truth_domain::authored_source::AuthoredSourceOriginV1::CustomerQuestion.source_key("interview 1")};
        let first=SourcePolicyCommitV1 {
            expected_revision:0,policy:SourcePolicyV1 {
                scope:schema_scope.clone(),source:source.clone(),revision:1,
                status:SourcePolicyStatusV1::Enabled,
                authority:FactSourcePolicyV1 {
                    authority_class:FactAuthorityClassV1::Unknown,trust_level:0,
                    independence_group_key:Some("interview".into()),
                },
                freshness_ttl_days:30,reason:"Customer input, not certification".into(),
            },
        };
        let mut withdrawn=first.clone();withdrawn.expected_revision=1;
        withdrawn.policy.revision=2;withdrawn.policy.status=SourcePolicyStatusV1::Withdrawn;
        withdrawn.policy.reason="Source no longer used".into();
        let mut missing=first.clone();missing.policy.source=PolicySourceV1::Authored {key:"absent".into()};
        let read=|version| SourcePolicyReadV1 {
            scope:schema_scope.clone(),source:source.clone(),version,
        };
        let catalog=truth_domain::source_catalog::SourceCatalogReadV1 {
            scope:schema_scope.clone(),selection:truth_domain::source_catalog::SourceCatalogSelectionV1::ListSnapshots {
                source_key:Some(format!("authored:{}",truth_domain::authored_source::AuthoredSourceOriginV1::CustomerQuestion.source_key("interview 1"))),
                filter:None,after:None,limit:2,
            },
        };
        let source_material=truth_domain::authored_source::AuthoredSourceImportV1 {
            scope:schema_scope.clone(),origin:truth_domain::authored_source::AuthoredSourceOriginV1::CustomerQuestion,
            origin_reference:"interview 1".into(),
            permission:truth_domain::authored_source::DeclaredMaterialPermissionV1::InternalResearch,
            observed_at_utc_seconds:123,text:"  Exact question\r\nСколько стоит стол?  ".into(),
        };
        let historical_rank=truth_domain::vector_rerank::PrepareSourceRerankV1 {
            scope:schema_scope.clone(),model:truth_domain::vector_rerank::RerankModelV1::Rerank3,
            query:"warranty".into(),sections:vec![source_material.section(0).unwrap().source],
            freshness:truth_domain::vector_rerank::RerankSourceFreshnessV1::IncludeHistorical,
        };
        let mut current_rank=historical_rank.clone();
        current_rank.freshness=truth_domain::vector_rerank::RerankSourceFreshnessV1::CurrentOnly;
        use truth_domain::vector_sources::{SourceSearchCandidatesV1,SourceSearchFreshnessV1,
            SourceVectorHitV1,SourceVectorScoreKindV1,ReviewedSourceSearchV1,SourceSearchExclusionV1,
            exact_source_read,source_point_id};
        use truth_domain::vector_embedding_contract::{EmbeddingIdentityV1,EmbeddingProfileV1,
            EmbeddingModeV1,EmbeddingModelV1,EmbeddingDimensionV1};
        let profile=EmbeddingProfileV1 {model:EmbeddingModelV1::Voyage4,
            dimension:EmbeddingDimensionV1::D256,mode:EmbeddingModeV1::Document};
        let section=source_material.section(0).unwrap();
        let mut identity=EmbeddingIdentityV1 {key:String::new(),text_hash:blake3::hash(section.text.as_bytes()).to_hex().to_string(),
            source:Some(section.source.clone()),context:None};
        identity.key=source_point_id(&schema_scope,profile,&identity).unwrap();
        let current_review=SourceSearchCandidatesV1 {
            scope:schema_scope.clone(),profile,query:None,query_hash:blake3::hash(b"warranty").to_hex().to_string(),
            score_kind:SourceVectorScoreKindV1::LexicalBm25,
            freshness:SourceSearchFreshnessV1::CurrentLatest,limit:10,exclude:vec![],index_observation:None,
            hits:vec![SourceVectorHitV1 {identity,score:1.0,read:exact_source_read(&schema_scope,section.source)}],
        };
        let mut historical_review=current_review.clone();historical_review.freshness=SourceSearchFreshnessV1::IncludeHistorical;
        let mut recorded_first=None;
        let mut recorded_second=None;
        for (case,contract,bytes) in [
            ("knowledge_owner_invalid_wire",CommitSourcePolicy::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ReadSourcePolicy::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ReadSourceCatalog::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",PrepareSourceRerank::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ReviewSourceSearch::contract(),b"{}".to_vec()),
            ("missing",ReadSourcePolicy::contract(),serde_json::to_vec(&read(KnowledgeSchemaVersionV1::Current)).unwrap()),
            ("absent_source",CommitSourcePolicy::contract(),serde_json::to_vec(&missing).unwrap()),
            ("commit",CommitSourcePolicy::contract(),serde_json::to_vec(&first).unwrap()),
            ("catalog_enabled",ReadSourceCatalog::contract(),serde_json::to_vec(&catalog).unwrap()),
            ("rank_stale_denied",PrepareSourceRerank::contract(),serde_json::to_vec(&current_rank).unwrap()),
            ("rank_stale_explicit",PrepareSourceRerank::contract(),serde_json::to_vec(&historical_rank).unwrap()),
            ("review_stale",ReviewSourceSearch::contract(),serde_json::to_vec(&current_review).unwrap()),
            ("review_stale_explicit",ReviewSourceSearch::contract(),serde_json::to_vec(&historical_review).unwrap()),
            ("withdraw",CommitSourcePolicy::contract(),serde_json::to_vec(&withdrawn).unwrap()),
            ("review_withdrawn",ReviewSourceSearch::contract(),serde_json::to_vec(&historical_review).unwrap()),
            ("catalog_withdrawn",ReadSourceCatalog::contract(),serde_json::to_vec(&catalog).unwrap()),
            ("rank_withdrawn_denied",PrepareSourceRerank::contract(),serde_json::to_vec(&historical_rank).unwrap()),
            ("conflict",CommitSourcePolicy::contract(),serde_json::to_vec(&first).unwrap()),
            ("old",ReadSourcePolicy::contract(),serde_json::to_vec(&read(KnowledgeSchemaVersionV1::Exact {revision:1})).unwrap()),
            ("current",ReadSourcePolicy::contract(),serde_json::to_vec(&read(KnowledgeSchemaVersionV1::Current)).unwrap()),
        ] {
            let run_id=Uuid::new_v4();
            let (run,_)=compile_unadmitted_inline_step_v1(&routes,tenant,&run_id.to_string(),
                &contract.reference,&bytes).unwrap();
            let start=serde_json::to_vec(&run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(topic.context_key()).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap());
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap();
            if case=="knowledge_owner_invalid_wire" {
                assert!(completed.is_err());
                verify_knowledge_owner_refusal(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
                continue;
            }
            if matches!(case,"absent_source"|"conflict"|"rank_stale_denied"|"rank_withdrawn_denied") {
                assert!(completed.is_err());
                continue;
            }
            let receipt:OperationDagReceiptV1=completed.unwrap().to_value(&PayloadConverter::serde_json());
            let output=&receipt.artifacts[&"result".into()].payload;
            if contract.reference==CommitSourcePolicy::contract().reference {
                let result:SourcePolicyReceiptV1=serde_json::from_slice(output).unwrap();
                assert_eq!(result.recorded.recorded_by,"ci-native-principal");
                assert!(result.recorded.recorded_at_utc_seconds>0);
                if case=="commit" {
                    assert_eq!(result.recorded.policy,first.policy);
                    recorded_first=Some(result.recorded);
                } else {
                    assert_eq!(result.recorded.policy,withdrawn.policy);
                    recorded_second=Some(result.recorded);
                }
            } else if contract.reference==ReviewSourceSearch::contract().reference {
                let reviewed:ReviewedSourceSearchV1=serde_json::from_slice(output).unwrap();
                assert_eq!(reviewed.candidate_count,1);
                let expected=match case {
                    "review_stale"=>Some(SourceSearchExclusionV1::Stale),
                    "review_stale_explicit"=>None,
                    "review_withdrawn"=>Some(SourceSearchExclusionV1::Withdrawn),
                    _=>panic!("unexpected policy review"),
                };
                assert_eq!(reviewed.assessments[0].exclusion,expected);
                assert_eq!(reviewed.accepted_count,usize::from(expected.is_none()));
                assert_eq!(reviewed.assessments[0].policy_revision,Some(if case=="review_withdrawn" {2} else {1}));
                eprintln!("CI_SOURCE_SEARCH_POLICY=PASS {case}");
            } else if contract.reference==PrepareSourceRerank::contract().reference {
                let ranked_input:truth_domain::vector_rerank::RerankRequestV1=serde_json::from_slice(output).unwrap();
                assert_eq!(case,"rank_stale_explicit");
                assert_eq!(ranked_input.documents.len(),1);
                assert_eq!(ranked_input.documents[0].text,source_material.section(0).unwrap().text);
                assert_eq!(ranked_input.documents[0].source.as_ref(),Some(&historical_rank.sections[0]));
            } else if contract.reference==ReadSourceCatalog::contract().reference {
                use truth_domain::source_catalog::{SourceCatalogReadResultV1,SourceFreshnessV1};
                let result:SourceCatalogReadResultV1=serde_json::from_slice(output).unwrap();
                let SourceCatalogReadResultV1::Listed {sources,next_after}=result else {panic!("expected policy catalog")};
                assert_eq!(sources.len(),2);assert!(next_after.is_none());
                for source in sources {
                    let expected=if case=="catalog_enabled" {recorded_first.as_ref()} else {recorded_second.as_ref()};
                    assert_eq!(source.assessment.policy.as_ref(),expected);
                    if case=="catalog_enabled" {
                        assert!(matches!(source.assessment.freshness,SourceFreshnessV1::Stale {..}));
                    } else {
                        assert_eq!(source.assessment.freshness,SourceFreshnessV1::Withdrawn);
                    }
                }
            } else {
                let result:SourcePolicyReadResultV1=serde_json::from_slice(output).unwrap();
                let expected=match case {
                    "missing"=>SourcePolicyReadResultV1::NotFound,
                    "old"=>SourcePolicyReadResultV1::Found {recorded:recorded_first.clone().unwrap()},
                    "current"=>SourcePolicyReadResultV1::Found {recorded:recorded_second.clone().unwrap()},
                    _=>panic!("unknown policy read case"),
                };
                assert_eq!(result,expected);
            }
            let counts:(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0));
            gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
            if matches!(case,"commit"|"current"|"catalog_enabled"|"rank_stale_explicit"|"review_stale_explicit") {
                verify_knowledge_owner_replays(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
            }
        }
        let count:(i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM kb.source_policy_revisions_v1 WHERE context_key=$1),
                    (SELECT count(*) FROM pipeline.source_policy_receipts_v1 WHERE context_key=$1)")
            .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,(2,2));
        // A SQL-only storage boundary probe; no fabricated capture is
        // admitted through the owner. Roll back this fixture before the
        // next subject scenario. A noncompressible URL exercises the index.
        {
            let prefix="https://example.test/";
            let mut url=prefix.to_owned();
            while url.len()<4096 {
                url.push_str(&Uuid::new_v4().simple().to_string());
            }
            url.truncate(4096);
            let mut policy=first.policy.clone();
            policy.source=PolicySourceV1::Captured {key:url.clone()};
            policy.validate(tenant).unwrap();
            let mut tx=pg.pool.begin().await.unwrap();
            let stored:(String,i32)=sqlx::query_as(
                "INSERT INTO kb.source_policy_revisions_v1
                    (context_key,source_kind,source_key,revision,policy_doc,recorded_by)
                 VALUES($1,'captured',$2,1,$3,'ci-native-principal')
                 RETURNING source_key,octet_length(source_key_hash)")
                .bind(topic.context_key()).bind(&url).bind(sqlx::types::Json(&policy))
                .fetch_one(&mut *tx).await.unwrap();
            assert_eq!(stored,(url.clone(),32));
            let result:sqlx::types::Json<serde_json::Value>=sqlx::query_scalar(
                "SELECT pipeline.source_catalog_with_policies_v1($1,$2)")
                .bind(topic.context_key()).bind(sqlx::types::Json(serde_json::json!([
                    {"kind":"captured","source_key":url},
                    {"kind":"captured","source_key":"https://example.test/other"}
                ]))).fetch_one(&mut *tx).await.unwrap();
            assert_eq!(result.0[0]["policy"]["policy"],serde_json::to_value(&policy).unwrap());
            assert!(result.0[1]["policy"].is_null());
            tx.rollback().await.unwrap();
            eprintln!("CI_LONG_SOURCE_POLICY_INDEX=PASS exact_4096_bytes compact_index exact_lookup no_fabricated_capture");
        }
        eprintln!("CI_SOURCE_POLICY=PASS versioned_actor withdraw historical_read missing_source conflict no_approval_no_grant");
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=source_policy");
    // Generic candidate persistence against the stored schema, dictionary and
    // authored source. Exact quotation alone must not become verified Truth.
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=verified_knowledge_and_graph");
    Box::pin(async {
        use operation_protocol::compile_unadmitted_inline_step_v1;
        use truth_domain::authored_source::{
            AuthoredSourceImportV1,AuthoredSourceOriginV1,DeclaredMaterialPermissionV1,
        };
        use truth_domain::knowledge_candidate_store::{
            CandidateFindingV1,KnowledgeCandidateCommitV1,KnowledgeCandidateCommitResultV1,
            KnowledgeCandidateReadV1,KnowledgeCandidateReadResultV1,CandidateExpertDecisionV1,
            ExpertConclusionV1,ExpertEvidenceV1,ExpertEvidenceRelationV1,RecordedCandidateExpertDecisionV1,ExpertDecisionQueryV1,
            ExpertDecisionCursorV1,ExpertDecisionViewV1,ExpertDecisionPageV1,
            AdmissibilityFindingV1,KnowledgeAdmissibilityRequestV1,KnowledgeAdmissibilityReportV1,
            VerifiedKnowledgeCommitV1,VerifiedKnowledgeChangeV1,VerifiedKnowledgeCommitResultV1,
            VerifiedKnowledgeFindingV1,
        };
        use truth_domain::knowledge_model::{
            ClaimAssessmentStatusV1,ClaimEvidenceV1,ClaimIssueCodeV1,ClaimValidityV1,
            EntityRefV1,KnowledgeClaimV1,KnowledgeValueV1,
        };
        use truth_domain::operations::{FactApplicabilityV1,FactAuthorityClassV1,FactSourcePolicyV1};
        use truth_domain::source_policy::{PolicySourceV1,SourcePolicyCommitV1,SourcePolicyV1,SourcePolicyStatusV1};
        let now:i64=sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
            .fetch_one(&pg.pool).await.unwrap();
        let material=AuthoredSourceImportV1 {
            scope:schema_scope.clone(),
            origin:AuthoredSourceOriginV1::SuppliedDocument,origin_reference:"Table A specification".into(),
            permission:DeclaredMaterialPermissionV1::InternalResearch,observed_at_utc_seconds:now as u64,
            text:"Table A is made of oak.".into(),
        };
        let section=material.section(0).unwrap();
        let candidate=KnowledgeCandidateCommitV1 {
            expected_revision:0,revision:1,dictionary_revision:2,
            claim:KnowledgeClaimV1 {
                claim_key:"table-a-material".into(),scope:schema_scope.clone(),schema_key:"warranty".into(),
                schema_revision:4,subject:EntityRefV1 {entity_key:"a".into(),entity_type:"table".into()},
                predicate_key:"material".into(),value:KnowledgeValueV1::Text {value:"oak".into()},
                applicability:FactApplicabilityV1::Global,validity:ClaimValidityV1::Timeless,
                evidence:ClaimEvidenceV1 {source:section.source,section_content_hash:material.summary().content_hash,
                    quote:material.text.clone(),byte_start:0,byte_end:material.text.len()},
            },
        };
        let mut bad_quote=candidate.clone();bad_quote.claim.evidence.quote="forged".into();
        let mut bad_subject=candidate.clone();bad_subject.claim.subject.entity_key="missing".into();
        let mut bad_source=candidate.clone();bad_source.claim.evidence.source.snapshot_ref="missing".into();
        let mut bad_dictionary=candidate.clone();bad_dictionary.dictionary_revision=999;
        let mut next=candidate.clone();next.expected_revision=1;next.revision=2;
        next.claim.validity=ClaimValidityV1::Unknown;
        let candidate_read=|version| serde_json::to_vec(&KnowledgeCandidateReadV1 {
            scope:schema_scope.clone(),claim_key:candidate.claim.claim_key.clone(),version,
        }).unwrap();
        let mut supplemental=material.clone();
        supplemental.origin_reference="Independent material certificate".into();
        supplemental.text="Oak certificate, batch A.".into();
        let supplemental_section=supplemental.section(0).unwrap();
        let citation=ExpertEvidenceV1 {
            evidence:ClaimEvidenceV1 {source:supplemental_section.source,
                section_content_hash:supplemental.summary().content_hash,
                quote:supplemental.text.clone(),byte_start:0,byte_end:supplemental.text.len()},
            relation:ExpertEvidenceRelationV1::Supports,
        };
        let first_decision=CandidateExpertDecisionV1 {
            scope:schema_scope.clone(),claim_key:candidate.claim.claim_key.clone(),candidate_revision:1,
            expected_decision_revision:0,decision_revision:1,conclusion:ExpertConclusionV1::Confirm,
            reason:"Exact material supports the candidate; applicability still needs admissibility checks".into(),
            additional_evidence:vec![citation],
        };
        let mut missing_evidence=first_decision.clone();
        missing_evidence.additional_evidence[0].evidence.source.snapshot_ref="missing".into();
        let mut forged_evidence=first_decision.clone();
        forged_evidence.additional_evidence[0].evidence.section_content_hash="0".repeat(64);
        let mut second_decision=first_decision.clone();
        second_decision.candidate_revision=2;
        second_decision.conclusion=ExpertConclusionV1::NeedsResearch;
        second_decision.reason="Unknown validity requires more research".into();
        let mut resolved=second_decision.clone();
        resolved.expected_decision_revision=1;resolved.decision_revision=2;
        resolved.conclusion=ExpertConclusionV1::Reject;
        resolved.reason="Validity could not be established; do not promote".into();
        let expert_query=|view,after,limit| serde_json::to_vec(&ExpertDecisionQueryV1 {
            scope:schema_scope.clone(),claim_key:Some(candidate.claim.claim_key.clone()),
            view,after,limit,
        }).unwrap();
        let cursor=ExpertDecisionCursorV1 {claim_key:candidate.claim.claim_key.clone(),
            candidate_revision:1,decision_revision:1};
        let admission=|candidate_revision,decision_revision| serde_json::to_vec(&KnowledgeAdmissibilityRequestV1 {
            scope:schema_scope.clone(),claim_key:candidate.claim.claim_key.clone(),
            candidate_revision,decision_revision,
        }).unwrap();
        let policy=SourcePolicyCommitV1 {
            expected_revision:0,policy:SourcePolicyV1 {
                scope:schema_scope.clone(),source:PolicySourceV1::Authored {key:material.source_key()},
                revision:1,status:SourcePolicyStatusV1::Enabled,
                authority:FactSourcePolicyV1 {authority_class:FactAuthorityClassV1::OfficialPublisher,
                    trust_level:3,independence_group_key:Some("manufacturer".into())},
                freshness_ttl_days:30,reason:"Dated manufacturer specification".into(),
            },
        };
        let mut withdrawn=policy.clone();withdrawn.expected_revision=1;withdrawn.policy.revision=2;
        withdrawn.policy.status=SourcePolicyStatusV1::Withdrawn;
        let verified=VerifiedKnowledgeCommitV1 {
            scope:schema_scope.clone(),claim_key:candidate.claim.claim_key.clone(),
            expected_revision:0,revision:1,change:VerifiedKnowledgeChangeV1::Confirm {
                candidate_revision:1,decision_revision:1,source_policy_revision:1,
            },reason:"Record the supported material".into(),
        };
        let mut wrong_policy=verified.clone();
        wrong_policy.change=VerifiedKnowledgeChangeV1::Confirm {
            candidate_revision:1,decision_revision:1,source_policy_revision:2,
        };
        // A structurally valid but competing judgment must not silently win.
        let mut rival=candidate.clone();rival.claim.claim_key="table-a-material-rival".into();
        rival.claim.value=KnowledgeValueV1::Text {value:"pine".into()};
        let mut rival_decision=first_decision.clone();rival_decision.claim_key=rival.claim.claim_key.clone();
        let mut rival_commit=verified.clone();rival_commit.claim_key=rival.claim.claim_key.clone();
        let mut replacement=verified.clone();replacement.expected_revision=1;replacement.revision=2;
        replacement.reason="Reconfirm the same supported revision".into();
        let mut revoke=replacement.clone();revoke.expected_revision=2;revoke.revision=3;
        revoke.change=VerifiedKnowledgeChangeV1::Revoke;
        revoke.reason="Source withdrawn; no longer assert the material".into();
        use truth_domain::verified_knowledge_read::{VerifiedKnowledgeReadV1,VerifiedKnowledgeReadResultV1,
            VerifiedKnowledgeSelectionV1,VerifiedKnowledgeUseV1,VerifiedKnowledgeSearchV1,
            VerifiedKnowledgeSearchSelectionV1,VerifiedKnowledgeSearchPageV1};
        let verified_read=|selection| serde_json::to_vec(&VerifiedKnowledgeReadV1 {
            scope:schema_scope.clone(),claim_key:candidate.claim.claim_key.clone(),selection,
        }).unwrap();
        let search=VerifiedKnowledgeSearchV1 {
            scope:schema_scope.clone(),schema_key:Some(candidate.claim.schema_key.clone()),
            subject:Some(candidate.claim.subject.clone()),predicate_key:Some(candidate.claim.predicate_key.clone()),
            selection:VerifiedKnowledgeSearchSelectionV1::Current,after_claim_key:None,limit:1,
        };
        let mut wrong_subject=search.clone();wrong_subject.subject.as_mut().unwrap().entity_key="missing".into();
        let mut after=search.clone();after.after_claim_key=Some(candidate.claim.claim_key.clone());
        let search_bytes=serde_json::to_vec(&search).unwrap();
        use truth_domain::research_questions::{ResearchQuestionCommitV1,ResearchQuestionCommitResultV1,
            ResearchQuestionStateV1,ResearchQuestionQueryV1,ResearchQuestionViewV1,ResearchQuestionPageV1,
            ResearchQuestionCursorV1};
        let question=ResearchQuestionCommitV1 {
            scope:schema_scope.clone(),question_key:"material-origin".into(),
            expected_revision:0,revision:1,question:"Which certificate establishes the material origin?".into(),
            state:ResearchQuestionStateV1::Open,reason:"No candidate needed to research this question".into(),
        };
        let mut duplicate=question.clone();duplicate.question_key="material-origin-copy".into();
        let mut resolved_question=question.clone();resolved_question.expected_revision=1;resolved_question.revision=2;
        resolved_question.state=ResearchQuestionStateV1::Resolved;
        resolved_question.reason="Manufacturer documentation answers the question".into();
        let mut reopened=resolved_question.clone();reopened.expected_revision=2;reopened.revision=3;
        reopened.state=ResearchQuestionStateV1::Open;reopened.reason="New evidence requires a second look".into();
        let question_query=|view,after,limit| serde_json::to_vec(&ResearchQuestionQueryV1 {
            scope:schema_scope.clone(),question_key:None,view,after,limit,
        }).unwrap();
        use truth_domain::source_fragment_decisions::{SourceFragmentDecisionV1,SourceFragmentDecisionResultV1,
            SourceFragmentDecisionReadV1,SourceFragmentDecisionReadResultV1};
        let fragment=SourceFragmentDecisionV1 {
            scope:schema_scope.clone(),decision_key:"specification-fragment".into(),expected_revision:0,revision:1,
            evidence:candidate.claim.evidence.clone(),conclusion:ExpertConclusionV1::Confirm,
            reason:"This exact source fragment is useful for material research".into(),
        };
        let mut fragment_forged=fragment.clone();fragment_forged.evidence.section_content_hash="0".repeat(64);
        let mut fragment_missing=fragment.clone();fragment_missing.evidence.source.snapshot_ref="missing".into();
        let mut fragment_next=fragment.clone();fragment_next.expected_revision=1;fragment_next.revision=2;
        fragment_next.conclusion=ExpertConclusionV1::NeedsResearch;
        fragment_next.reason="Check whether the documentation remains applicable".into();
        let fragment_read=|version| serde_json::to_vec(&SourceFragmentDecisionReadV1 {
            scope:schema_scope.clone(),decision_key:fragment.decision_key.clone(),version,
        }).unwrap();
        // DBA-only editorial fixture: the graph producer must read actual
        // persisted CMS revisions, not a caller-authored graph or fake receipt.
        for (page,path,kind) in [
            ("ci-topic-root","/en-gb/furniture-shop/warranty/","hub_page"),
            ("ci-topic-care","/en-gb/furniture-shop/warranty/care/","detail_page"),
        ] {
            // Each physical acceptance runner owns its own fixture. Do not
            // depend on the independent Workspace/Delivery route blueprint.
            let blueprint=format!("{page}-graph-blueprint");
            sqlx::query("INSERT INTO site.page_blueprints (blueprint_key,page_type_key,dominant_intent)
                VALUES ($1,$2,'informational')")
                .bind(&blueprint).bind(kind).execute(&pg.pool).await.unwrap();
            let brief=format!("{page}-graph-brief");
            let draft=format!("{page}-graph-draft");
            let revision=format!("{page}-graph-revision");
            sqlx::query("INSERT INTO site.page_briefs (page_brief_key,page_node_key,blueprint_key,title)
                VALUES ($1,$2,$3,'Graph editorial fixture')")
                .bind(&brief).bind(page).bind(&blueprint).execute(&pg.pool).await.unwrap();
            sqlx::query("INSERT INTO site.page_drafts (page_draft_key,page_node_key,page_brief_key,draft_revision,body_markdown,truth_snapshot_ref)
                VALUES ($1,$2,$3,1,'Graph editorial fixture','ci-graph-fixture')")
                .bind(&draft).bind(page).bind(&brief).execute(&pg.pool).await.unwrap();
            sqlx::query("INSERT INTO site.cms_page_revisions (revision_id,page_node_key,page_draft_key,page_brief_key,title,h1,blueprint_key,revision_status)
                VALUES ($1,$2,$3,$4,'Graph editorial fixture','Graph editorial fixture',$5,'approved')")
                .bind(&revision).bind(page).bind(&draft).bind(&brief).bind(&blueprint)
                .execute(&pg.pool).await.unwrap();
            sqlx::query("INSERT INTO site.cms_pages (page_node_key,scope_signature,canonical_url_path,locale_code,page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status)
                VALUES ($1,$2,$3,'en-gb',$4,'informational',$5,$6,'approved')")
                .bind(page).bind(&topic_signature).bind(path).bind(kind)
                .bind(format!("{page}-graph-document")).bind(&revision)
                .execute(&pg.pool).await.unwrap();
        }
        let inventory_bytes=serde_json::to_vec(&PreparePageInventoryV1 {scope:schema_scope.clone()}).unwrap();
        let mut foreign_inventory=PreparePageInventoryV1 {scope:schema_scope.clone()};
        foreign_inventory.scope.site_key="foreign-shop".into();
        let mut inventory_first:Option<GraphSnapshotV1>=None;
        let graph_query=PrepareKnowledgeGraphV1 {scope:schema_scope.clone()};
        let graph_bytes=serde_json::to_vec(&graph_query).unwrap();
        let mut foreign_graph=graph_query.clone();
        foreign_graph.scope.topic_key="unowned-topic".into();
        let window=Window{scope:schema_scope.clone(),edition:None,snapshot:None,offset:0,limit:1};
        let edition=Edition{market:Some("ch".into()),language:Some("de".into())};
        let other_edition=Edition{market:Some("us".into()),language:Some("en".into())};
        // A legacy schema at v4, dictionary at v2 and withdrawn policy
        // at v2 already exist under these exact topic and source keys.
        let local_schema=|ed:&Edition| serde_json::to_vec(&SaveSchemaRequest{
            edition:Some(ed.clone()),
            request:KnowledgeSchemaCommitRequestV1{expected_revision:0,schema:schema_v1.clone()},
        }).unwrap();
        let local_dict=|ed:&Edition,label:&str| serde_json::to_vec(&SaveDictionaryRequest{
            edition:Some(ed.clone()),request:EntityDictionaryCommitRequestV1{
                expected_revision:0,dictionary:EntityDictionaryV1{
                    scope:schema_scope.clone(),schema_key:"warranty".into(),schema_revision:1,revision:1,
                    entities:vec![AuthoredEntityV1{
                        identity:candidate.claim.subject.clone(),label:label.into(),aliases:vec![],
                    }],relations:vec![],
                },
            },
        }).unwrap();
        let local_policy=|ed:&Edition,ttl:u32| {
            let mut request=policy.clone();
            request.policy.freshness_ttl_days=ttl;
            serde_json::to_vec(&SavePolicyRequest{edition:Some(ed.clone()),request}).unwrap()
        };
        let mut local_candidate=candidate.clone();
        // Same claim and revision as the unlabelled candidate.
        local_candidate.claim.schema_revision=1;local_candidate.dictionary_revision=1;
        let mut cross_market_candidate=local_candidate.clone();
        cross_market_candidate.claim.value=KnowledgeValueV1::Text {value:"pine".into()};
        let mut local_decision=first_decision.clone();
        local_decision.claim_key=local_candidate.claim.claim_key.clone();
        local_decision.additional_evidence.clear();
        let mut local_verified=verified.clone();
        local_verified.claim_key=local_candidate.claim.claim_key.clone();
        let review_query=ScopedKnowledgeQuery{
            window:Window{edition:Some(edition.clone()),limit:1,..window.clone()},
            claim_key:None,subject:None,predicate_key:None,as_of_utc_seconds:None,include_history:false,
            review:Some(truth_domain::knowledge_review::WindowReview{
                schema_key:"warranty".into(),schema_revision:1,pair_offset:0,
                policy:Some(truth_domain::knowledge_review::WindowPolicy{
                    policy_key:"table-spec".into(),policy_revision:1,claim_key:Some(local_candidate.claim.claim_key.clone()),
                    as_of:truth_domain::knowledge_model::CalendarDateV1{year:2026,month:12,day:1},
                    requirements:vec![truth_domain::knowledge_operations::CoverageRequirementV1{
                        requirement_key:"table-material".into(),subject:local_candidate.claim.subject.clone(),
                        predicate_key:"material".into(),applicability:FactApplicabilityV1::Global,
                        expectation:truth_domain::knowledge_operations::CoverageExpectationV1::Required,
                    }],observed_gaps:Default::default(),
                }),
            }),
        };
        let mut reviewed=None;
        let local_search=|ed:&Edition|serde_json::to_vec(&ScopedKnowledgeQuery{review:None,
            window:Window{edition:Some(ed.clone()),..window.clone()},
            claim_key:Some(local_verified.claim_key.clone()),subject:None,predicate_key:None,
            as_of_utc_seconds:None,include_history:false,
        }).unwrap();
        let mut saved:Option<SnapshotRef>=None;
        let mut linked=question.clone();
        linked.question_key="check-width".into();linked.question="Is the cited width still valid?".into();
        let task=SaveQuestionRequest{edition:Some(edition.clone()),request:linked,subject:ReviewSubject::Candidate{
            claim_key:candidate.claim.claim_key.clone(),revision:1}};
        let mut cross_edition=task.clone();
        cross_edition.edition=Some(other_edition.clone());
        cross_edition.request.revision=2;cross_edition.request.expected_revision=1;
        let mut closed=task.clone();closed.request.revision=2;closed.request.expected_revision=1;
        closed.request.state=ResearchQuestionStateV1::Resolved;closed.request.reason="No public claim needed".into();
        let history=ScopedKnowledgeQuery{review:None,window:Window{limit:3,..window.clone()},claim_key:Some(candidate.claim.claim_key.clone()),
            subject:None,predicate_key:None,as_of_utc_seconds:None,include_history:true};
        let query=ReviewTaskQuery{window:window.clone(),question_key:None,open_only:true,include_history:false};
        let mut graph_first:Option<GraphSnapshotV1>=None;
        let mut graph_final:Option<GraphSnapshotV1>=None;
        let mut graph_with_editions:Option<GraphSnapshotV1>=None;
        let mut topic_graph:Option<GraphSnapshotV1>=None;
        let mut site_graph:Option<GraphSnapshotV1>=None;
        let mut site_graph_v2:Option<GraphSnapshotV1>=None;
        let site_query=PrepareSiteGraphV1 {scope:projection_contracts::graph::SiteGraphScopeV1 {
            tenant_id:tenant.into(),site_key:"furniture-shop".into(),
        }};
        let site_bytes=serde_json::to_vec(&site_query).unwrap();
        for (case,contract,bytes) in [
            ("knowledge_owner_invalid_wire",CommitResearchQuestion::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",QueryResearchQuestions::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",RecordSourceFragmentDecision::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ReadSourceFragmentDecision::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",CommitKnowledgeCandidate::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ReadKnowledgeCandidate::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",RecordCandidateExpertDecision::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",QueryExpertDecisions::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",AssessKnowledgeAdmissibility::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",CommitVerifiedKnowledge::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",ReadVerifiedKnowledge::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",SearchVerifiedKnowledge::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",PrepareKnowledgeGraph::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",PreparePageInventory::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",PrepareTopicGraph::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",PrepareSiteGraph::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",CompareGraphRevisions::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",PrepareSiteGraphV2::contract(),b"{}".to_vec()),
            ("knowledge_owner_invalid_wire",CompareGraphRevisionsV2::contract(),b"{}".to_vec()),
            ("inventory_first",PreparePageInventory::contract(),inventory_bytes.clone()),
            ("inventory_foreign",PreparePageInventory::contract(),serde_json::to_vec(&foreign_inventory).unwrap()),
            ("graph_empty",PrepareKnowledgeGraph::contract(),graph_bytes.clone()),
            ("graph_foreign",PrepareKnowledgeGraph::contract(),serde_json::to_vec(&foreign_graph).unwrap()),
            ("fragment_empty",ReadSourceFragmentDecision::contract(),fragment_read(KnowledgeSchemaVersionV1::Current)),
            ("question_empty",QueryResearchQuestions::contract(),question_query(ResearchQuestionViewV1::CurrentOpen,None,16)),
            ("question_open",CommitResearchQuestion::contract(),serde_json::to_vec(&question).unwrap()),
            ("question_duplicate",CommitResearchQuestion::contract(),serde_json::to_vec(&duplicate).unwrap()),
            ("question_current",QueryResearchQuestions::contract(),question_query(ResearchQuestionViewV1::CurrentOpen,None,16)),
            ("question_resolve",CommitResearchQuestion::contract(),serde_json::to_vec(&resolved_question).unwrap()),
            ("question_closed",QueryResearchQuestions::contract(),question_query(ResearchQuestionViewV1::CurrentOpen,None,16)),
            ("question_reopen",CommitResearchQuestion::contract(),serde_json::to_vec(&reopened).unwrap()),
            ("question_history",QueryResearchQuestions::contract(),question_query(ResearchQuestionViewV1::History,None,1)),
            ("question_history_next",QueryResearchQuestions::contract(),question_query(ResearchQuestionViewV1::History,
                Some(ResearchQuestionCursorV1 {question_key:question.question_key.clone(),revision:1}),16)),
            ("question_reopened",QueryResearchQuestions::contract(),question_query(ResearchQuestionViewV1::CurrentOpen,None,16)),
            ("question_stale",CommitResearchQuestion::contract(),serde_json::to_vec(&resolved_question).unwrap()),
            ("search_empty",SearchVerifiedKnowledge::contract(),search_bytes.clone()),
            ("verified_missing",ReadVerifiedKnowledge::contract(),verified_read(VerifiedKnowledgeSelectionV1::Current)),
            ("admission_missing",AssessKnowledgeAdmissibility::contract(),admission(1,1)),
            ("missing",ReadKnowledgeCandidate::contract(),candidate_read(KnowledgeSchemaVersionV1::Current)),
            ("import",ImportAuthoredSource::contract(),serde_json::to_vec(&material).unwrap()),
            ("supplemental_import",ImportAuthoredSource::contract(),serde_json::to_vec(&supplemental).unwrap()),
            ("fragment_missing",RecordSourceFragmentDecision::contract(),serde_json::to_vec(&fragment_missing).unwrap()),
            ("fragment_forged",RecordSourceFragmentDecision::contract(),serde_json::to_vec(&fragment_forged).unwrap()),
            ("fragment_first",RecordSourceFragmentDecision::contract(),serde_json::to_vec(&fragment).unwrap()),
            ("fragment_next",RecordSourceFragmentDecision::contract(),serde_json::to_vec(&fragment_next).unwrap()),
            ("fragment_current",ReadSourceFragmentDecision::contract(),fragment_read(KnowledgeSchemaVersionV1::Current)),
            ("fragment_exact",ReadSourceFragmentDecision::contract(),fragment_read(KnowledgeSchemaVersionV1::Exact {revision:1})),
            ("fragment_stale",RecordSourceFragmentDecision::contract(),serde_json::to_vec(&fragment).unwrap()),
            ("bad_quote",CommitKnowledgeCandidate::contract(),serde_json::to_vec(&bad_quote).unwrap()),
            ("bad_subject",CommitKnowledgeCandidate::contract(),serde_json::to_vec(&bad_subject).unwrap()),
            ("bad_source",CommitKnowledgeCandidate::contract(),serde_json::to_vec(&bad_source).unwrap()),
            ("bad_dictionary",CommitKnowledgeCandidate::contract(),serde_json::to_vec(&bad_dictionary).unwrap()),
            ("commit",CommitKnowledgeCandidate::contract(),serde_json::to_vec(&candidate).unwrap()),
            ("admission_no_decision",AssessKnowledgeAdmissibility::contract(),admission(1,1)),
            ("expert_missing_evidence",RecordCandidateExpertDecision::contract(),serde_json::to_vec(&missing_evidence).unwrap()),
            ("expert_forged_evidence",RecordCandidateExpertDecision::contract(),serde_json::to_vec(&forged_evidence).unwrap()),
            ("expert",RecordCandidateExpertDecision::contract(),serde_json::to_vec(&first_decision).unwrap()),
            ("admission_no_policy",AssessKnowledgeAdmissibility::contract(),admission(1,1)),
            ("admission_policy",CommitSourcePolicy::contract(),serde_json::to_vec(&policy).unwrap()),
            ("verified_wrong_policy",CommitVerifiedKnowledge::contract(),serde_json::to_vec(&wrong_policy).unwrap()),
            ("verified_first",CommitVerifiedKnowledge::contract(),serde_json::to_vec(&verified).unwrap()),
            ("graph_first",PrepareKnowledgeGraph::contract(),graph_bytes.clone()),
            ("verified_current",ReadVerifiedKnowledge::contract(),verified_read(VerifiedKnowledgeSelectionV1::Current)),
            ("search_current",SearchVerifiedKnowledge::contract(),search_bytes.clone()),
            ("search_wrong_subject",SearchVerifiedKnowledge::contract(),serde_json::to_vec(&wrong_subject).unwrap()),
            ("search_after",SearchVerifiedKnowledge::contract(),serde_json::to_vec(&after).unwrap()),
            ("search_as_of",SearchVerifiedKnowledge::contract(),search_bytes.clone()),
            ("rival_candidate",CommitKnowledgeCandidate::contract(),serde_json::to_vec(&rival).unwrap()),
            ("rival_expert",RecordCandidateExpertDecision::contract(),serde_json::to_vec(&rival_decision).unwrap()),
            ("verified_rival",CommitVerifiedKnowledge::contract(),serde_json::to_vec(&rival_commit).unwrap()),
            ("admission_eligible",AssessKnowledgeAdmissibility::contract(),admission(1,1)),
            ("verified_replace",CommitVerifiedKnowledge::contract(),serde_json::to_vec(&replacement).unwrap()),
            ("verified_exact",ReadVerifiedKnowledge::contract(),verified_read(VerifiedKnowledgeSelectionV1::Exact {revision:1})),
            ("closed_first",QueryExpertDecisions::contract(),expert_query(ExpertDecisionViewV1::CurrentUnresolved,None,16)),
            ("next",CommitKnowledgeCandidate::contract(),serde_json::to_vec(&next).unwrap()),
            ("admission_stale",AssessKnowledgeAdmissibility::contract(),admission(1,1)),
            ("stale_expert",RecordCandidateExpertDecision::contract(),serde_json::to_vec(&first_decision).unwrap()),
            ("research",RecordCandidateExpertDecision::contract(),serde_json::to_vec(&second_decision).unwrap()),
            ("unresolved",QueryExpertDecisions::contract(),expert_query(ExpertDecisionViewV1::CurrentUnresolved,None,16)),
            ("history_first",QueryExpertDecisions::contract(),expert_query(ExpertDecisionViewV1::History,None,1)),
            ("history_next",QueryExpertDecisions::contract(),expert_query(ExpertDecisionViewV1::History,Some(cursor.clone()),1)),
            ("resolve",RecordCandidateExpertDecision::contract(),serde_json::to_vec(&resolved).unwrap()),
            ("closed_second",QueryExpertDecisions::contract(),expert_query(ExpertDecisionViewV1::CurrentUnresolved,None,16)),
            ("history_all",QueryExpertDecisions::contract(),expert_query(ExpertDecisionViewV1::History,None,16)),
            ("admission_withdraw",CommitSourcePolicy::contract(),serde_json::to_vec(&withdrawn).unwrap()),
            ("admission_held",AssessKnowledgeAdmissibility::contract(),admission(2,2)),
            ("verified_held_current",ReadVerifiedKnowledge::contract(),verified_read(VerifiedKnowledgeSelectionV1::Current)),
            ("search_held",SearchVerifiedKnowledge::contract(),search_bytes.clone()),
            ("verified_revoke",CommitVerifiedKnowledge::contract(),serde_json::to_vec(&revoke).unwrap()),
            ("graph_revoked",PrepareKnowledgeGraph::contract(),graph_bytes.clone()),
            ("graph_repeat",PrepareKnowledgeGraph::contract(),graph_bytes.clone()),
            ("graph_delta",CompareGraphRevisions::contract(),Vec::new()),
            ("graph_identical",CompareGraphRevisions::contract(),Vec::new()),
            ("graph_forged_manifest",CompareGraphRevisions::contract(),Vec::new()),
            ("inventory_repeat",PreparePageInventory::contract(),inventory_bytes.clone()),
            ("topic_graph",PrepareTopicGraph::contract(),inventory_bytes.clone()),
            ("topic_graph_repeat",PrepareTopicGraph::contract(),inventory_bytes.clone()),
            ("topic_graph_foreign",PrepareTopicGraph::contract(),serde_json::to_vec(&foreign_inventory).unwrap()),
            ("site_graph",PrepareSiteGraph::contract(),site_bytes.clone()),
            ("site_graph_repeat",PrepareSiteGraph::contract(),site_bytes.clone()),
            ("site_graph_v2",PrepareSiteGraphV2::contract(),site_bytes.clone()),
            ("site_graph_v2_repeat",PrepareSiteGraphV2::contract(),site_bytes.clone()),
            ("graph_delta_v2_old_receipts",CompareGraphRevisionsV2::contract(),Vec::new()),
            ("graph_delta_v2_identical",CompareGraphRevisionsV2::contract(),Vec::new()),
            ("graph_delta_v2_mixed",CompareGraphRevisionsV2::contract(),Vec::new()),
            ("verified_revoked",ReadVerifiedKnowledge::contract(),verified_read(VerifiedKnowledgeSelectionV1::Current)),
            ("search_revoked",SearchVerifiedKnowledge::contract(),search_bytes.clone()),
            ("verified_old_after_revoke",ReadVerifiedKnowledge::contract(),verified_read(VerifiedKnowledgeSelectionV1::Exact {revision:2})),
            ("verified_before_history",ReadVerifiedKnowledge::contract(),verified_read(VerifiedKnowledgeSelectionV1::AsOf {utc_seconds:1})),
            ("verified_as_of",ReadVerifiedKnowledge::contract(),verified_read(VerifiedKnowledgeSelectionV1::AsOf {utc_seconds:1})),
            ("conflict",CommitKnowledgeCandidate::contract(),serde_json::to_vec(&candidate).unwrap()),
            ("exact",ReadKnowledgeCandidate::contract(),candidate_read(KnowledgeSchemaVersionV1::Exact {revision:1})),
            ("current",ReadKnowledgeCandidate::contract(),candidate_read(KnowledgeSchemaVersionV1::Current)),
            ("missing_revision",ReadKnowledgeCandidate::contract(),candidate_read(KnowledgeSchemaVersionV1::Exact {revision:3})),
            ("edition_saved",SaveQuestion::contract(),serde_json::to_vec(&task).unwrap()),
            ("edition_first",BrowseQuestions::contract(),serde_json::to_vec(&query).unwrap()),
            ("edition_wrong_revision",SaveQuestion::contract(),serde_json::to_vec(&cross_edition).unwrap()),
            ("edition_closed",SaveQuestion::contract(),serde_json::to_vec(&closed).unwrap()),
            ("edition_second",BrowseQuestions::contract(),Vec::new()),
            ("edition_fresh",BrowseQuestions::contract(),serde_json::to_vec(&query).unwrap()),
            ("edition_other_market",BrowseQuestions::contract(),serde_json::to_vec(&ReviewTaskQuery{
                window:Window{edition:Some(Edition{market:Some("us".into()),language:Some("en".into())}),..window.clone()},
                question_key:None,open_only:true,include_history:false}).unwrap()),
            ("edition_expired",BrowseQuestions::contract(),Vec::new()),
            ("edition_history",BrowseKnowledge::contract(),serde_json::to_vec(&history).unwrap()),
            ("edition_evidence",BrowseEvidence::contract(),serde_json::to_vec(&SourceEvidenceQuery{
                window:window.clone(),source_key:Some(candidate.claim.evidence.source.source_key.clone()),
                snapshot_ref:Some(candidate.claim.evidence.source.snapshot_ref.clone())}).unwrap()),
            ("edition_import_shared",ImportMaterial::contract(),serde_json::to_vec(&ImportMaterialRequest{
                edition:None,request:Material::Text(material.clone())}).unwrap()),
            ("edition_import_ch",ImportMaterial::contract(),serde_json::to_vec(&ImportMaterialRequest{
                edition:Some(edition.clone()),request:Material::Text(material.clone())}).unwrap()),
            ("edition_import_us",ImportMaterial::contract(),serde_json::to_vec(&ImportMaterialRequest{
                edition:Some(other_edition.clone()),request:Material::Text(material.clone())}).unwrap()),
            ("edition_read_ch",BrowseEvidence::contract(),serde_json::to_vec(&SourceEvidenceQuery{
                window:Window{edition:Some(edition.clone()),..window.clone()},
                source_key:Some(candidate.claim.evidence.source.source_key.clone()),
                snapshot_ref:Some(candidate.claim.evidence.source.snapshot_ref.clone())}).unwrap()),
            ("edition_read_us",BrowseEvidence::contract(),serde_json::to_vec(&SourceEvidenceQuery{
                window:Window{edition:Some(other_edition.clone()),..window.clone()},
                source_key:Some(candidate.claim.evidence.source.source_key.clone()),
                snapshot_ref:Some(candidate.claim.evidence.source.snapshot_ref.clone())}).unwrap()),
            ("edition_read_all",BrowseEvidence::contract(),serde_json::to_vec(&SourceEvidenceQuery{
                window:Window{limit:3,..window.clone()},
                source_key:Some(candidate.claim.evidence.source.source_key.clone()),
                snapshot_ref:Some(candidate.claim.evidence.source.snapshot_ref.clone())}).unwrap()),
            ("edition_policy_ch",SavePolicy::contract(),local_policy(&edition,30)),
            ("edition_policy_us",SavePolicy::contract(),local_policy(&other_edition,90)),
            ("edition_policy_stale",SavePolicy::contract(),local_policy(&edition,30)),
            ("edition_schema_ch",SaveSchema::contract(),local_schema(&edition)),
            ("edition_schema_us",SaveSchema::contract(),local_schema(&other_edition)),
            ("edition_dict_ch",SaveDictionary::contract(),local_dict(&edition,"Tisch A")),
            ("edition_dict_us",SaveDictionary::contract(),local_dict(&other_edition,"Table A")),
            ("edition_candidate",SaveCandidate::contract(),serde_json::to_vec(&SaveCandidateRequest{
                edition:Some(edition.clone()),request:local_candidate.clone()}).unwrap()),
            ("edition_expert",SaveExpertDecision::contract(),serde_json::to_vec(&SaveExpertDecisionRequest{
                edition:edition.clone(),request:local_decision.clone()}).unwrap()),
            ("edition_confirm",SaveVerified::contract(),serde_json::to_vec(&SaveVerifiedRequest{
                edition:Some(edition.clone()),request:local_verified.clone()}).unwrap()),
            ("edition_fact_ch",BrowseKnowledge::contract(),local_search(&edition)),
            ("edition_review",BrowseKnowledge::contract(),serde_json::to_vec(&review_query).unwrap()),
            ("edition_resume",BrowseKnowledge::contract(),vec![]),
            ("graph_editions",PrepareKnowledgeGraph::contract(),graph_bytes.clone()),
            ("edition_competing_candidate",SaveCandidate::contract(),serde_json::to_vec(&SaveCandidateRequest{
                edition:Some(other_edition.clone()),request:cross_market_candidate.clone()}).unwrap()),
            ("edition_competing_expert",SaveExpertDecision::contract(),serde_json::to_vec(&SaveExpertDecisionRequest{
                edition:other_edition.clone(),request:local_decision.clone()}).unwrap()),
            ("edition_competing_confirm",SaveVerified::contract(),serde_json::to_vec(&SaveVerifiedRequest{
                edition:Some(other_edition.clone()),request:local_verified.clone()}).unwrap()),
            ("edition_fact_us",BrowseKnowledge::contract(),local_search(&other_edition)),
        ] {
            let bytes=if case=="edition_resume" {
                let mut next=review_query.clone();next.window.snapshot=reviewed.clone();
                serde_json::to_vec(&next).unwrap()
            } else if case=="edition_second" {
                let mut next=query.clone();next.window.snapshot=saved.clone();next.window.offset=1;
                serde_json::to_vec(&next).unwrap()
            } else if case=="edition_expired" {
                let snapshot=saved.as_mut().unwrap();
                // Simulate elapsed retention on the disposable database, never sleep.
                let now:i64=sqlx::query_scalar("SELECT floor(extract(epoch FROM statement_timestamp()))::bigint")
                    .fetch_one(&pg.pool).await.unwrap();
                snapshot.expires_at=(now-1) as u64;
                sqlx::query("UPDATE pipeline.knowledge_windows_v2 SET assessed_at=$2-86400,
                    reference=jsonb_set(reference,'{expires_at}',to_jsonb($2::bigint)) WHERE id=$1")
                    .bind(snapshot.snapshot_id).bind(now-1).execute(&pg.pool).await.unwrap();
                let mut next=query.clone();next.window.snapshot=Some(snapshot.clone());
                serde_json::to_vec(&next).unwrap()
            } else if case=="knowledge_owner_invalid_wire" {bytes}
            else if contract.reference.id==CompareGraphRevisions::contract().reference.id {
                let v2_site_pair=matches!(case,"graph_delta_v2_identical"|"graph_delta_v2_mixed");
                let observed=if v2_site_pair {site_graph_v2.as_ref()} else {graph_final.as_ref()}.unwrap().projection.clone();
                let mut baseline=match case {
                    "graph_identical"|"graph_delta_v2_identical"=>observed.clone(),
                    "graph_delta_v2_mixed"=>site_graph.as_ref().unwrap().projection.clone(),
                    _=>graph_first.as_ref().unwrap().projection.clone(),
                };
                if case=="graph_forged_manifest" {baseline.content_hash="0".repeat(64);}
                serde_json::to_vec(&CompareGraphRevisionsV1(GraphRevisionPairV1 {baseline,observed})).unwrap()
            } else if case=="verified_as_of" {
                let timestamp:i64=sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
                    .fetch_one(&pg.pool).await.unwrap();
                verified_read(VerifiedKnowledgeSelectionV1::AsOf {utc_seconds:timestamp as u64})
            } else if case=="search_as_of" {
                let timestamp:i64=sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
                    .fetch_one(&pg.pool).await.unwrap();
                let mut historical=search.clone();
                historical.selection=VerifiedKnowledgeSearchSelectionV1::AsOf {utc_seconds:timestamp as u64};
                serde_json::to_vec(&historical).unwrap()
            } else {bytes};
            let run_id=Uuid::new_v4();
            let (run,_)=compile_unadmitted_inline_step_v1(&routes,tenant,&run_id.to_string(),
                &contract.reference,&bytes).unwrap();
            let start=serde_json::to_vec(&run).unwrap();
            assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
                .bind(run_id).bind(if contract.reference.id==PrepareSiteGraph::contract().reference.id
                    || matches!(case,"graph_delta_v2_identical"|"graph_delta_v2_mixed") {"site|furniture-shop"} else {topic.context_key()}).bind("ci-native-principal").bind(&start)
                .fetch_one(&policy_start_pg).await.unwrap());
            let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            let completed=timeout(Duration::from_secs(90),handle.get_result(WorkflowGetResultOptions::default()))
                .await.unwrap();
            if case=="knowledge_owner_invalid_wire" {
                assert!(completed.is_err());
                verify_knowledge_owner_refusal(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
                continue;
            }
            if case=="edition_policy_stale" || case=="edition_wrong_revision" || case=="conflict" || case=="stale_expert" || case=="question_stale" || case=="fragment_stale" || case=="expert_missing_evidence" || case=="expert_forged_evidence" || case=="graph_foreign" || case=="inventory_foreign" || case=="topic_graph_foreign" || case=="graph_forged_manifest" || case=="graph_delta_v2_mixed" {
                assert!(completed.is_err());
                if case=="graph_delta_v2_mixed" {
                    eprintln!("CI_STAGE4_GRAPH_COMPARE=PASS mixed_snapshot_models_refused");
                }
                continue;
            }
            let receipt:OperationDagReceiptV1=completed.unwrap_or_else(|error| panic!("native knowledge/graph case {case} failed: {error:?}")).to_value(&PayloadConverter::serde_json());
            if case.starts_with("edition_") {
                let payload=&receipt.artifacts[&"result".into()].payload;
                match case {
                    "edition_saved"|"edition_closed"=>{
                        let ResearchQuestionCommitResultV1::Recorded{record}=serde_json::from_slice(payload).unwrap()
                            else{panic!("new question revision expected")};
                        assert_eq!(record.commit,if case=="edition_saved"{task.request.clone()}else{closed.request.clone()});
                    }
                    "edition_policy_ch"|"edition_policy_us"=>{
                        let row:truth_domain::source_policy::SourcePolicyReceiptV1=serde_json::from_slice(payload).unwrap();
                        assert_eq!(row.recorded.policy.revision,1);
                        assert_eq!(row.recorded.policy.freshness_ttl_days,if case=="edition_policy_ch"{30}else{90});
                    }
                    "edition_schema_ch"|"edition_schema_us"=>{
                        let row:KnowledgeSchemaCommitReceiptV1=serde_json::from_slice(payload).unwrap();
                        assert_eq!(row.schema,schema_v1);
                        assert_eq!(row.previous_revision,0);
                    }
                    "edition_dict_ch"|"edition_dict_us"=>{
                        let row:EntityDictionaryCommitResultV1=serde_json::from_slice(payload).unwrap();
                        assert!(matches!(row,EntityDictionaryCommitResultV1::Committed{receipt} if receipt.revision==1));
                    }
                    "edition_competing_candidate"=>{
                        let row:KnowledgeCandidateCommitResultV1=serde_json::from_slice(payload).unwrap();
                        assert!(matches!(row,KnowledgeCandidateCommitResultV1::Committed{receipt}
                            if receipt.candidate==cross_market_candidate));
                    }
                    "edition_competing_expert"=>{
                        let row:RecordedCandidateExpertDecisionV1=serde_json::from_slice(payload).unwrap();
                        assert_eq!(row.decision,local_decision);
                    }
                    "edition_competing_confirm"=>{
                        let row:VerifiedKnowledgeCommitResultV1=serde_json::from_slice(payload).unwrap();
                        assert!(matches!(row,VerifiedKnowledgeCommitResultV1::Held{report,findings}
                            if report.basis_eligible() && findings.iter().any(|finding|
                                matches!(finding,VerifiedKnowledgeFindingV1::CompetingKnowledge{claim_key,candidate_revision:1,
                                    comparison:truth_domain::knowledge_model::ClaimComparisonV1::SingleValueConflict}
                                    if claim_key==&local_candidate.claim.claim_key))));
                    }
                    "edition_candidate"=>{
                        let row:KnowledgeCandidateCommitResultV1=serde_json::from_slice(payload).unwrap();
                        assert!(matches!(row,KnowledgeCandidateCommitResultV1::Committed{receipt}
                            if receipt.candidate==local_candidate));
                    }
                    "edition_expert"=>{
                        let row:RecordedCandidateExpertDecisionV1=serde_json::from_slice(payload).unwrap();
                        assert_eq!(row.decision,local_decision);
                    }
                    "edition_confirm"=>{
                        let row:VerifiedKnowledgeCommitResultV1=serde_json::from_slice(payload).unwrap();
                        assert!(matches!(row,VerifiedKnowledgeCommitResultV1::Committed{receipt}
                            if receipt.commit==local_verified && receipt.basis.is_some()));
                    }
                    "edition_review"|"edition_resume"=>{
                        let page:ClaimEvidencePage=serde_json::from_slice(payload).unwrap();
                        let report=page.review.unwrap();
                        assert!(page.rows.is_empty() && page.next_offset.is_none() && !page.expired);
                        assert_eq!(report.snapshot,page.snapshot);
                        assert_eq!(report.snapshot.count,1);
                        assert_eq!(report.edition,edition);
                        assert!(report.conflicts.comparison_complete);
                        assert_eq!((report.conflicts.conflicts,report.stale_count),(0,0));
                        let coverage=report.coverage.unwrap();
                        assert!(coverage.evaluation_complete && coverage.ready_for_admissibility_check);
                        assert_eq!(coverage.policy_key,"table-spec");
                        if case=="edition_review" {reviewed=Some(page.snapshot)}
                        else {assert_eq!(Some(page.snapshot),reviewed)}
                    }
                    "edition_fact_ch"|"edition_fact_us"=>{
                        let page:ClaimEvidencePage=serde_json::from_slice(payload).unwrap();
                        if case=="edition_fact_ch" {
                            assert_eq!(page.snapshot.count,1);
                            assert_eq!(page.rows[0].candidate.as_ref(),Some(&local_candidate));
                            assert_eq!(page.rows[0].edition.as_ref(),Some(&edition));
                            assert!(!page.rows[0].source_changed && !page.rows[0].policy_changed);
                        } else {
                            assert_eq!(page.snapshot.count,0);
                            assert!(page.rows.is_empty());
                        }
                    }
                    "edition_history"=>{
                        let page:ClaimEvidencePage=serde_json::from_slice(payload).unwrap();
                        assert_eq!(page.snapshot.count,3);assert_eq!(page.rows.len(),3);
                        assert_eq!(page.rows[0].candidate.as_ref().unwrap().claim.evidence,candidate.claim.evidence);
                        assert!(page.rows[0].decision.is_some());assert!(page.rows[2].candidate.is_none());
                    }
                    "edition_import_shared"|"edition_import_ch"|"edition_import_us"=>{
                        let row:truth_domain::authored_source::AuthoredSourceReceiptV1=serde_json::from_slice(payload).unwrap();
                        assert_eq!(row.source,material.summary());
                    }
                    "edition_evidence"|"edition_read_ch"|"edition_read_us"|"edition_read_all"=>{
                        let page:SourceEvidencePage=serde_json::from_slice(payload).unwrap();
                        assert_eq!(page.rows[0].source.reference.snapshot_ref,candidate.claim.evidence.source.snapshot_ref);
                        for row in &page.rows {
                            let policy_revision=row.source.assessment.policy.as_ref().map(|p|p.policy.revision);
                            assert_eq!(policy_revision,row.edition.is_none().then_some(withdrawn.policy.revision));
                        }
                        if case=="edition_read_all"{
                            assert_eq!(page.snapshot.count,3);assert_eq!(page.rows.len(),3);
                            assert!(page.rows.iter().any(|r|r.edition.is_none()));
                            assert!(page.rows.iter().any(|r|r.edition.as_ref()==Some(&edition)));
                            assert!(page.rows.iter().any(|r|r.edition.as_ref()==Some(&other_edition)));
                        }else{
                            assert_eq!(page.snapshot.count,1);assert_eq!(page.rows.len(),1);
                            let expected=match case{
                                "edition_read_ch"=>Some(&edition),
                                "edition_read_us"=>Some(&other_edition),
                                _=>None,
                            };
                            assert_eq!(page.rows[0].edition.as_ref(),expected);
                        }
                        assert!(page.rows.iter().all(|r|r.source.observation_count==1));
                    }
                    _=>{
                        let page:ReviewStatePage=serde_json::from_slice(payload).unwrap();
                        if case=="edition_expired" {
                            assert!(page.expired);assert!(page.rows.is_empty());assert!(page.next_offset.is_none());
                            assert_eq!(Some(&page.snapshot),saved.as_ref());
                            let retained:(i64,i64)=sqlx::query_as("SELECT
                                (SELECT count(*) FROM pipeline.knowledge_windows_v2 WHERE id=$1),
                                (SELECT count(*) FROM pipeline.knowledge_window_items_v2 WHERE id=$1)")
                                .bind(page.snapshot.snapshot_id).fetch_one(&pg.pool).await.unwrap();
                            assert_eq!(retained,(1,0));
                        }else if case=="edition_other_market"{
                            assert!(!page.expired);assert_eq!(page.snapshot.count,0);
                            assert!(page.rows.is_empty());assert!(page.next_offset.is_none());
                        }else{
                        assert!(!page.expired);assert_eq!(page.rows.len(),1);
                        if case=="edition_first"{
                            assert_eq!(page.snapshot.count,2);assert_eq!(page.next_offset,Some(1));
                            assert!(page.rows[0].superseded && page.rows[0].decision.is_some());
                            assert_eq!(page.rows[0].edition.as_ref(),Some(&edition));
                            saved=Some(page.snapshot);
                        }else if case=="edition_second"{
                            assert_eq!(Some(page.snapshot),saved);assert!(page.next_offset.is_none());
                        }else{assert_eq!(page.snapshot.count,1);}
                        }
                    }
                }
                eprintln!("KNOWLEDGE_WINDOW_PASS={case}");
            } else if contract.reference.id==CompareGraphRevisions::contract().reference.id {
                let payload=&receipt.artifacts[&"result".into()].payload;
                let delta:GraphRevisionComparisonV1=if contract.reference.revision==2 {
                    let report:projection_contracts::graph::stage4::GraphRevisionDiffV2=serde_json::from_slice(payload).unwrap();
                    assert_eq!(report.coverage,projection_contracts::graph::GraphCoverageV1::WholeRevision);
                    report.delta
                } else {
                    serde_json::from_slice(payload).unwrap()
                };
                let expected=if case=="graph_delta_v2_identical" {site_graph_v2.as_ref()} else {graph_final.as_ref()}.unwrap();
                assert_eq!(delta.revisions.observed,expected.projection);
                assert_eq!(delta.identical,matches!(case,"graph_identical"|"graph_delta_v2_identical"));
                // The knowledge-only corpus cannot invent page dependencies.
                assert!(delta.page_reviews.is_empty());
                if delta.identical {
                    assert!(delta.added_nodes.is_empty() && delta.removed_edges.is_empty());
                } else {
                    assert_eq!(delta.revisions.baseline,graph_first.as_ref().unwrap().projection);
                    assert!(delta.added_nodes.iter().any(|n|n.id.kind==GraphNodeKindV1::KnowledgeRevocation));
                    assert!(delta.added_edges.iter().any(|e|e.relation==GraphRelationV1::Revokes));
                }
                eprintln!("CI_GRAPH_REVISION_COMPARE=PASS case={case} native_temporal exact_receipts");
            } else if contract.reference.id==PrepareSiteGraph::contract().reference.id {
                let snapshot:GraphSnapshotV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                snapshot.validate(tenant).unwrap();
                assert_eq!(snapshot.projection.corpus,GraphCorpusV1::SiteRevision);
                assert_eq!(snapshot.projection.source.artifact_key,"site|furniture-shop");
                let topic_keys=snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Topic)
                    .map(|n|n.id.key.as_str()).collect::<BTreeSet<_>>();
                assert_eq!(topic_keys,BTreeSet::from(["materials","warranty"]));
                assert_eq!(snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Page).count(),2);
                assert_eq!(snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Knowledge).count(),2);
                assert!(!snapshot.nodes.iter().any(|n|n.id.key=="ci-foreign-nav-page"));
                match case {
                    "site_graph"=>site_graph=Some(snapshot),
                    "site_graph_repeat"=>assert_eq!(site_graph.as_ref(),Some(&snapshot)),
                    "site_graph_v2"=>{
                        assert!(snapshot.nodes.iter().any(|node|node.id.key==projection_contracts::graph::stage4::DEPENDENCY_SCHEMA_V2));
                        assert!(snapshot.nodes.iter().any(|node|projection_contracts::graph::stage4::is_route(&node.id)));
                        assert!(snapshot.edges.iter().any(|edge|edge.relation==GraphRelationV1::About && projection_contracts::graph::stage4::is_route(&edge.to)));
                        assert_ne!(site_graph.as_ref().unwrap().projection, snapshot.projection);
                        site_graph_v2=Some(snapshot);
                    }
                    "site_graph_v2_repeat"=>assert_eq!(site_graph_v2.as_ref(),Some(&snapshot)),
                    _=>panic!("unknown site graph case"),
                }
                eprintln!("CI_SITE_GRAPH=PASS case={case} native_temporal owned_topics exact_scope");
            } else if contract.reference==PrepareTopicGraph::contract().reference {
                let snapshot:GraphSnapshotV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                snapshot.validate(tenant).unwrap();
                assert_eq!(snapshot.projection.corpus,GraphCorpusV1::TopicGraph {
                    topic_key:schema_scope.topic_key.clone(),
                });
                assert_eq!(snapshot.projection.source.artifact_key,topic.context_key());
                assert_eq!(snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Page).count(),2);
                assert_eq!(snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Knowledge).count(),2);
                assert!(snapshot.edges.iter().any(|e|e.relation==GraphRelationV1::About
                    && e.from.kind==GraphNodeKindV1::Knowledge && e.to.kind==GraphNodeKindV1::Topic));
                assert!(!snapshot.nodes.iter().any(|n|n.id.key=="ci-foreign-nav-page"));
                match case {
                    "topic_graph"=>topic_graph=Some(snapshot),
                    "topic_graph_repeat"=>assert_eq!(topic_graph.as_ref(),Some(&snapshot)),
                    _=>panic!("unknown topic graph case"),
                }
                eprintln!("CI_TOPIC_GRAPH=PASS case={case} native_temporal knowledge_and_pages exact_scope");
            } else if contract.reference==PreparePageInventory::contract().reference {
                let snapshot:GraphSnapshotV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                snapshot.validate(tenant).unwrap();
                assert_eq!(snapshot.projection.scope.tenant_id,tenant);
                assert_eq!(snapshot.projection.scope.site_key,schema_scope.site_key);
                assert_eq!(snapshot.projection.corpus,GraphCorpusV1::TopicPageInventory {
                    topic_key:schema_scope.topic_key.clone(),
                });
                assert_eq!(snapshot.projection.source.artifact_key,topic.context_key());
                let page_keys=snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Page)
                    .map(|n|n.id.key.as_str()).collect::<BTreeSet<_>>();
                assert_eq!(page_keys,BTreeSet::from(["ci-topic-root","ci-topic-care"]));
                assert!(snapshot.edges.iter().any(|e|e.relation==GraphRelationV1::RelatedTo
                    && e.from.key=="ci-topic-care" && e.to.key=="ci-topic-root"));
                assert!(!snapshot.nodes.iter().any(|n|n.id.key=="ci-foreign-nav-page"));
                match case {
                    "inventory_first"=>inventory_first=Some(snapshot),
                    "inventory_repeat"=>assert_eq!(inventory_first.as_ref(),Some(&snapshot)),
                    _=>panic!("unknown page inventory case"),
                }
                eprintln!("CI_GRAPH_PAGE_INVENTORY=PASS case={case} native_temporal owned_topic exact_scope");
            } else if contract.reference==PrepareKnowledgeGraph::contract().reference {
                let snapshot:GraphSnapshotV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                snapshot.validate(tenant).unwrap();
                assert_eq!(snapshot.projection.scope.tenant_id,tenant);
                assert_eq!(snapshot.projection.scope.site_key,schema_scope.site_key);
                assert_eq!(snapshot.projection.corpus,GraphCorpusV1::TopicKnowledgeHistory {
                    topic_key:schema_scope.topic_key.clone(),
                });
                assert_eq!(snapshot.projection.source.artifact_key,topic.context_key());
                match case {
                    "graph_empty"=>assert!(snapshot.nodes.is_empty() && snapshot.edges.is_empty()),
                    "graph_first"=>{
                        assert_eq!((snapshot.nodes.len(),snapshot.edges.len()),(5,5));
                        assert_eq!(snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Knowledge).count(),1);
                        graph_first=Some(snapshot);
                    }
                    "graph_revoked"=>{
                        assert_eq!((snapshot.nodes.len(),snapshot.edges.len()),(7,10));
                        assert_eq!(snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Knowledge).count(),2);
                        assert_eq!(snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::KnowledgeRevocation).count(),1);
                        assert!(snapshot.edges.iter().any(|e|e.relation==GraphRelationV1::Revokes));
                        assert!(snapshot.edges.iter().any(|e|e.relation==GraphRelationV1::Supersedes));
                        assert_ne!(snapshot.projection.revision,graph_first.as_ref().unwrap().projection.revision);
                        graph_final=Some(snapshot);
                    }
                    "graph_repeat"=>assert_eq!(&snapshot,graph_final.as_ref().unwrap()),
                    "graph_editions"=>{
                        for kind in [GraphNodeKindV1::Knowledge,GraphNodeKindV1::KnowledgeCandidate,GraphNodeKindV1::ExpertDecision] {
                            let original=graph_final.as_ref().unwrap().nodes.iter().filter(|n|n.id.kind==kind).count();
                            let current=snapshot.nodes.iter().filter(|n|n.id.kind==kind).count();
                            assert_eq!(current,original+1);
                        }
                        // Two revision-1 policies cite the very same source fragment.
                        let policies=snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::SourcePolicyRevision)
                            .map(|n|&n.id).collect::<Vec<_>>();
                        assert_eq!(policies.len(),2);
                        assert_eq!(policies[0].revision,policies[1].revision);
                        assert_ne!(policies[0].key,policies[1].key);
                        assert_eq!(snapshot.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::SourceFragment).count(),1);
                        assert_ne!(snapshot.projection,graph_final.as_ref().unwrap().projection);
                        graph_with_editions=Some(snapshot);
                    }
                    _=>panic!("unexpected graph history case"),
                }
                eprintln!("CI_KNOWLEDGE_GRAPH_HISTORY=PASS case={case}");
            } else if contract.reference==RecordSourceFragmentDecision::contract().reference {
                let result:SourceFragmentDecisionResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                match case {
                    "fragment_missing"=>assert_eq!(result,SourceFragmentDecisionResultV1::SectionNotFound),
                    "fragment_forged"=>assert_eq!(result,SourceFragmentDecisionResultV1::EvidenceMismatch),
                    "fragment_first"|"fragment_next"=>{
                        let SourceFragmentDecisionResultV1::Recorded {record}=result else {panic!("fragment not recorded")};
                        assert_eq!(record.decision,if case=="fragment_first" {fragment.clone()} else {fragment_next.clone()});
                        assert_eq!(record.recorded_by,"ci-native-principal");
                    }
                    _=>panic!("unknown fragment write"),
                }
            } else if contract.reference==ReadSourceFragmentDecision::contract().reference {
                let result:SourceFragmentDecisionReadResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                if case=="fragment_empty" {
                    assert_eq!(result,SourceFragmentDecisionReadResultV1::NotFound);
                } else {
                    let SourceFragmentDecisionReadResultV1::Found {record}=result else {panic!("fragment missing")};
                    assert_eq!(record.decision,if case=="fragment_exact" {fragment.clone()} else {fragment_next.clone()});
                }
            } else if contract.reference==CommitResearchQuestion::contract().reference {
                let result:ResearchQuestionCommitResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                if case=="question_duplicate" {
                    assert!(matches!(result,ResearchQuestionCommitResultV1::Duplicate {existing} if existing.commit==question));
                } else {
                    let ResearchQuestionCommitResultV1::Recorded {record}=result else {panic!("question not recorded")};
                    let expected=match case {
                        "question_open"=>&question,"question_resolve"=>&resolved_question,
                        "question_reopen"=>&reopened,_=>panic!("unknown question write"),
                    };
                    assert_eq!(&record.commit,expected);assert_eq!(record.recorded_by,"ci-native-principal");
                }
            } else if contract.reference==QueryResearchQuestions::contract().reference {
                let page:ResearchQuestionPageV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                let actual=page.records.iter().map(|r|r.commit.clone()).collect::<Vec<_>>();
                let expected=match case {
                    "question_empty"|"question_closed"=>vec![],
                    "question_current"|"question_history"=>vec![question.clone()],
                    "question_history_next"=>vec![resolved_question.clone(),reopened.clone()],
                    "question_reopened"=>vec![reopened.clone()],_=>panic!("unknown question query"),
                };
                assert_eq!(actual,expected);
                assert_eq!(page.next_after,if case=="question_history" {
                    Some(ResearchQuestionCursorV1 {question_key:question.question_key.clone(),revision:1})
                } else {None});
            } else if contract.reference==SearchVerifiedKnowledge::contract().reference {
                let page:VerifiedKnowledgeSearchPageV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert!(page.next_after_claim_key.is_none());
                match case {
                    "search_empty"|"search_wrong_subject"|"search_after"|"search_revoked"=>assert!(page.hits.is_empty()),
                    "search_current"|"search_held"|"search_as_of"=>{
                        assert_eq!(page.hits.len(),1);
                        let hit=&page.hits[0];
                        assert_eq!(hit.claim_key,candidate.claim.claim_key);
                        assert_eq!(hit.value,candidate.claim.value);
                        assert_eq!(hit.subject,candidate.claim.subject);
                        assert_eq!(hit.predicate_key,candidate.claim.predicate_key);
                        let (revision,status)=match case {
                            "search_current"=>(1,VerifiedKnowledgeUseV1::CurrentEligible),
                            "search_held"=>(2,VerifiedKnowledgeUseV1::CurrentHeld),
                            _=>(1,VerifiedKnowledgeUseV1::Historical),
                        };
                        assert_eq!((hit.verified_revision,hit.use_state),(revision,status));
                    }
                    _=>panic!("unexpected verified search"),
                }
            } else if contract.reference==ReadVerifiedKnowledge::contract().reference {
                let result:VerifiedKnowledgeReadResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                if case=="verified_missing" || case=="verified_before_history" {
                    assert_eq!(result,VerifiedKnowledgeReadResultV1::NotFound);
                } else {
                    let VerifiedKnowledgeReadResultV1::Found {record}=result else {panic!("verified read missing")};
                    let (revision,latest,status)=match case {
                        "verified_current"=>(1,1,VerifiedKnowledgeUseV1::CurrentEligible),
                        "verified_exact"=>(1,2,VerifiedKnowledgeUseV1::Historical),
                        "verified_held_current"=>(2,2,VerifiedKnowledgeUseV1::CurrentHeld),
                        "verified_revoked"|"verified_as_of"=>(3,3,VerifiedKnowledgeUseV1::Revoked),
                        "verified_old_after_revoke"=>(2,3,VerifiedKnowledgeUseV1::Historical),
                        _=>panic!("unexpected verified read"),
                    };
                    assert_eq!((record.receipt.commit.revision,record.latest_revision,record.use_state),(revision,latest,status));
                    assert_eq!(record.superseded_by_revision,(revision<latest).then_some(revision+1));
                    assert_eq!(record.editorial_reference,record.current_editorial_reference().unwrap());
                    if status==VerifiedKnowledgeUseV1::CurrentEligible {
                        let reference=record.editorial_reference.as_ref().unwrap();
                        let hash=operation_protocol::owner_content_hash(&serde_json::to_vec(&record.receipt).unwrap());
                        assert_eq!(reference.support_ref,format!("verified-knowledge-v1:{}",record.receipt.dispatch_key));
                        assert_eq!(reference.receipt_hash,hash);
                        assert_eq!(reference.scope,record.receipt.commit.scope);
                        assert_eq!(reference.claim_key,record.receipt.commit.claim_key);
                        assert_eq!(reference.revision,revision);
                        let claim=&record.evidence.as_ref().unwrap().candidate.claim;
                        assert_eq!(reference.source,claim.evidence.source);
                        assert_eq!(reference.section_content_hash,claim.evidence.section_content_hash);
                        // Authored material is not a public HTTPS citation.
                        let public_support:serde_json::Value=sqlx::query_scalar(
                            "SELECT pipeline.editorial_topic_support_rows_v1($1,$2)")
                            .bind(tenant).bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(public_support,serde_json::json!([]));
                        let mut held=record.clone();
                        held.use_state=VerifiedKnowledgeUseV1::CurrentHeld;
                        assert!(held.current_editorial_reference().unwrap().is_none());
                        let mut stale=record.clone();
                        stale.latest_revision+=1;
                        assert!(stale.current_editorial_reference().is_err());
                    } else {
                        assert!(record.editorial_reference.is_none());
                    }
                    if status==VerifiedKnowledgeUseV1::Revoked {
                        assert!(record.evidence.is_none());
                    } else {
                        let evidence=record.evidence.unwrap();
                        assert_eq!(evidence.candidate,candidate);
                        assert_eq!(evidence.decision.decision,first_decision);
                        assert_eq!(evidence.source_policy.policy,policy.policy);
                        assert_eq!(evidence.observed_at_utc_seconds,now as u64);
                    }
                    match status {
                        VerifiedKnowledgeUseV1::CurrentEligible=>assert!(record.current_assessment.unwrap().usable()),
                        VerifiedKnowledgeUseV1::CurrentHeld=>{
                            let assessment=record.current_assessment.unwrap();
                            assert!(assessment.source_policy_changed);
                            assert!(assessment.report.findings.contains(&AdmissibilityFindingV1::SourceWithdrawn));
                        }
                        _=>assert!(record.current_assessment.is_none()),
                    }
                }
            } else if contract.reference==CommitVerifiedKnowledge::contract().reference {
                let result:VerifiedKnowledgeCommitResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                if case=="verified_wrong_policy" {
                    assert!(matches!(result,VerifiedKnowledgeCommitResultV1::Held {report,findings}
                        if report.basis_eligible() && findings.contains(&VerifiedKnowledgeFindingV1::SourcePolicyChanged)));
                } else if case=="verified_rival" {
                    assert!(matches!(result,VerifiedKnowledgeCommitResultV1::Held {report,findings}
                        if report.basis_eligible() && findings.iter().any(|finding|
                            matches!(finding,VerifiedKnowledgeFindingV1::CompetingKnowledge {claim_key,comparison,..}
                                if claim_key==&candidate.claim.claim_key
                                    && *comparison==truth_domain::knowledge_model::ClaimComparisonV1::SingleValueConflict))));
                } else {
                    let VerifiedKnowledgeCommitResultV1::Committed {receipt}=result else {panic!("verified commit held")};
                    let expected=match case {
                        "verified_first"=>&verified,"verified_replace"=>&replacement,"verified_revoke"=>&revoke,
                        _=>panic!("unknown verified case"),
                    };
                    assert_eq!(&receipt.commit,expected);
                    assert_eq!(receipt.recorded_by,"ci-native-principal");
                    assert_eq!(receipt.basis.is_some(),case!="verified_revoke");
                }
            } else if contract.reference==AssessKnowledgeAdmissibility::contract().reference {
                let result:KnowledgeAdmissibilityReportV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                use AdmissibilityFindingV1 as F;
                match case {
                    "admission_missing"=>assert_eq!(result.findings,vec![F::CandidateNotFound]),
                    "admission_no_decision"=>assert!(result.findings.contains(&F::DecisionNotFound)),
                    "admission_no_policy"=>assert!(result.findings.contains(&F::SourcePolicyNotFound)),
                    "admission_eligible"=>assert!(result.basis_eligible(),"{:?}",result.findings),
                    "admission_stale"=>assert!(result.findings.contains(&F::CandidateChanged)),
                    "admission_held"=>assert!(result.findings.contains(&F::SourceWithdrawn)
                        && result.findings.contains(&F::ExpertDidNotConfirm)
                        && result.findings.contains(&F::CandidateNeedsReview)),
                    _=>panic!("unexpected admissibility case"),
                }
            } else if contract.reference==CommitSourcePolicy::contract().reference {
                let result:truth_domain::source_policy::SourcePolicyReceiptV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(result.recorded.policy,if case=="admission_policy" {policy.policy.clone()} else {withdrawn.policy.clone()});
            } else if contract.reference==RecordCandidateExpertDecision::contract().reference {
                let result:RecordedCandidateExpertDecisionV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(result.decision,match case {
                    "expert"=>first_decision.clone(),"research"=>second_decision.clone(),"resolve"=>resolved.clone(),
                    "rival_expert"=>rival_decision.clone(),
                    _=>panic!("unexpected expert decision"),
                });
                assert_eq!(result.recorded_by,"ci-native-principal");
                assert!(result.recorded_at_utc_seconds>0);
            } else if contract.reference==QueryExpertDecisions::contract().reference {
                let page:ExpertDecisionPageV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                let actual=page.records.iter().map(|r| r.decision.clone()).collect::<Vec<_>>();
                let expected=match case {
                    "closed_first"|"closed_second"=>vec![],
                    "unresolved"|"history_next"=>vec![second_decision.clone()],
                    "history_first"=>vec![first_decision.clone()],
                    "history_all"=>vec![first_decision.clone(),second_decision.clone(),resolved.clone()],
                    _=>panic!("unexpected expert query"),
                };
                assert_eq!(actual,expected);
                assert_eq!(page.next_after,if case=="history_first" {Some(cursor.clone())} else {None});
                assert!(page.records.iter().all(|r|r.recorded_by=="ci-native-principal"));
            } else if contract.reference==ReadKnowledgeCandidate::contract().reference {
                let result:KnowledgeCandidateReadResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                match case {
                    "missing"|"missing_revision"=>assert_eq!(result,KnowledgeCandidateReadResultV1::NotFound),
                    "exact"|"current"=>{
                        let KnowledgeCandidateReadResultV1::Found {recorded}=result else {panic!("candidate revision missing")};
                        assert_eq!(recorded.candidate,if case=="exact" {candidate.clone()} else {next.clone()});
                        assert!(recorded.recorded_at_utc_seconds>0);
                        let dispatch:String=sqlx::query_scalar(
                            "SELECT dispatch_key FROM pipeline.knowledge_candidate_receipts_v1
                             WHERE context_key=$1 AND claim_key=$2 AND revision=$3")
                            .bind(topic.context_key()).bind(&recorded.candidate.claim.claim_key)
                            .bind(recorded.candidate.revision as i64).fetch_one(&pg.pool).await.unwrap();
                        assert_eq!(recorded.dispatch_key,dispatch);
                    }
                    _=>panic!("unknown candidate read case"),
                }
            } else if contract.reference==ImportAuthoredSource::contract().reference {
                let result:truth_domain::authored_source::AuthoredSourceReceiptV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                assert_eq!(result.source,if case=="import" {material.summary()} else {supplemental.summary()});
            } else {
                let result:KnowledgeCandidateCommitResultV1=serde_json::from_slice(
                    &receipt.artifacts[&"result".into()].payload).unwrap();
                match case {
                    "bad_quote"=>assert!(matches!(result,KnowledgeCandidateCommitResultV1::Rejected {
                        finding:CandidateFindingV1::InvalidClaim {assessment}
                    } if assessment.issues.contains(&ClaimIssueCodeV1::EvidenceMismatch))),
                    "bad_subject"=>assert_eq!(result,KnowledgeCandidateCommitResultV1::Rejected {
                        finding:CandidateFindingV1::SubjectNotFound}),
                    "bad_source"=>assert_eq!(result,KnowledgeCandidateCommitResultV1::Rejected {
                        finding:CandidateFindingV1::SourceSectionNotFound}),
                    "bad_dictionary"=>assert_eq!(result,KnowledgeCandidateCommitResultV1::Rejected {
                        finding:CandidateFindingV1::DictionaryNotFound}),
                    "rival_candidate"=>assert!(matches!(result,KnowledgeCandidateCommitResultV1::Committed {receipt}
                        if receipt.candidate==rival && receipt.assessment.status==ClaimAssessmentStatusV1::StructurallyValid)),
                    "commit"|"next"=>assert!(matches!(result,KnowledgeCandidateCommitResultV1::Committed {receipt}
                        if receipt.candidate==(if case=="commit" {candidate.clone()} else {next.clone()})
                        && receipt.assessment.status==(if case=="commit" {ClaimAssessmentStatusV1::StructurallyValid}
                            else {ClaimAssessmentStatusV1::NeedsReview}))),
                    _=>panic!("unknown candidate case"),
                }
            }
            let counts:(i64,i64)=sqlx::query_as(
                "SELECT (SELECT count(*) FROM pipeline.operation_dag_one_step_request_grants_v1 WHERE run_id=$1),
                        (SELECT count(*) FROM pipeline.operation_dag_one_step_request_approvals_v1 WHERE run_id=$1)")
                .bind(run_id).fetch_one(&pg.pool).await.unwrap();
            assert_eq!(counts,(0,0));
            gate_a_pg_child_readback(&client,&contract.reference,&receipt).await;
            // Replay one representative successful run per source contract.
            if matches!(case,
                "graph_revoked"|"inventory_first"|"topic_graph"|"site_graph"|"graph_delta"|"site_graph_v2"|"graph_delta_v2_old_receipts"
                |"question_open"|"question_current"|"fragment_first"|"fragment_current"
                |"commit"|"exact"|"expert"|"history_all"|"admission_eligible"
                |"verified_first"|"verified_current"|"search_current"
                |"edition_saved"|"edition_first"|"edition_history"|"edition_evidence"|"edition_import_ch"|"edition_competing_confirm") {
                verify_knowledge_owner_replays(&client,&run,operation_dag_parent_workflow_id_v2(&run_id.to_string()),&worker_bin,&files.history).await;
                if matches!(case,"graph_revoked"|"inventory_first"|"topic_graph"|"site_graph"|"graph_delta"|"site_graph_v2"|"graph_delta_v2_old_receipts") {
                    gate_a_pg_evidence(&contract.reference,"native_read_scope_and_execution_replay");
                }
            }
        }
        let count:(i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM kb.knowledge_candidate_revisions_v1 WHERE context_key=$1),
                    (SELECT count(*) FROM pipeline.knowledge_candidate_receipts_v1 WHERE context_key=$1)")
            .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,(5,5));
        let decisions:i64=sqlx::query_scalar("SELECT count(*) FROM kb.candidate_expert_decisions_v1 WHERE context_key=$1")
            .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(decisions,6);
        let revisions:Vec<i64>=sqlx::query_scalar(
            "SELECT revision FROM kb.verified_knowledge_revisions_v1 WHERE context_key=$1 ORDER BY revision")
            .bind(topic.context_key()).fetch_all(&pg.pool).await.unwrap();
        assert_eq!(revisions,vec![1,1,2,3]);
        let questions:i64=sqlx::query_scalar(
            "SELECT count(*) FROM kb.research_question_revisions_v1 WHERE context_key=$1")
            .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(questions,5);
        let fragments:i64=sqlx::query_scalar(
            "SELECT count(*) FROM kb.source_fragment_decision_revisions_v1 WHERE context_key=$1")
            .bind(topic.context_key()).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(fragments,2);
        let receipts:Vec<(String,Vec<u8>)>=sqlx::query_as(
            "SELECT revision,snapshot_bytes FROM pipeline.knowledge_graph_receipts_v1 WHERE context_key=$1
             AND projection#>>'{corpus,kind}'='topic_knowledge_history' ORDER BY recorded_at")
            .bind(topic.context_key()).fetch_all(&pg.pool).await.unwrap();
        assert_eq!(receipts.len(),5);
        assert_eq!(receipts[4].0,graph_with_editions.as_ref().unwrap().projection.revision);
        assert_eq!(receipts[1].0,graph_first.as_ref().unwrap().projection.revision);
        assert_eq!(receipts[2].0,graph_final.as_ref().unwrap().projection.revision);
        assert_eq!(receipts[2],receipts[3]);
        let inventory_receipts:Vec<(String,Vec<u8>)>=sqlx::query_as(
            "SELECT revision,snapshot_bytes FROM pipeline.knowledge_graph_receipts_v1 WHERE context_key=$1
             AND projection#>>'{corpus,kind}'='topic_page_inventory' ORDER BY recorded_at")
            .bind(topic.context_key()).fetch_all(&pg.pool).await.unwrap();
        assert_eq!(inventory_receipts.len(),2);
        assert_eq!(inventory_receipts[0],inventory_receipts[1]);
        assert_eq!(inventory_receipts[0].0,inventory_first.as_ref().unwrap().projection.revision);
        assert_eq!(inventory_receipts[0].1,serde_json::to_vec(inventory_first.as_ref().unwrap()).unwrap());
        assert!(sqlx::query("UPDATE pipeline.knowledge_graph_receipts_v1 SET revision=revision")
            .execute(&pg.pool).await.is_err());
        assert!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pipeline.knowledge_graph_receipts_v1")
            .fetch_one(&schema_reader_pg).await.is_err());
        Box::pin(verify_stage4_pure_children(
            &client,&temporal,&routes,&author_bin,&build,&files.catalog,&files.history,
            tenant,site_graph_v2.as_ref().unwrap(),
        )).await;
        let graph_url=pg.database_url.replacen(
            "postgres://postgres:postgres_password@",
            &format!("postgres://{graph_owner}:{password}@"),1);
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "GRANT EXECUTE ON FUNCTION
                pipeline.authorize_graph_materialize_v1(uuid,text,bytea,bytea,text),
                pipeline.authorize_graph_neighborhood_v1(uuid,text,bytea,text,bytea,bytea),
                pipeline.authorize_graph_impact_v1(uuid,text,bytea,text,bytea,bytea),
                pipeline.authorize_graph_pagerank_v1(uuid,text,bytea,text,bytea,bytea),
                pipeline.authorize_graph_communities_v1(uuid,text,bytea,text,bytea,bytea),
                pipeline.authorize_graph_similarity_v1(uuid,text,bytea,text,bytea,bytea),
                pipeline.authorize_graph_links_v1(uuid,text,bytea,text,bytea,bytea)
             TO {graph_owner};"
        ))).execute(&pg.pool).await.unwrap();
        Box::pin(verify_native_graph_composition(
            &pg.pool,&policy_start_pg,&client,&temporal,&routes,&graph_bin,&build,
            &files.catalog,&files.history,&graph_url,&effect_url,tenant,topic.context_key(),
            &schema_scope,graph_final.as_ref().unwrap(),graph_with_editions.as_ref().unwrap(),
            inventory_first.as_ref().unwrap(),
        )).await;
        eprintln!("CI_KNOWLEDGE_GRAPH_RECEIPT=PASS exact_output immutable same_revision no_direct_read");
        eprintln!("CI_SOURCE_FRAGMENT_DECISION=PASS independent_without_candidate exact_quote forged_rollback missing_rollback current_history stale");
        eprintln!("CI_RESEARCH_QUESTIONS=PASS independent_without_candidate duplicate resolve reopen history stale_revision");
        eprintln!("CI_VERIFIED_KNOWLEDGE_SEARCH=PASS typed_subject_predicate scope_cursor historical held excludes_revoked");
        eprintln!("CI_VERIFIED_KNOWLEDGE_READ=PASS current historical pinned_evidence held_after_policy_change revoked as_of_absence_and_record");
        eprintln!("CI_VERIFIED_KNOWLEDGE=PASS direct_confirm policy_revision_hold competing_claim_hold replacement revoke_after_withdrawal no_approval_no_grant");
        eprintln!("CI_KNOWLEDGE_ADMISSIBILITY=PASS durable_current_basis missing_decision_policy stale_candidate withdrawn_policy no_promotion");
        eprintln!("CI_EXPERT_CANDIDATE_DECISION=PASS direct_decision stale_candidate_rejected authenticated_principal no_review_task history_pagination unresolved_resolution supplementary_evidence_missing_and_forged_rollback");
        eprintln!("CI_GENERIC_CANDIDATE=PASS exact_schema_dictionary_source forged_quote rejected current_and_historical_read no_approval_no_grant");
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=verified_knowledge_and_graph");
    // SQL boundary fixture only: the trusted adapter's capability is tested
    // with an isolated synthetic producer, never claimed as Temporal History.
    // No product operation or compatibility is fabricated in the catalog.
    eprintln!("CI_SITE_PLAN_PHASE_BEGIN=produced_input_boundary");
    Box::pin(async {
        use operation_protocol::{compile_unadmitted_inline_recipe, InlinePureRecipe,
            InlinePureRecipeStep, InlinePureSource, OperationContract, OperationRef,PortId,
            ProducedArtifactEvidenceV1};
        let consumer=ReadKnowledgeSchema::contract();
        let input_schema=consumer.inputs[&PortId::from("input")].clone();
        let producer=OperationContract::pure_single_port(
            OperationRef {id:"fixture.knowledge_request".into(),revision:1},
            "fixture_owner".into(),
            ArtifactSchema {id:"fixture.request".into(),revision:1},
            input_schema.clone(),
        );
        let mut fixture_routes=routes.clone();
        fixture_routes.register(producer.clone(),PinnedOwnerRouteV1 {
            operation:producer.reference.clone(),owner:producer.owner.clone(),
            contract_hash:producer.fingerprint().unwrap(),workflow_type:operation_protocol::OWNER_OPERATION_CHILD_TYPE_V1.into(),
            task_queue:"fixture-knowledge-request".into(),build_id:build.clone(),
        }).unwrap();
        let recipe=InlinePureRecipe {steps:vec![
            InlinePureRecipeStep {id:"producer".into(),operation:producer.reference,
                inputs:BTreeMap::from([("input".into(),InlinePureSource::Literal {payload:b"{}".to_vec()})]),
                after:BTreeSet::new()},
            InlinePureRecipeStep {id:"read".into(),operation:consumer.reference,
                inputs:BTreeMap::from([("input".into(),InlinePureSource::Produced {step:"producer".into(),port:"output".into()})]),
                after:BTreeSet::new()},
        ]};
        let run_id=Uuid::new_v4();
        let parent_run=Uuid::new_v4().to_string();
        let (run,_)=compile_unadmitted_inline_recipe(&fixture_routes,tenant,&run_id.to_string(),&recipe).unwrap();
        let start=serde_json::to_vec(&run).unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run_id).bind(topic.context_key()).bind("ci-native-principal").bind(&start)
            .fetch_one(&policy_start_pg).await.unwrap());
        let request=KnowledgeSchemaReadRequestV1 {
            scope:schema_scope.clone(),schema_key:"warranty".into(),version:KnowledgeSchemaVersionV1::Current,
        };
        let payload=serde_json::to_vec(&request).unwrap();
        let mut changed=request.clone();changed.schema_key="forged".into();
        let forged=serde_json::to_vec(&changed).unwrap();
        let evidence=ProducedArtifactEvidenceV1 {
            producer:"producer".into(),port:"output".into(),artifact_id:"produced:producer:output".into(),
            dispatch_execution_key:"a".repeat(64),child_workflow_id:operation_protocol::owner_child_workflow_id_v2(&"a".repeat(64)),
            result_hash:"b".repeat(64),receipt_hash:"c".repeat(64),
            payload_hash:operation_protocol::owner_content_hash(&payload),
        };
        let read=|bytes:&[u8]|sqlx::query_scalar::<_,sqlx::types::Json<KnowledgeSchemaReadResultV1>>(
            "SELECT pipeline.read_knowledge_schema_v2($1,$2,$3,$4,$5)")
            .bind(run_id).bind(parent_run.clone()).bind(start.clone()).bind(bytes.to_vec()).bind("read");
        let record=|bytes:&[u8],proof:&ProducedArtifactEvidenceV1|sqlx::query_scalar::<_,bool>(
            "SELECT pipeline.record_site_architect_produced_input_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(run_id).bind(parent_run.clone()).bind(start.clone()).bind("read").bind("input")
            .bind(input_schema.id.as_str().to_owned()).bind(input_schema.revision as i32)
            .bind(bytes.to_vec()).bind(sqlx::types::Json(proof.clone()));
        assert!(read(&payload).fetch_one(&schema_reader_pg).await.is_err());
        assert!(record(&payload,&evidence).fetch_one(&schema_reader_pg).await.is_err());
        assert!(record(&payload,&evidence).fetch_one(&schema_writer_pg).await.is_err());
        let mut wrong=evidence.clone();wrong.artifact_id="unplanned".into();
        assert!(record(&payload,&wrong).fetch_one(&effect_pool).await.is_err());
        assert!(record(&payload,&evidence).fetch_one(&effect_pool).await.unwrap());
        assert!(record(&payload,&evidence).fetch_one(&effect_pool).await.unwrap());
        assert!(record(&forged,&evidence).fetch_one(&effect_pool).await.is_err());
        assert!(read(&forged).fetch_one(&schema_reader_pg).await.is_err());
        assert!(read(&payload).fetch_one(&schema_foreign_pg).await.is_err());
        let result=read(&payload).fetch_one(&schema_reader_pg).await.unwrap().0;
        assert!(matches!(result,KnowledgeSchemaReadResultV1::Found {schema}
            if schema.scope==request.scope && schema.schema_key==request.schema_key));
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM pipeline.site_architect_produced_inputs_v1 WHERE run_id=$1")
            .bind(run_id).fetch_one(&pg.pool).await.unwrap();
        assert_eq!(count,1);
        eprintln!("CI_PRODUCED_SQL_FENCE=PASS fixture_only exact_input edge distinct_login immutable_repeat changed_bytes_denied");
    }).await;
    eprintln!("CI_SITE_PLAN_PHASE_END=produced_input_boundary");
    verify_authored_schema_storage_constraints(&pg.pool, tenant, reader).await;
}

// Common one-node proof for the local PostgreSQL knowledge owner. The caller
// checks the typed business result before replaying a successful execution.
async fn verify_knowledge_owner_refusal(
    client: &Client,
    run: &operation_protocol::OperationDagRunV6,
    parent_id: String,
    worker_bin: &std::path::Path,
    history_path: &std::path::Path,
) {
    assert_eq!(run.plan.nodes.len(), 1);
    let handle=client.get_workflow_handle::<UntypedWorkflow>(parent_id);
    let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
    let children=events.iter().filter_map(|e|match &e.attributes {
        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>
            a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
        _=>None,
    }).collect::<Vec<_>>();
    assert_eq!(children.len(),1);
    assert!(children[0].starts_with("alegria-owner-validate-v1-"));
    assert!(!events.iter().any(|e|matches!(&e.attributes,
        Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
            if a.workflow_id.starts_with("alegria-owner-operation-v2-"))));
    let child=client.get_workflow_handle::<UntypedWorkflow>(children[0].clone());
    let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
    assert!(scheduled_temporal_activities(&history).is_empty());
    let code=match run.plan.nodes[0].operation.id.as_str() {
        "site.state.read"|"knowledge.evidence.query"=>"observation.wire_invalid",
        _=>"knowledge.schema.wire_invalid",
    };
    assert_owner_failure_code(&history,code);
    fs::write(history_path,history).unwrap();
    let replay=Command::new(worker_bin).arg("--replay-owner-history").arg(history_path)
        .env_remove("PG_SCOPED_OBSERVATION_READER_DATABASE_URL_FILE")
        .env_remove("PG_KNOWLEDGE_WRITER_DATABASE_URL_FILE")
        .env_remove("PG_KNOWLEDGE_READER_DATABASE_URL_FILE")
        .env_remove("PG_SITE_PLAN_WRITER_DATABASE_URL_FILE")
        .env_remove("PG_EFFECT_WORKER_DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
        .output().unwrap();
    assert!(replay.status.success(),"knowledge owner refusal replay: {}",String::from_utf8_lossy(&replay.stderr));
    assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
    gate_a_pg_evidence(&run.plan.nodes[0].operation,"invalid_input_validate_only_no_execution");
    gate_a_pg_evidence(&run.plan.nodes[0].operation,"typed_owner_diagnostic_readback");
    gate_a_pg_evidence(&run.plan.nodes[0].operation,"validate_only_readback_and_replay");
}

async fn verify_knowledge_owner_replays(
    client: &Client,
    run: &operation_protocol::OperationDagRunV6,
    parent_id: String,
    worker_bin: &std::path::Path,
    history_path: &std::path::Path,
) {
    use temporalio_client::WorkflowDescribeOptions;
    assert_eq!(run.plan.nodes.len(), 1);
    let handle=client.get_workflow_handle::<UntypedWorkflow>(parent_id);
    let parent_run=handle.describe(WorkflowDescribeOptions::builder().build())
        .await.unwrap().run_id().to_owned();
    let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    let children=events.iter().filter_map(|e|match &e.attributes {
        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>
            a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
        _=>None,
    }).collect::<Vec<_>>();
    assert_eq!(children.len(),2);
    assert!(children[0].starts_with("alegria-owner-validate-v1-"));
    assert!(children[1].starts_with("alegria-owner-operation-v2-"));
    let validation=gate_a_validation_history(client,run,&parent_run,&children[0]).await;
    let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
    let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .to_json().await.unwrap();
    assert_eq!(scheduled_temporal_activities(&history),
        vec!["execute_knowledge_schema_owner_v1".to_string()]);
    for bytes in [validation,history] {
        fs::write(history_path,bytes).unwrap();
        let replay=Command::new(worker_bin).arg("--replay-owner-history").arg(history_path)
            .env_remove("PG_SCOPED_OBSERVATION_READER_DATABASE_URL_FILE")
            .env_remove("PG_KNOWLEDGE_WRITER_DATABASE_URL_FILE")
            .env_remove("PG_KNOWLEDGE_READER_DATABASE_URL_FILE")
            .env_remove("PG_SITE_PLAN_WRITER_DATABASE_URL_FILE")
            .env_remove("PG_EFFECT_WORKER_DATABASE_URL").env("TEMPORAL_URL","http://127.0.0.1:1")
            .output().unwrap();
        assert!(replay.status.success(),"knowledge owner replay: {}",String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PG_OWNER_REPLAY=PASS"));
    }
    gate_a_pg_evidence(&run.plan.nodes[0].operation,"validate_only_readback_and_replay");
    gate_a_pg_evidence(&run.plan.nodes[0].operation,"execution_replay_after_typed_fixture_checks");
}

// Recover the actual signed parent Start before using the same one-node replay
// proof. The caller has already checked the materialized document and receipt.
async fn verify_signed_knowledge_owner_replays(
    client: &Client,
    parent_id: String,
    operation: &operation_protocol::OperationRef,
    worker_bin: &std::path::Path,
    history_path: &std::path::Path,
) {
    let parent=client.get_workflow_handle::<UntypedWorkflow>(parent_id.clone());
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build())
        .into_events().await.unwrap();
    let starts=events.iter().filter_map(|event|match &event.attributes {
        Some(Attributes::WorkflowExecutionStartedEventAttributes(start))=>Some(start),
        _=>None,
    }).collect::<Vec<_>>();
    assert_eq!(starts.len(),1);
    let inputs=&starts[0].input.as_ref().unwrap().payloads;
    assert_eq!(inputs.len(),1);
    let run:operation_protocol::OperationDagRunV6=serde_json::from_slice(&inputs[0].data).unwrap();
    assert_eq!(run.plan.nodes.len(),1);
    assert_eq!(&run.plan.nodes[0].operation,operation);
    verify_knowledge_owner_replays(client,&run,parent_id,worker_bin,history_path).await;
}

#[derive(Clone, Copy)]
enum PublicationHistoryOutcome {
    Success,
    InvalidInput,
    RefusedEffect(&'static str),
}

// Replay the actual native publication owner history, never run Astro,
// browser or storage activities during replay.
async fn verify_publication_owner_history(
    client:&Client,run_id:&str,id:&str,revision:u32,outcome:PublicationHistoryOutcome,
    worker_bin:&std::path::Path,history_path:&std::path::Path,
) {
    use temporalio_client::WorkflowDescribeOptions;
    let parent=client.get_workflow_handle::<UntypedWorkflow>(operation_protocol::operation_dag_parent_workflow_id_v2(run_id));
    let parent_run=parent.describe(WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
    let events=parent.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
    let start=events.iter().find_map(|e|match &e.attributes {
        Some(Attributes::WorkflowExecutionStartedEventAttributes(a))=>Some(&a.input.as_ref().unwrap().payloads[0].data),
        _=>None,
    }).unwrap();
    let run:operation_protocol::OperationDagRunV6=serde_json::from_slice(start).unwrap();
    assert_eq!(run.plan.nodes.len(),1);
    let operation=&run.plan.nodes[0].operation;
    assert_eq!(operation.id.as_str(),id);
    assert_eq!(operation.revision,revision);
    let children=events.iter().filter_map(|e|match &e.attributes {
        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
        _=>None,
    }).collect::<Vec<_>>();
    let reached_execution=!matches!(outcome,PublicationHistoryOutcome::InvalidInput);
    assert_eq!(children.len(),if reached_execution {2} else {1});
    assert!(children[0].starts_with("alegria-owner-validate-v1-"));
    let mut histories=Vec::new();
    if reached_execution {
        assert!(children[1].starts_with("alegria-owner-operation-v2-"));
        histories.push(gate_a_validation_history(client,&run,&parent_run,&children[0]).await);
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[1].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        assert_eq!(scheduled_temporal_activities(&history),vec!["execute_publishing_owner_v1".to_string()]);
        if let PublicationHistoryOutcome::RefusedEffect(code)=outcome {
            assert_owner_failure_code(&history,code);
        }
        histories.push(history);
    } else {
        assert!(!events.iter().any(|e|matches!(&e.attributes,
            Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                if a.workflow_id.starts_with("alegria-owner-operation-v2-"))));
        let child=client.get_workflow_handle::<UntypedWorkflow>(children[0].clone());
        let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
        assert!(scheduled_temporal_activities(&history).is_empty());
        assert_owner_failure_code(&history,"publishing.invalid_input");
        histories.push(history);
    }
    for history in histories {
        fs::write(history_path,history).unwrap();
        let replay=Command::new(worker_bin).args(["--publishing-owner","--replay-history","publication_runtime"])
            .arg(history_path).env_remove("DATABASE_URL").env_remove("PUBLISHING_AUTHORITY_DATABASE_URL_FILE")
            .env_remove("SEO_STATIC_RELEASE_ROOT").env_remove("CLOUDFLARE_API_TOKEN")
            .env("TEMPORAL_URL","http://127.0.0.1:1").output().unwrap();
        assert!(replay.status.success(),"publication owner replay: {}",String::from_utf8_lossy(&replay.stderr));
        assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_PUBLISHING_OWNER_REPLAY=PASS"));
    }
    gate_a_pg_evidence(operation,"validate_only_readback_and_replay");
    match outcome {
        PublicationHistoryOutcome::Success=>{
            gate_a_pg_evidence(operation,"execution_replay_after_typed_fixture_checks");
        }
        PublicationHistoryOutcome::InvalidInput=>{
            gate_a_pg_evidence(operation,"invalid_input_validate_only_no_execution");
            gate_a_pg_evidence(operation,"typed_owner_diagnostic_readback");
        }
        PublicationHistoryOutcome::RefusedEffect(_)=>{
            gate_a_pg_evidence(operation,"native_effect_refused_execution_replay");
            gate_a_pg_evidence(operation,"typed_owner_diagnostic_readback");
        }
    }
}

// Native mixed-owner test only. The graph executable installs the canonical
// constraints explicitly and owns all Bolt access; the PG harness does not
// compile a Neo4j driver or reproduce any schema DDL.
#[allow(clippy::too_many_arguments)]
async fn verify_stage4_pure_children(
    client:&Client,temporal:&TemporalHarness,routes:&operation_protocol::TrustedRouteCatalog,
    owner_bin:&std::path::Path,build:&str,catalog:&std::path::Path,history_path:&std::path::Path,tenant:&str,
    snapshot:&projection_contracts::graph::GraphSnapshotV1,
) {
    use operation_protocol::{
        compile_unadmitted_inline_recipe,operation_dag_parent_workflow_id_v2,
        InlinePureRecipe,InlinePureRecipeStep,InlinePureSource,
        OPERATION_DAG_PARENT_QUEUE_V2,OPERATION_DAG_PARENT_TYPE_V2,OperationDagReceiptV1,OperationRef,
    };
    use projection_contracts::graph::{GraphEvidenceV1,GraphNodeKindV1,GraphRelationV1};
    use serde_json::json;
    use temporalio_common::data_converters::{PayloadConverter,RawValue};

    let route=snapshot.edges.iter().find(|edge|edge.relation==GraphRelationV1::About && projection_contracts::graph::stage4::is_route(&edge.to)
        && edge.evidence==GraphEvidenceV1::Confirmed && edge.from.kind==GraphNodeKindV1::PageRevision).unwrap();
    let cases=[
        ("publishing.rebuild_impact.detect",json!({
            "max_hops":4,
            "change":{"kind":"route","page":route.from,"old_url":route.to.key,"new_url":"/stage4-alternate/"}
        })),
        ("planning.links.recommend",json!({
            "source":route.from,
            "paragraph":{"block_key":"fixture-p1","text":"Read more about the warranty.","zone":"body"},
            "candidates":[],"max_proposals":2
        })),
    ];
    for (operation,input) in cases {
        let reference=OperationRef{id:operation.into(),revision:2};
        for valid in [true,false] {
            let payload=if valid {serde_json::to_vec(&input).unwrap()} else {b"{}".to_vec()};
            let run_id=Uuid::new_v4().to_string();
            let recipe=InlinePureRecipe {steps:vec![InlinePureRecipeStep {
                id:"evaluate".into(),operation:reference.clone(),after:Default::default(),
                inputs:[
                    ("snapshot".into(),InlinePureSource::Literal {payload:serde_json::to_vec(snapshot).unwrap()}),
                    ("selection".into(),InlinePureSource::Literal {payload}),
                ].into_iter().collect(),
            }]};
            let (run,_)=compile_unadmitted_inline_recipe(routes,tenant,&run_id,&recipe).unwrap();
            let parent=operation_dag_parent_workflow_id_v2(&run_id);
            let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                RawValue::from_value(&run,&PayloadConverter::serde_json()),
                WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
            let result=timeout(Duration::from_secs(90),
                handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
            if valid {
                let receipt:OperationDagReceiptV1=result.unwrap().to_value(&PayloadConverter::serde_json());
                let json:serde_json::Value=serde_json::from_slice(&receipt.artifacts[&"produced:evaluate:output".into()].payload).unwrap();
                assert_eq!(json["revision"],serde_json::to_value(&snapshot.projection).unwrap());
                if operation=="publishing.rebuild_impact.detect" {
                    assert_eq!(json["route_change"]["page"]["url"],route.to.key);
                    assert_eq!(json["route_change"]["new_url"],"/stage4-alternate/");
                } else {
                    assert_eq!(json["proposals"],json!([]));
                    assert_eq!(json["limitation"],"no_eligible_target");
                }
            } else {
                assert!(result.is_err());
            }
            let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
            let children=events.iter().filter_map(|event|match &event.attributes {
                Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>a.workflow_execution.as_ref(),
                _=>None,
            }).collect::<Vec<_>>();
            assert_eq!(children.len(),if valid {2} else {1});
            assert!(children[0].workflow_id.starts_with("alegria-owner-validate-v1-"));
            let reader=connect_client(&temporal.temporal_url,format!("stage4-readback-{run_id}"),&temporal.namespace).await.unwrap();
            for execution in children {
                let child=reader.get_workflow_handle::<UntypedWorkflow>(execution.workflow_id.clone());
                let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
                assert!(scheduled_temporal_activities(&history).is_empty());
                fs::write(history_path,history).unwrap();
                let replay=Command::new(owner_bin).arg("--replay-history").arg(history_path)
                    .env("WORKER_BUILD_ID",build).env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",catalog)
                    .output().unwrap();
                assert!(replay.status.success(),"stage4 pure replay failed: {}",String::from_utf8_lossy(&replay.stderr));
                assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS"));
            }
            eprintln!("CI_STAGE4_PURE_TEMPORAL=PASS operation={operation}@2 valid={valid} separate_readback replay_no_activity");
        }
    }
}

async fn verify_stage4_stored_snapshot_delivery(
    pool: &sqlx::PgPool,
    policy: &sqlx::PgPool,
    receipt_reader: &sqlx::PgPool,
    foreign_reader: &sqlx::PgPool,
    client: &Client,
    routes: &operation_protocol::TrustedRouteCatalog,
    owner_bin: &std::path::Path,
    build: &str,
    catalog: &std::path::Path,
    history_path: &std::path::Path,
    tenant: &str,
) {
    use operation_protocol::owner_artifact_pages::{
        OwnerArtifactPageV1, OwnerArtifactPagesV1, OWNER_ARTIFACT_PAGE_BYTES,
        READ_OWNER_ARTIFACT_PAGE_V1,
    };
    use operation_protocol::{
        compile_unadmitted_inline_recipe, operation_dag_parent_workflow_id_v2,
        owner_child_workflow_id_v2, owner_content_hash, InlinePureRecipe, InlinePureRecipeStep,
        InlinePureSource, Operation, OperationDagReceiptV1, OperationRef,
        OPERATION_DAG_PARENT_QUEUE_V2, OPERATION_DAG_PARENT_TYPE_V2,
    };
    use postgres_store::knowledge_graph::stage4::{
        read_site_graph_receipt_page, PrepareSiteGraphV2,
    };
    use postgres_store::knowledge_schema_store::KnowledgeSchemaRun;
    use projection_contracts::graph::*;
    use serde_json::{json, Value};
    use std::collections::{BTreeMap, BTreeSet};
    use temporalio_common::data_converters::{PayloadConverter, RawValue};
    use truth_domain::knowledge_model::KnowledgeScopeV1;
    use truth_domain::knowledge_schema_store::KnowledgeSchemaFailureV1;

    let start_role: String = sqlx::query_scalar("SELECT session_user::text")
        .fetch_one(policy)
        .await
        .unwrap();
    let cms_run: Uuid = sqlx::query_scalar(
        "SELECT run_id FROM pipeline.operation_dag_business_runs_v1 WHERE tenant_id=$1 LIMIT 1",
    )
    .bind(tenant)
    .fetch_one(pool)
    .await
    .unwrap();
    // In the disposable fixture, change the live route as part of committing
    // the receipt. Every Activity page is consequently read after this change.
    sqlx::raw_sql(
        "CREATE FUNCTION public.ci_d4_move_live_route() RETURNS trigger
         LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
         BEGIN
             IF NEW.instance='d4-source' THEN
                 UPDATE site.page_nodes SET canonical_url_path=canonical_url_path || 'moved/'
                 WHERE page_node_key=split_part(NEW.context_key,'|',2) || '-source';
             END IF;
             RETURN NEW;
         END $$;
         CREATE TRIGGER ci_d4_move_live_route AFTER INSERT ON pipeline.knowledge_graph_receipts_v1
            FOR EACH ROW EXECUTE FUNCTION public.ci_d4_move_live_route();",
    )
    .execute(pool)
    .await
    .unwrap();

    let mut previous_page = None;
    for (count, site, other_site) in [
        (513, "d4-small", "d4-large"),
        (10_011, "d4-large", "d4-small"),
    ] {
        let context = format!("site|{site}");
        let topic_context = format!("topic|{site}|shared");
        let signature =
            planning_contracts::PlanningScopeV1::Topic(planning_contracts::TopicPlanningScopeV1 {
                site_key: site.into(),
                topic_key: "shared".into(),
                market: "global".into(),
                locale: "en".into(),
                raw_scope_tuple: None,
                scope_signature: None,
            })
            .signature()
            .unwrap();
        let page = format!("{site}-source");
        let target = format!("{site}-target");
        let other_target = format!("{other_site}-target");
        let old_url = format!("/{site}/source/");
        for scope in [&context, &topic_context] {
            sqlx::query("INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)")
                .bind(scope).bind(tenant).execute(pool).await.unwrap();
        }
        sqlx::query("INSERT INTO pipeline.site_architect_execution_policies_v1
          (start_role,context_key,tenant_id,principal_id,revision,allowed_effects,max_source_bytes,max_effect_dispatches,max_run_seconds,max_voyage_run_cost_micros)
          VALUES($1::name,$2,$3,'ci-native-principal',1,ARRAY['postgres.graph.site.prepare'],524288,1,600,0)")
          .bind(&start_role).bind(&context).bind(tenant).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO site.site_scopes
          (scope_signature,market,locale,subject_kind,site_key,topic_key,context_key)
          VALUES ($1,'global','en','topic',$2,'shared',$3)",
        )
        .bind(&signature)
        .bind(site)
        .bind(&topic_context)
        .execute(pool)
        .await
        .unwrap();

        // Write the CMS inputs as fixture data. The real source operation
        // derives all graph identities, evidence edges and the sealed receipt.
        let media_block = |block: &str, media: &str| {
            json!({"key":block,"evidence":[],"body":{"kind":"media",
            "media":{"storage_key":media,"content_hash":"a".repeat(64)}}})
        };
        let binding = |media: &str| {
            json!({"asset_key":media,"revision":1,"variant":"original",
            "storage_key":media,"content_hash":"a".repeat(64)})
        };
        let mut cms_pages = vec![
            (
                page.clone(),
                old_url.clone(),
                vec![
                    media_block("z-control", "shared-control"),
                    json!({"key":"link","evidence":[],"body":{"target":{"kind":"page","page_key":page}}}),
                ],
                vec![binding("shared-control")],
            ),
            (
                target.clone(),
                format!("/{site}/target/"),
                Vec::new(),
                Vec::new(),
            ),
        ];
        let mut expected = BTreeSet::from([
            (
                page.clone(),
                "block:z-control".into(),
                GraphRelationV1::DependsOn,
            ),
            (
                "block:z-control".into(),
                "shared-control".into(),
                GraphRelationV1::UsesMedia,
            ),
            (
                page.clone(),
                "block:link".into(),
                GraphRelationV1::DependsOn,
            ),
        ]);
        let mut expected_excluded = BTreeSet::from([target.clone()]);
        let filler_count = (count - 3) / 2;
        let blocks_per_page = editorial_core::cms_content::MAX_CONTENT_BLOCKS;
        for start in (0..filler_count).step_by(blocks_per_page) {
            let key = format!("{site}-filler-{start:05}");
            let mut blocks = Vec::new();
            for n in start..(start + blocks_per_page).min(filler_count) {
                let block = format!("filler-{n:05}");
                let block_key = format!("block:{block}");
                expected.insert((key.clone(), block_key.clone(), GraphRelationV1::DependsOn));
                expected.insert((
                    block_key,
                    "shared-filler".into(),
                    GraphRelationV1::UsesMedia,
                ));
                blocks.push(media_block(&block, "shared-filler"));
            }
            expected_excluded.insert(key.clone());
            cms_pages.push((
                key,
                format!("/{site}/filler-{start:05}/"),
                blocks,
                vec![binding("shared-filler")],
            ));
        }
        assert_eq!(expected.len(), count);
        for (key, path, body, media) in &cms_pages {
            sqlx::query("INSERT INTO site.page_nodes
                (page_node_key,scope_signature,page_type_key,dominant_intent,canonical_slug,canonical_url_path,lifecycle_state)
                VALUES($1,$2,'detail_page','informational',$1,$3,'published')")
                .bind(key).bind(&signature).bind(path).execute(pool).await.unwrap();
            let revision = format!("{key}-r1");
            sqlx::query("INSERT INTO site.cms_page_revisions
                (revision_id,page_node_key,title,h1,revision_status,body_payload,media_bindings,
                 authored_schema_revision,authored_number,authored_principal,authored_run_id,authored_instance,
                 authored_dispatch_key,authored_input_sha256,revision_reason)
                VALUES($1,$2,'D4 fixture','D4 fixture','approved',$3,$4,1,1,'ci-native-principal',$5,$2,
                       repeat('a',64),repeat('b',64),'Stored snapshot fixture')")
                .bind(&revision).bind(key).bind(sqlx::types::Json(json!({"title":"D4 fixture","blocks":body})))
                .bind(sqlx::types::Json(media)).bind(cms_run).execute(pool).await.unwrap();
            sqlx::query("INSERT INTO site.cms_pages
                (page_node_key,scope_signature,canonical_url_path,locale_code,page_type_key,dominant_intent_key,cms_document_id,current_revision_id,current_status)
                VALUES($1,$2,$3,'en','detail_page','informational',$1,$4,'approved')")
                .bind(key).bind(&signature).bind(path).bind(&revision).execute(pool).await.unwrap();
        }

        let literal = |value: Value| InlinePureSource::Literal {
            payload: serde_json::to_vec(&value).unwrap(),
        };
        let source = |id: &str| InlinePureRecipeStep {
            id: id.into(),
            operation: PrepareSiteGraphV2::contract().reference,
            after: Default::default(),
            inputs: BTreeMap::from([(
                "input".into(),
                literal(json!({"scope":{"tenant_id":tenant,"site_key":site}})),
            )]),
        };
        let evaluation =
            |id: &str, operation: &str, source: &str, selection: Value| InlinePureRecipeStep {
                id: id.into(),
                operation: OperationRef {
                    id: operation.into(),
                    revision: 2,
                },
                after: Default::default(),
                inputs: BTreeMap::from([
                    (
                        "snapshot".into(),
                        InlinePureSource::Produced {
                            step: source.into(),
                            port: "output".into(),
                        },
                    ),
                    ("selection".into(), literal(selection)),
                ]),
            };
        let page_id =
            |key: &str| json!({"kind":"page_revision","key":key,"revision":format!("{key}-r1")});
        let media_id = |key: &str| {
            json!({"kind":"media","key":key,"revision":
            format!("1:{}",owner_content_hash(b"\"original\""))})
        };
        let topic = KnowledgeScopeV1 {
            tenant_id: tenant.into(),
            site_key: site.into(),
            topic_key: "shared".into(),
        };
        let topic_id = json!({"kind":"topic","key":"shared","revision":owner_content_hash(&serde_json::to_vec(&topic).unwrap())});
        let impact = |hops| json!({"max_hops":hops,"change":{"kind":"file","basis":media_id("shared-control")}});
        let recipe = InlinePureRecipe {
            steps: vec![
                source("d4-source"),
                evaluation(
                    "impact",
                    "publishing.rebuild_impact.detect",
                    "d4-source",
                    impact(4),
                ),
                evaluation(
                    "shallow",
                    "publishing.rebuild_impact.detect",
                    "d4-source",
                    impact(1),
                ),
                evaluation(
                    "links",
                    "planning.links.recommend",
                    "d4-source",
                    json!({
                        "source":page_id(&page),
                        "paragraph":{"block_key":"link","text":"Local target and foreign target.","zone":"body"},
                        "candidates":[
                            {"target":page_id(&target),"eligibility":"available","topic":topic_id,"anchor":"Local target"},
                            {"target":page_id(&other_target),"eligibility":"available","topic":topic_id,"anchor":"foreign target"}
                        ],"max_proposals":2
                    }),
                ),
            ],
        };
        let start = |id: Uuid, recipe: &InlinePureRecipe| {
            compile_unadmitted_inline_recipe(routes, tenant, &id.to_string(), recipe)
                .unwrap()
                .0
        };
        let launch = async |run_id: Uuid,
                            run: &operation_protocol::OperationDagRunV6,
                            start_bytes: &[u8]| {
            assert!(sqlx::query_scalar::<_, bool>(
                "SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)"
            )
            .bind(run_id)
            .bind(&context)
            .bind("ci-native-principal")
            .bind(start_bytes)
            .fetch_one(policy)
            .await
            .unwrap());
            client
                .start_workflow(
                    UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
                    RawValue::from_value(run, &PayloadConverter::serde_json()),
                    WorkflowStartOptions::new(
                        OPERATION_DAG_PARENT_QUEUE_V2,
                        operation_dag_parent_workflow_id_v2(&run_id.to_string()),
                    )
                    .build(),
                )
                .await
                .unwrap()
        };
        let run_id = Uuid::new_v4();
        let run = start(run_id, &recipe);
        let start_bytes = serde_json::to_vec(&run).unwrap();
        let handle = launch(run_id, &run, &start_bytes).await;
        let receipt: OperationDagReceiptV1 = timeout(
            Duration::from_secs(180),
            handle.get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .unwrap()
        .unwrap_or_else(|err| panic!("stored {count}-dependency workflow failed: {err:?}"))
        .to_value(&PayloadConverter::serde_json());
        let output =
            |step: &str| &receipt.owner_results[&step.into()].outputs[&"output".into()].payload;
        let reference: GraphSnapshotV1 = serde_json::from_slice(output("d4-source")).unwrap();
        assert_eq!(reference.coverage, GraphCoverageV1::StoredRevision);

        let (stored, parent_run, input): (Vec<u8>, String, Vec<u8>) = sqlx::query_as(
            "SELECT snapshot_bytes,parent_run,input_bytes FROM pipeline.knowledge_graph_receipts_v1 WHERE run_id=$1",
        ).bind(run_id).fetch_one(pool).await.unwrap();
        let full = reference
            .resolve_receipt(serde_json::from_slice(&stored).unwrap(), tenant)
            .unwrap();
        let actual: BTreeSet<_> = full
            .edges
            .iter()
            .filter(|edge| {
                matches!(
                    edge.relation,
                    GraphRelationV1::DependsOn | GraphRelationV1::UsesMedia
                )
            })
            .map(|edge| {
                assert_eq!(edge.evidence, GraphEvidenceV1::Confirmed);
                (edge.from.key.clone(), edge.to.key.clone(), edge.relation)
            })
            .collect();
        assert_eq!(actual, expected);
        let use_index = full
            .edges
            .iter()
            .position(|edge| edge.from.key == "block:z-control" && edge.to.key == "shared-control")
            .unwrap();
        let dep_index = full
            .edges
            .iter()
            .position(|edge| edge.from.key == page && edge.to.key == "block:z-control")
            .unwrap();
        assert_ne!(use_index / 512, dep_index / 512);
        let transport_page = |index: usize| {
            let edge = serde_json::to_vec(&full.edges[index]).unwrap();
            stored
                .windows(edge.len())
                .position(|bytes| bytes == edge)
                .unwrap()
                / OWNER_ARTIFACT_PAGE_BYTES
        };
        assert_ne!(transport_page(use_index), transport_page(dep_index));

        let live_url: String = sqlx::query_scalar(
            "SELECT canonical_url_path FROM site.page_nodes WHERE page_node_key=$1",
        )
        .bind(&page)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(live_url, format!("{old_url}moved/"));

        let report: Value = serde_json::from_slice(output("impact")).unwrap();
        assert_eq!(report["coverage"], json!({"kind":"whole_revision"}));
        assert_eq!(report["revision"], json!(full.projection));
        assert_eq!(report["hypotheses"], json!([]));
        assert_eq!(report["unknown"], json!([]));
        assert_eq!(report["confirmed"].as_array().unwrap().len(), 1);
        assert_eq!(report["confirmed"][0]["page"]["url"], old_url);
        assert_eq!(report["confirmed"][0]["paths"].as_array().unwrap().len(), 1);
        assert_eq!(
            report["confirmed"][0]["paths"][0]["edges"],
            json!([full.edges[use_index], full.edges[dep_index]])
        );
        let excluded = report["excluded"].as_array().unwrap();
        assert_eq!(excluded.len(), expected_excluded.len());
        assert_eq!(
            excluded
                .iter()
                .map(|value| value["id"]["key"].as_str().unwrap().to_owned())
                .collect::<BTreeSet<_>>(),
            expected_excluded
        );

        let shallow: Value = serde_json::from_slice(output("shallow")).unwrap();
        assert_eq!(shallow["unknown"], json!(["depth_limit"]));
        assert_eq!(shallow["confirmed"], json!([]));
        assert_eq!(shallow["excluded"], json!([]));
        let links: Value = serde_json::from_slice(output("links")).unwrap();
        assert_eq!(links["proposals"].as_array().unwrap().len(), 1);
        assert_eq!(links["proposals"][0]["source"]["url"], old_url);
        assert_eq!(links["proposals"][0]["target"]["id"], page_id(&target));

        let owner = &receipt.owner_results[&"impact".into()];
        let child = client.get_workflow_handle::<UntypedWorkflow>(owner_child_workflow_id_v2(
            &owner.dispatch_execution_key,
        ));
        let history = child
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .to_json()
            .await
            .unwrap();
        let scheduled = scheduled_temporal_activities(&history);
        assert!(
            scheduled.len() > 1
                && scheduled
                    .iter()
                    .all(|activity| activity == READ_OWNER_ARTIFACT_PAGE_V1),
            "stored graph delivery must use bounded Activity pages: {scheduled:?}, bytes={}",
            stored.len()
        );
        let events = child
            .fetch_history(WorkflowFetchHistoryOptions::builder().build())
            .into_events()
            .await
            .unwrap();
        let pages: Vec<OwnerArtifactPageV1> = events
            .iter()
            .filter_map(|event| match &event.attributes {
                Some(Attributes::ActivityTaskCompletedEventAttributes(a)) => {
                    let payload = &a.result.as_ref().unwrap().payloads[0].data;
                    assert!(payload.len() < operation_protocol::DAG_MAX_RESULT_BYTES);
                    Some(serde_json::from_slice(payload).unwrap())
                }
                _ => None,
            })
            .collect();
        assert_eq!(pages.len(), scheduled.len());
        let mut reassembled = OwnerArtifactPagesV1::default();
        for page in pages.iter().rev().chain(pages.first()) {
            reassembled.insert(page.clone()).unwrap();
        }
        assert_eq!(reassembled.finish().unwrap(), stored);
        let mut incomplete = OwnerArtifactPagesV1::default();
        for page in &pages[1..] {
            incomplete.insert(page.clone()).unwrap();
        }
        assert!(incomplete.finish().is_err());
        if let Some(previous) = previous_page.replace(pages[0].clone()) {
            let mut mixed = OwnerArtifactPagesV1::default();
            mixed.insert(previous).unwrap();
            assert!(mixed.insert(pages[1].clone()).is_err());
        }

        if count == 513 {
            let stale_similarity = GraphSimilarityResultV1 {
                projection: full.projection.clone(),
                selection: GraphSimilaritySelectionV1 {
                    metric: GraphSimilarityMetricV1::Jaccard,
                    relations: BTreeSet::from([GraphRelationV1::UsesMedia]),
                    include_candidates: false,
                    minimum_degree: 1,
                    cutoff_millis: 500,
                    top_k: 5,
                    top_n: 10,
                },
                gds_version: "2026.10.2".into(),
                selected_edges: 0,
                estimated_algorithm_bytes_max: 0,
                pairs: Vec::new(),
            };
            stale_similarity.validate(tenant).unwrap();
            let refused = [
                (
                    "publishing.rebuild_impact.detect",
                    "graph.projection_incomplete",
                    json!({"max_hops":4,"change":{"kind":"file","basis":media_id("inaccessible")}}),
                ),
                (
                    "planning.links.recommend",
                    "graph.invalid_snapshot",
                    json!({
                        "source":page_id(&page),
                        "paragraph":{"block_key":"link","text":"Local target.","zone":"body"},
                        "candidates":[],"max_proposals":2,"similarity":stale_similarity
                    }),
                ),
            ];
            for (operation, code, selection) in refused {
                let recipe = InlinePureRecipe {
                    steps: vec![
                        source("fresh"),
                        evaluation("refused", operation, "fresh", selection),
                    ],
                };
                let id = Uuid::new_v4();
                let run = start(id, &recipe);
                let handle = launch(id, &run, &serde_json::to_vec(&run).unwrap()).await;
                assert!(timeout(
                    Duration::from_secs(90),
                    handle.get_result(WorkflowGetResultOptions::default())
                )
                .await
                .unwrap()
                .is_err());
                let events = handle
                    .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .into_events()
                    .await
                    .unwrap();
                let execution = events
                    .iter()
                    .rev()
                    .find_map(|event| match &event.attributes {
                        Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a)) => a
                            .workflow_execution
                            .as_ref()
                            .filter(|x| x.workflow_id.starts_with("alegria-owner-operation-v2-")),
                        _ => None,
                    })
                    .unwrap();
                let child_history = client
                    .get_workflow_handle::<UntypedWorkflow>(execution.workflow_id.clone())
                    .fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .to_json()
                    .await
                    .unwrap();
                assert_owner_failure_code(&child_history, code);
                eprintln!("CI_STAGE4_D4_REFUSAL=PASS operation={operation} code={code}");
            }
        }

        let key = &receipt.owner_results[&"d4-source".into()].dispatch_execution_key;
        let receipt_run = || KnowledgeSchemaRun {
            run_id,
            instance: "d4-source",
            parent_run: &parent_run,
            parent_start: &start_bytes,
            input_bytes: &input,
            tenant_id: tenant,
        };
        assert!(
            read_site_graph_receipt_page(receipt_reader, receipt_run(), key, 0)
                .await
                .is_ok()
        );
        assert_eq!(
            read_site_graph_receipt_page(foreign_reader, receipt_run(), key, 0)
                .await
                .err(),
            Some(KnowledgeSchemaFailureV1::AdmissionDenied)
        );
        sqlx::query(
            "UPDATE pipeline.site_architect_execution_policies_v1
          SET enabled=false,revision=revision+1 WHERE start_role=$1::name AND context_key=$2",
        )
        .bind(&start_role)
        .bind(&context)
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(
            read_site_graph_receipt_page(receipt_reader, receipt_run(), key, 0)
                .await
                .err(),
            Some(KnowledgeSchemaFailureV1::AdmissionDenied)
        );

        // Replay after the route change and revocation. Temporal already
        // recorded the admitted bytes, so replay can only use that revision.
        fs::write(history_path, history).unwrap();
        let replay = Command::new(owner_bin)
            .arg("--replay-history")
            .arg(history_path)
            .env("WORKER_BUILD_ID", build)
            .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH", catalog)
            .output()
            .unwrap();
        assert!(
            replay.status.success(),
            "stored graph replay failed: {}",
            String::from_utf8_lossy(&replay.stderr)
        );
        assert!(String::from_utf8_lossy(&replay.stdout)
            .contains("CI_TEMPORAL_SEO_STEPS_PURE_OWNER_REPLAY=PASS"));
        eprintln!("CI_STAGE4_D4=PASS dependencies={count} bytes={} pages={} exact_impact_links_depth cross_site revoked replay",
            stored.len(), pages.len());
    }
    sqlx::raw_sql(
        "DROP TRIGGER ci_d4_move_live_route ON pipeline.knowledge_graph_receipts_v1;
                   DROP FUNCTION public.ci_d4_move_live_route();",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn verify_native_graph_composition(
    pool:&sqlx::PgPool,policy:&sqlx::PgPool,client:&Client,temporal:&TemporalHarness,
    routes:&operation_protocol::TrustedRouteCatalog,bin:&std::path::Path,build:&str,
    catalog:&std::path::Path,history_path:&std::path::Path,graph_url:&str,history_url:&str,
    tenant:&str,context:&str,scope:&truth_domain::knowledge_model::KnowledgeScopeV1,
    saved:&projection_contracts::graph::GraphSnapshotV1,
    current:&projection_contracts::graph::GraphSnapshotV1,
    inventory:&projection_contracts::graph::GraphSnapshotV1,
) {
    use operation_protocol::{
        compile_unadmitted_inline_recipe,InlinePureRecipe,InlinePureRecipeStep,InlinePureSource,
        Operation,OperationDagReceiptV1,OperationRef,operation_dag_parent_workflow_id_v2,
        owner_child_workflow_id_v2,OPERATION_DAG_PARENT_QUEUE_V2,OPERATION_DAG_PARENT_TYPE_V2,
    };
    use postgres_store::knowledge_graph::{PrepareKnowledgeGraph,PrepareKnowledgeGraphV1};
    use projection_contracts::graph::{*, stage4::{GraphNeighborhoodV2,ReadGraphNeighborhoodV2}};
    use std::collections::{BTreeMap,BTreeSet};
    use temporalio_common::data_converters::{PayloadConverter,RawValue};
    use testcontainers::{core::{IntoContainerPort,WaitFor},runners::AsyncRunner,GenericImage,ImageExt};

    let container=GenericImage::new("neo4j","2026.10.2")
        .with_exposed_port(7687.tcp())
        .with_wait_for(WaitFor::message_on_stdout("Started."))
        .with_env_var("NEO4J_AUTH","neo4j/neo4j_password")
        .with_env_var("NEO4J_PLUGINS",r#"["apoc","graph-data-science"]"#)
        .with_env_var("NEO4J_dbms_security_procedures_unrestricted","apoc.*,gds.*")
        .start().await.unwrap();
    let uri=format!("127.0.0.1:{}",container.get_host_port_ipv4(7687.tcp()).await.unwrap());
    let command=||{
        let mut cmd=Command::new(bin);
        cmd.env("NEO4J_URI",&uri).env("NEO4J_USER","neo4j").env("NEO4J_PASSWORD","neo4j_password");
        cmd
    };
    let setup=command().arg("--install-schema").output().unwrap();
    assert!(setup.status.success(),"native graph schema installation failed: {}",String::from_utf8_lossy(&setup.stderr));
    assert!(String::from_utf8_lossy(&setup.stdout).contains("GRAPH_SCHEMA_INSTALL=PASS"));
    let mut worker=ChildGuard {child:command()
        .env("GRAPH_OWNER_DATABASE_URL",graph_url)
        .env("GRAPH_HISTORY_DATABASE_URL",history_url)
        .env("TEMPORAL_OPERATION_DAG_CATALOG_PATH",catalog)
        .env("WORKER_BUILD_ID",build)
        .env("TEMPORAL_URL",&temporal.temporal_url).env("TEMPORAL_NAMESPACE",&temporal.namespace)
        .env_remove("DATABASE_URL").spawn().unwrap()};
    let literal=|payload:Vec<u8>| InlinePureSource::Literal {payload};
    let produced=|step:&str| InlinePureSource::Produced {step:step.into(),port:"output".into()};
    let step=|id:&str,operation:OperationRef,inputs:BTreeMap<operation_protocol::PortId,InlinePureSource>|
        InlinePureRecipeStep {id:id.into(),operation,inputs,after:BTreeSet::new()};
    let changed=saved.nodes.iter().find(|n|n.id.kind==GraphNodeKindV1::SourceFragment).unwrap().id.clone();
    let selection=GraphImpactSelectionV1 {changed,max_hops:16,max_nodes:100,max_edges:100};
    let neighborhood=selection.neighborhood();
    let independent_projection=InlinePureRecipe {steps:vec![
        step("project",MaterializeGraphProjection::contract().reference,
            BTreeMap::from([("input".into(),literal(serde_json::to_vec(saved).unwrap()))])),
    ]};
    let stored=saved.stored_reference(tenant).unwrap();
    let stored_projection=InlinePureRecipe {steps:vec![
        step("project",MaterializeGraphProjection::contract().reference,
            BTreeMap::from([("input".into(),literal(serde_json::to_vec(&stored).unwrap()))])),
    ]};
    let independent_read=InlinePureRecipe {steps:vec![
        step("read",ReadGraphNeighborhood::contract().reference,BTreeMap::from([
            ("projection".into(),literal(serde_json::to_vec(&saved.projection).unwrap())),
            ("selection".into(),literal(serde_json::to_vec(&neighborhood).unwrap())),
        ])),
    ]};
    let mut independent_read_v2=independent_read.clone();
    independent_read_v2.steps[0].operation=ReadGraphNeighborhoodV2::contract().reference;
    let expected_snapshot=select_neighborhood(saved,&GraphNeighborhoodQueryV1 {
        projection:saved.projection.clone(),selection:neighborhood.clone(),
    },tenant).unwrap();
    let expected=GraphRevisionImpactResultV1::from_snapshot(expected_snapshot.clone(),selection.clone(),tenant).unwrap();
    assert!(!expected.analysis.confirmed_in_snapshot.is_empty());
    // Saved projections must remain reproducible. The composed recipe
    // starts from a fresh read that also includes the new Swiss fact.
    let current_snapshot=select_neighborhood(current,&GraphNeighborhoodQueryV1 {
        projection:current.projection.clone(),selection:neighborhood.clone(),
    },tenant).unwrap();
    let current_impact=GraphRevisionImpactResultV1::from_snapshot(
        current_snapshot.clone(),selection.clone(),tenant).unwrap();
    let independent_impact=InlinePureRecipe {steps:vec![
        step("impact",AnalyzeGraphImpact::contract().reference,BTreeMap::from([
            ("snapshot".into(),literal(serde_json::to_vec(&expected_snapshot).unwrap())),
            ("selection".into(),literal(serde_json::to_vec(&selection).unwrap())),
        ])),
    ]};
    let composed=InlinePureRecipe {steps:vec![
        step("source",PrepareKnowledgeGraph::contract().reference,
            BTreeMap::from([("input".into(),literal(serde_json::to_vec(&PrepareKnowledgeGraphV1 {scope:scope.clone()}).unwrap()))])),
        step("project",MaterializeGraphProjection::contract().reference,
            BTreeMap::from([("input".into(),produced("source"))])),
        step("read",ReadGraphNeighborhood::contract().reference,BTreeMap::from([
            ("projection".into(),produced("project")),
            ("selection".into(),literal(serde_json::to_vec(&neighborhood).unwrap())),
        ])),
        step("impact",AnalyzeGraphImpact::contract().reference,BTreeMap::from([
            ("snapshot".into(),produced("read")),
            ("selection".into(),literal(serde_json::to_vec(&selection).unwrap())),
        ])),
    ]};
    let analytics_recipe=|operation:OperationRef,selection:Vec<u8>| InlinePureRecipe {steps:vec![
        step("analytics",operation,BTreeMap::from([
            ("projection".into(),literal(serde_json::to_vec(&saved.projection).unwrap())),
            ("selection".into(),literal(selection)),
        ])),
    ]};
    let cites=BTreeSet::from([GraphRelationV1::Cites]);
    let cite_edges:Vec<_>=saved.edges.iter().filter(|e|e.relation==GraphRelationV1::Cites
        && e.evidence==GraphEvidenceV1::Confirmed).collect();
    // The verified fixture has one exact candidate citation shared by its
    // confirmed historical revisions. All other nodes are isolated in Cites.
    assert_eq!(cite_edges.len(),1);
    let mut connected=vec![cite_edges[0].from.clone(),cite_edges[0].to.clone()];
    connected.sort();
    let mut expected_groups:Vec<_>=saved.nodes.iter()
        .filter(|n|!connected.contains(&n.id)).map(|n|vec![n.id.clone()]).collect();
    expected_groups.push(connected);
    expected_groups.sort();
    let rank_selection=GraphPageRankSelectionV1 {
        relations:cites.clone(),include_candidates:false,top_k:100,damping_millis:850,max_iterations:20,
    };
    let similarity_selection=GraphSimilaritySelectionV1 {
        metric:GraphSimilarityMetricV1::Jaccard,relations:BTreeSet::from([GraphRelationV1::DerivedFrom]),
        include_candidates:false,minimum_degree:1,cutoff_millis:1000,top_k:10,top_n:100,
    };
    let rank=analytics_recipe(AnalyzeGraphPageRank::contract().reference,serde_json::to_vec(&rank_selection).unwrap());
    let similarity=analytics_recipe(AnalyzeGraphSimilarity::contract().reference,serde_json::to_vec(&similarity_selection).unwrap());
    let workspace_recipe=composed.clone();
    let mut cases=vec![("saved_projection",independent_projection),("stored_projection",stored_projection),("saved_read",independent_read),("saved_read_v2",independent_read_v2),
        ("saved_impact",independent_impact),("composed",composed),("pagerank",rank),("similarity",similarity)];
    for (name,algorithm) in [
        ("wcc",GraphCommunityAlgorithmV1::Wcc),("louvain",GraphCommunityAlgorithmV1::Louvain),
        ("leiden",GraphCommunityAlgorithmV1::Leiden {random_seed:19}),
    ] {
        cases.push((name,analytics_recipe(AnalyzeGraphCommunities::contract().reference,
            serde_json::to_vec(&GraphCommunitySelectionV1 {algorithm,relations:cites.clone(),include_candidates:false}).unwrap())));
    }
    // Materialize the independently prepared page inventory, then use
    // its exact revision in a separate links-discovery Workflow.
    let page_revision=|key:&str| inventory.nodes.iter().find(|n|
        n.id.kind==GraphNodeKindV1::PageRevision && n.id.key==key).unwrap().id.clone();
    let links_selection=GraphLinkCandidateSelectionV1 {
        source:page_revision("ci-topic-root"),
        eligible_targets:BTreeSet::from([page_revision("ci-topic-care")]),
        max_candidates:10,
    };
    let expected_links=discover_link_candidates(inventory,&links_selection,tenant).unwrap();
    assert!(!expected_links.link_absence_verified);
    assert!(inventory.edges.iter().any(|e|e.relation==GraphRelationV1::LinksTo
        && e.from.key==links_selection.source.key && e.to.key=="ci-topic-care"));
    assert!(expected_links.candidates.is_empty());
    let links_recipe=|selection:&GraphLinkCandidateSelectionV1| InlinePureRecipe {steps:vec![
        step("links",DiscoverGraphLinkCandidates::contract().reference,BTreeMap::from([
            ("projection".into(),literal(serde_json::to_vec(&inventory.projection).unwrap())),
            ("selection".into(),literal(serde_json::to_vec(selection).unwrap())),
        ])),
    ]};
    let mut forged_links=links_selection.clone();
    let mut missing=page_revision("ci-topic-care");
    missing.revision="missing-editorial-revision".into();
    forged_links.eligible_targets=BTreeSet::from([missing]);
    cases.push(("page_projection",InlinePureRecipe {steps:vec![
        step("project",MaterializeGraphProjection::contract().reference,
            BTreeMap::from([("input".into(),literal(serde_json::to_vec(inventory).unwrap()))])),
    ]}));
    cases.push(("saved_links",links_recipe(&links_selection)));
    cases.push(("forged_links",links_recipe(&forged_links)));
    // Test the same installed graph contracts with invalid wire payloads.
    let mut invalid_operations=BTreeSet::new();
    let invalid_cases=cases.iter().filter_map(|(_,recipe)| {
        if recipe.steps.len()!=1 || !invalid_operations.insert(recipe.steps[0].operation.clone()) {
            return None;
        }
        let mut invalid=(*recipe).clone();
        let port=if invalid.steps[0].operation==MaterializeGraphProjection::contract().reference {"input"} else {"selection"};
        *invalid.steps[0].inputs.get_mut(&operation_protocol::PortId::from(port)).unwrap()=literal(b"{}".to_vec());
        Some(("invalid_input",invalid))
    }).collect::<Vec<_>>();
    assert_eq!(invalid_operations.len(),8);
    cases.extend(invalid_cases);
    let mut replayed_validation=BTreeSet::new();
    // Also repeat the full composed path through a registered workspace.
    // The topic has no membership during the preceding direct-context cases.
    cases.push(("workspace_composed",workspace_recipe));
    for (case,recipe) in cases {
        let (name,start_context)=if case=="workspace_composed" {
            sqlx::raw_sql(include_str!("stage4_workspace_fixture.sql")).execute(pool).await.unwrap();
            ("composed","workspace|graph-integration")
        } else {(case,context)};
        let run_id=Uuid::new_v4();
        let (run,_)=compile_unadmitted_inline_recipe(routes,tenant,&run_id.to_string(),&recipe).unwrap();
        let start=serde_json::to_vec(&run).unwrap();
        assert!(sqlx::query_scalar::<_,bool>("SELECT pipeline.authorize_site_architect_local_run_v1($1,$2,$3,$4)")
            .bind(run_id).bind(start_context).bind("ci-native-principal").bind(&start)
            .fetch_one(policy).await.unwrap());
        let parent=operation_dag_parent_workflow_id_v2(&run_id.to_string());
        let handle=client.start_workflow(UntypedWorkflow::new(OPERATION_DAG_PARENT_TYPE_V2),
            RawValue::from_value(&run,&PayloadConverter::serde_json()),
            WorkflowStartOptions::new(OPERATION_DAG_PARENT_QUEUE_V2,parent).build()).await.unwrap();
        let completed=timeout(Duration::from_secs(120),
            handle.get_result(WorkflowGetResultOptions::default())).await.unwrap();
        if name=="invalid_input" {
            assert!(completed.is_err());
            let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
            let children=events.iter().filter_map(|e|match &e.attributes {
                Some(Attributes::ChildWorkflowExecutionStartedEventAttributes(a))=>
                    a.workflow_execution.as_ref().map(|x|x.workflow_id.clone()),
                _=>None,
            }).collect::<Vec<_>>();
            assert_eq!(children.len(),1);
            assert!(children[0].starts_with("alegria-owner-validate-v1-"));
            assert!(!events.iter().any(|e|matches!(&e.attributes,
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                    if a.workflow_id.starts_with("alegria-owner-operation-v2-"))));
            let child=client.get_workflow_handle::<UntypedWorkflow>(children[0].clone());
            let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build()).to_json().await.unwrap();
            assert!(scheduled_temporal_activities(&history).is_empty());
            assert_owner_failure_code(&history,"graph.wire_invalid");
            fs::write(history_path,history).unwrap();
            let replay=Command::new(bin).arg("--replay-history").arg(history_path).output().unwrap();
            assert!(replay.status.success(),"graph refusal replay failed: {}",String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_GRAPH_OWNER_REPLAY=PASS"));
            let operation=&run.plan.nodes[0].operation;
            gate_a_pg_evidence(operation,"invalid_input_validate_only_no_execution");
            gate_a_pg_evidence(operation,"typed_owner_diagnostic_readback");
            gate_a_pg_evidence(operation,"validate_only_readback_and_replay");
            continue;
        }
        if name=="forged_links" {
            assert!(completed.is_err(),"unknown page revision must be rejected");
            assert!(worker.child.try_wait().unwrap().is_none());
            eprintln!("CI_NATIVE_GRAPH_LINKS_FORGED=PASS missing_revision_denied");
            continue;
        }
        let receipt:OperationDagReceiptV1=completed
            .unwrap_or_else(|error| panic!("native graph acceptance {name} failed: {error:?}"))
            .to_value(&PayloadConverter::serde_json());
        Box::pin(observe_native_receipt(client,&receipt)).await;
        assert_eq!(receipt.order.len(),recipe.steps.len());
        assert_eq!(receipt.owner_results.len(),recipe.steps.len());
        if run.plan.nodes.len()==1 && replayed_validation.insert(run.plan.nodes[0].operation.clone()) {
            let parent_run=handle.describe(temporalio_client::WorkflowDescribeOptions::builder().build()).await.unwrap().run_id().to_owned();
            let events=handle.fetch_history(WorkflowFetchHistoryOptions::builder().build()).into_events().await.unwrap();
            let validations=events.iter().filter_map(|e|match &e.attributes {
                Some(Attributes::StartChildWorkflowExecutionInitiatedEventAttributes(a))
                    if a.workflow_id.starts_with("alegria-owner-validate-v1-")=>Some(a.workflow_id.as_str()),
                _=>None,
            }).collect::<Vec<_>>();
            assert_eq!(validations.len(),1);
            let validation=gate_a_validation_history(client,&run,&parent_run,validations[0]).await;
            fs::write(history_path,validation).unwrap();
            let replay=Command::new(bin).arg("--replay-history").arg(history_path).output().unwrap();
            assert!(replay.status.success(),"graph validation replay failed: {}",String::from_utf8_lossy(&replay.stderr));
            assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_GRAPH_OWNER_REPLAY=PASS"));
            gate_a_pg_evidence(&run.plan.nodes[0].operation,"validate_only_readback_and_replay");
        }
        let attestations:i64=sqlx::query_scalar(
            "SELECT count(*) FROM pipeline.site_architect_produced_inputs_v1 WHERE run_id=$1")
            .bind(run_id).fetch_one(pool).await.unwrap();
        assert_eq!(attestations,if name=="composed" {3} else {0});
        if name=="page_projection" {
            let actual:GraphRevisionV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:project:output".into()].payload).unwrap();
            assert_eq!(actual,inventory.projection);
        }
        if name=="saved_links" {
            let actual:GraphLinkCandidateResultV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:links:output".into()].payload).unwrap();
            assert_eq!(actual,expected_links);
            assert!(!actual.link_absence_verified);
            eprintln!("CI_NATIVE_GRAPH_LINKS=PASS independent_saved_revision existing_link_excluded");
        }
        if name=="saved_projection" || name=="stored_projection" || name=="composed" {
            let actual:GraphRevisionV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:project:output".into()].payload).unwrap();
            assert_eq!(&actual,if name=="composed" {&current.projection} else {&saved.projection});
        }
        if name=="saved_read" || name=="composed" {
            let actual:GraphSnapshotV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:read:output".into()].payload).unwrap();
            assert_eq!(&actual,if name=="composed" {&current_snapshot} else {&expected_snapshot});
        }
        if name=="saved_read_v2" {
            let actual:GraphNeighborhoodV2=serde_json::from_slice(
                &receipt.artifacts[&"produced:read:output".into()].payload).unwrap();
            assert_eq!(actual.dependency_snapshot.assemble(tenant).unwrap(),expected_snapshot);
            assert!(!actual.path_limit_reached);
            assert!(!actual.paths.is_empty());
        }
        if name=="saved_impact" || name=="composed" {
            let actual:GraphRevisionImpactResultV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:impact:output".into()].payload).unwrap();
            assert_eq!(&actual,if name=="composed" {&current_impact} else {&expected});
        }
        if name=="pagerank" {
            let actual:GraphPageRankResultV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:analytics:output".into()].payload).unwrap();
            actual.validate(tenant).unwrap();
            assert_eq!(actual.projection,saved.projection);
            assert_eq!(actual.selection,rank_selection);
            assert_eq!(actual.gds_version,"2026.10.2");
            assert_eq!(actual.selected_edges,1);
            assert_eq!(actual.top[0].node,cite_edges[0].to);
        }
        if name=="similarity" {
            let actual:GraphSimilarityResultV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:analytics:output".into()].payload).unwrap();
            actual.validate(tenant).unwrap();
            assert_eq!(actual.projection,saved.projection);
            assert_eq!(actual.selection,similarity_selection);
            assert_eq!(actual.gds_version,"2026.10.2");
            let knowledge:Vec<_>=saved.nodes.iter().filter(|n|n.id.kind==GraphNodeKindV1::Knowledge)
                .map(|n|n.id.clone()).collect();
            assert_eq!(knowledge.len(),2);
            assert!(actual.pairs.iter().any(|pair|pair.source==knowledge[0]
                && pair.target==knowledge[1] && pair.score==1.0));
            assert!(actual.pairs.iter().any(|pair|pair.source==knowledge[1]
                && pair.target==knowledge[0] && pair.score==1.0));
        }
        if ["wcc","louvain","leiden"].contains(&name) {
            let actual:GraphCommunityResultV1=serde_json::from_slice(
                &receipt.artifacts[&"produced:analytics:output".into()].payload).unwrap();
            actual.validate(tenant).unwrap();
            assert_eq!(actual.projection,saved.projection);
            assert_eq!(actual.gds_version,"2026.10.2");
            assert_eq!(actual.selected_edges,1);
            assert_eq!(actual.groups,expected_groups);
        }
        let instances:&[&str]=match name {
            "composed"=>&["project","read","impact"],
            "saved_projection"|"stored_projection"|"page_projection"=>&["project"],
            "saved_links"=>&["links"],
            "saved_read"|"saved_read_v2"=>&["read"],
            "saved_impact"=>&["impact"],
            _=>&["analytics"],
        };
        {
            for &instance in instances {
                let owner=&receipt.owner_results[&instance.into()];
                let id=owner_child_workflow_id_v2(&owner.dispatch_execution_key);
                let child=client.get_workflow_handle::<UntypedWorkflow>(id);
                let history=child.fetch_history(WorkflowFetchHistoryOptions::builder().build())
                    .to_json().await.unwrap();
                assert_eq!(scheduled_temporal_activities(&history),
                    vec!["execute_graph_owner_v1".to_string()]);
                fs::write(history_path,history).unwrap();
                let replay=Command::new(bin).arg("--replay-history").arg(history_path).output().unwrap();
                assert!(replay.status.success(),"graph replay failed: {}",String::from_utf8_lossy(&replay.stderr));
                assert!(String::from_utf8_lossy(&replay.stdout).contains("CI_TEMPORAL_GRAPH_OWNER_REPLAY=PASS"));
            }
        }
        if run.plan.nodes.len()==1 {
            gate_a_pg_evidence(&run.plan.nodes[0].operation,"execution_replay_after_typed_fixture_checks");
        }
        assert!(worker.child.try_wait().unwrap().is_none());
        eprintln!("CI_NATIVE_GRAPH_OWNER=PASS case={case} exact_history typed_receipt no_direct_data_transfer");
    }
}

// DBA-only fixture verifies relational storage, not native schema Start.
async fn verify_authored_schema_storage_constraints(pool: &sqlx::PgPool, tenant: &str, reader: &str) {
    use sqlx::types::Json;
    use truth_domain::knowledge_model::{
        CardinalityV1, KnowledgeSchemaV1, KnowledgeScopeV1, KnowledgeValueTypeV1, PredicateSpecV1,
    };
    use truth_domain::knowledge_schema_store::KnowledgeSchemaCommitRequestV1;

    let context = "topic|knowledge-fixture|products";
    sqlx::query(
        "INSERT INTO pipeline.tenant_context_ownership(context_key,tenant_id) VALUES($1,$2)",
    )
    .bind(context)
    .bind(tenant)
    .execute(pool)
    .await
    .unwrap();
    let mut schema = KnowledgeSchemaV1 {
        scope: KnowledgeScopeV1 {
            tenant_id: tenant.into(),
            site_key: "knowledge-fixture".into(),
            topic_key: "products".into(),
        },
        schema_key: "catalog".into(),
        revision: 1,
        entity_types: vec!["table".into()],
        units: Vec::new(),
        applicability_dimensions: Vec::new(),
        predicates: vec![PredicateSpecV1 {
            key: "material".into(),
            subject_type: "table".into(),
            value_type: KnowledgeValueTypeV1::Text,
            cardinality: CardinalityV1::Single,
            applicability_dimensions: Vec::new(),
            global_allowed: true,
        }],
    };
    let request = KnowledgeSchemaCommitRequestV1 {
        expected_revision: 0,
        schema: schema.clone(),
    };
    assert!(request.validate(tenant).is_ok());
    assert!(request.validate("foreign-tenant").is_err());
    let insert = "INSERT INTO kb.knowledge_schema_revisions_v1
                  (context_key,schema_key,revision,schema_doc) VALUES($1,'catalog',$2,$3)";
    sqlx::query(insert)
        .bind(context)
        .bind(1_i64)
        .bind(Json(&schema))
        .execute(pool)
        .await
        .unwrap();
    schema.revision = 3;
    assert!(sqlx::query(insert)
        .bind(context)
        .bind(3_i64)
        .bind(Json(&schema))
        .execute(pool)
        .await
        .is_err());
    schema.revision = 2;
    schema.scope.tenant_id = "foreign-tenant".into();
    assert!(sqlx::query(insert)
        .bind(context)
        .bind(2_i64)
        .bind(Json(&schema))
        .execute(pool)
        .await
        .is_err());
    schema.scope.tenant_id = tenant.into();
    schema.predicates[0].cardinality = CardinalityV1::Multiple;
    sqlx::query(insert)
        .bind(context)
        .bind(2_i64)
        .bind(Json(&schema))
        .execute(pool)
        .await
        .unwrap();
    let stored: Vec<Json<KnowledgeSchemaV1>> = sqlx::query_scalar(
        "SELECT schema_doc FROM kb.knowledge_schema_revisions_v1
         WHERE context_key=$1 ORDER BY revision",
    )
    .bind(context)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].0.predicates[0].cardinality, CardinalityV1::Single);
    assert_eq!(stored[1].0, schema);
    assert!(sqlx::query("DELETE FROM kb.knowledge_schema_revisions_v1 WHERE context_key=$1")
        .bind(context)
        .execute(pool)
        .await
        .is_err());
    let allowed: bool = sqlx::query_scalar(
        "SELECT has_function_privilege($1,
          'pipeline.read_knowledge_schema_v2(uuid,text,bytea,bytea,text)','EXECUTE')",
    )
    .bind(reader)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(!allowed);
    eprintln!("CI_AUTHORED_KNOWLEDGE_SCHEMA_STORAGE=PASS revisions=2");
}
