//! Each row links the Rust operation to its SQL privilege and typed handler.
//! The table also drives validation, schema export and execution. Keep the
//! order stable so the owner export remains reproducible.
use super::InvocationFailure;
use super::{
    decode_input, schema_for, Access, Execution, Failure, KnowledgeSchemaOwner, Registration,
};
use anyhow::Result;
use editorial_core::astro_snapshot::pinned::ReadSnapshot;
use operation_protocol::{Operation, OwnerResultV1, DAG_MAX_INPUT_BYTES};
use planning_contracts::page_route::{CommitPageRoute, ReadPageRoute};
use planning_contracts::site_architecture::{
    CommitPlanV2, CommitRouteV2, ReadInventoryV2, ReadPlanV2,
};
use planning_contracts::site_identity::{CreateSiteProject, EditSiteProject};
use planning_contracts::site_inventory::ReadSiteInventory;
use planning_contracts::site_plan_read::ReadSitePlan;
use planning_contracts::site_plan_upload::UploadSitePlan;
use planning_contracts::site_project::{
    CommitSiteProject, CommitSiteTopic, CommitSiteTopicV2, ListSiteProjects, ListSiteTopics,
};
use postgres_store::{
    knowledge_graph::{
        compare_saved_graph_revisions, compare_saved_graph_revisions_v2, prepare_knowledge_graph,
        prepare_page_inventory, prepare_site_graph, prepare_topic_graph,
        stage4::{prepare_site_graph_v2, CompareGraphRevisionsV2, PrepareSiteGraphV2},
        CompareGraphRevisions, PrepareKnowledgeGraph, PreparePageInventory, PrepareSiteGraph,
        PrepareTopicGraph,
    },
    knowledge_schema_store::{
        commit_candidate, commit_dictionary, commit_research_question, commit_source_policy,
        commit_verified_knowledge, prepare_source_embeddings, prepare_source_rerank,
        query_expert_decisions, query_research_questions, read, read_admissibility, read_candidate,
        read_dictionary, read_source_catalog, read_source_fragment_decision, read_source_matrix,
        read_source_policy, read_verified_knowledge, record_candidate_expert_decision,
        record_source_fragment_decision, review_source_search, review_source_search_v2,
        search_verified_knowledge, KnowledgeSchemaRun,
    },
    site_project::{
        commit_page_route, commit_site_project, commit_site_topic, commit_site_topic_v2,
        create_site_project, edit_site_project, list_site_projects, list_site_topics,
        read_page_route, read_site_inventory, read_site_plan,
    },
};
use sqlx::PgPool;
use temporalio_sdk::activities::ActivityError;
use truth_domain::authored_source::{
    ImportAuthoredSource, ImportSuppliedOffice, ImportSuppliedPdf,
};
use truth_domain::knowledge_candidate_store::{
    AssessKnowledgeAdmissibility, CommitKnowledgeCandidate, CommitVerifiedKnowledge,
    QueryExpertDecisions, ReadKnowledgeCandidate, RecordCandidateExpertDecision,
};
use truth_domain::knowledge_entities::{CommitEntityDictionary, ReadEntityDictionary};
use truth_domain::knowledge_schema_store::{CommitKnowledgeSchema, ReadKnowledgeSchema};
use truth_domain::research_questions::{CommitResearchQuestion, QueryResearchQuestions};
use truth_domain::source_catalog::ReadSourceCatalog;
use truth_domain::source_fragment_decisions::{
    ReadSourceFragmentDecision, RecordSourceFragmentDecision,
};
use truth_domain::source_policy::{CommitSourcePolicy, ReadSourcePolicy};
use truth_domain::source_search_review::ReviewSourceSearchV2;
use truth_domain::vector_rerank::PrepareSourceRerank;
use truth_domain::vector_similarity::ReadSourceMatrix;
use truth_domain::vector_sources::{PrepareSourceEmbeddings, ReviewSourceSearch};
use truth_domain::verified_knowledge_read::{ReadVerifiedKnowledge, SearchVerifiedKnowledge};

use super::super::cms_content_owner::batch::*;
use super::super::cms_content_owner::reads::*;
use super::super::cms_content_owner::{
    commit_content, compare_content, list_content_history, list_review_history, read_content,
    review_content, select_approved_content, CommitCmsContent, CompareCmsContent,
    ListCmsContentHistory, ListCmsReviewHistory, ReadCmsContent, ReviewCmsContent,
    SelectApprovedCmsContent,
};

use super::super::media_library_owner::versions::{
    filter_media, locate_media, register_media, FilterMedia, LocateMedia, RegisterMedia,
};
use super::super::media_library_owner::{
    commit_media, list_media, read_media, read_media_usage, CommitMediaLibrary, ListMediaLibrary,
    ReadMediaLibrary, ReadMediaUsage,
};

use super::super::site_design_owner::{
    commit_assignments, commit_design, list_design_history, read_design, resolve_design,
    CommitDesignAssignments, CommitSiteDesign, ListSiteDesignHistory, ReadSiteDesign,
    ResolveDesign,
};

use truth_domain::knowledge_editions::*;
knowledge_operations! {
    ImportMaterial: Writer => transaction(KnowledgeSchemaOwner::import_material),
        "pipeline.import_authored_source_v1(uuid,text,bytea,bytea,text,text,text,integer)";
    SaveSchema: Writer => transaction(KnowledgeSchemaOwner::save_schema),
        "pipeline.commit_knowledge_schema_v2(uuid,text,bytea,bytea,text,text)";
    SaveDictionary: Writer => keyed(save_dictionary),
        "pipeline.write_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text,text,boolean)";
    SavePolicy: Writer => keyed(save_policy),
        "pipeline.commit_source_policy_v1(uuid,text,bytea,bytea,text,text)";
    SaveCandidate: Writer => keyed(save_candidate),
        "pipeline.write_knowledge_candidate_v1(uuid,text,bytea,bytea,text,text,boolean)";
    SaveQuestion: Writer => keyed(save_question),
        "pipeline.commit_research_question_v1(uuid,text,bytea,bytea,text,text)";
    SaveVerified: Writer => keyed(save_verified),
        "pipeline.write_verified_knowledge_v1(uuid,text,bytea,bytea,text,text,boolean)";
    BrowseEvidence: Reader => read(postgres_store::knowledge_windows::browse_evidence),
        "pipeline.read_knowledge_window_v2(uuid,text,bytea,bytea,text,text)";
    BrowseKnowledge: Reader => read(postgres_store::knowledge_windows::browse_knowledge),
        "pipeline.read_knowledge_window_v2(uuid,text,bytea,bytea,text,text)";
    BrowseQuestions: Reader => read(postgres_store::knowledge_windows::browse_questions),
        "pipeline.read_knowledge_window_v2(uuid,text,bytea,bytea,text,text)";


    // Media
    RegisterMedia: Writer => keyed(register_media),
        "pipeline.commit_media_library_v2(uuid,text,bytea,bytea,text,text)";
    FilterMedia: Reader => read(filter_media),
        "pipeline.list_media_library_v2(uuid,text,bytea,bytea,text)";
    LocateMedia: Reader => read(locate_media),
        "pipeline.read_media_usage_v2(uuid,text,bytea,bytea,text)";
    CommitMediaLibrary: Writer => keyed(commit_media),
        "pipeline.commit_media_library_v1(uuid,text,bytea,bytea,text,text)";
    ReadMediaLibrary: Reader => read(read_media),
        "pipeline.read_media_library_v1(uuid,text,bytea,bytea,text)";
    ListMediaLibrary: Reader => read(list_media),
        "pipeline.list_media_library_v1(uuid,text,bytea,bytea,text)";
    ReadMediaUsage: Reader => read(read_media_usage),
        "pipeline.read_media_usage_v1(uuid,text,bytea,bytea,text)";

    ReadSnapshot: Reader => keyed(super::snapshot::pin),
        "pipeline.pin_astro_snapshot_v1(uuid,text,bytea,bytea,text,text,text)";

    // Design
    CommitDesignAssignments: Writer => keyed(commit_assignments),
        "pipeline.commit_site_design_v2(uuid,text,bytea,bytea,text,text,jsonb)";
    ResolveDesign: Reader => read(resolve_design),
        "pipeline.resolve_site_design_v1(uuid,text,bytea,bytea,text)";
    CommitSiteDesign: Writer => keyed(commit_design),
        "pipeline.commit_site_design_v1(uuid,text,bytea,bytea,text,text)";
    ReadSiteDesign: Reader => read(read_design),
        "pipeline.read_site_design_v1(uuid,text,bytea,bytea,text)";
    ListSiteDesignHistory: Reader => read(list_design_history),
        "pipeline.list_site_design_history_v1(uuid,text,bytea,bytea,text)";

    // Editorial content
    ContentHistoryV2: Reader => read(list_cms_content_history_v2),
        "pipeline.list_cms_content_history_v2(uuid,text,bytea,bytea,text)";
    ReviewHistoryV2: Reader => read(list_cms_content_review_history_v2),
        "pipeline.list_cms_content_review_history_v2(uuid,text,bytea,bytea,text)";
    CompareSavedContent: Reader => read(compare_saved_content_v1),
        "pipeline.compare_saved_content_v1(uuid,text,bytea,bytea,text)";
    CommitContentBatch: Writer => keyed(commit_content_batch),
        "pipeline.commit_cms_content_v2(uuid,text,bytea,bytea,text,text,jsonb)";
    RequestContentReview: Writer => keyed(request_content_review),
        "pipeline.request_cms_review_v1(uuid,text,bytea,bytea,text,text)";
    DecideContentReview: Writer => keyed(decide_content_review),
        "pipeline.review_cms_content_v2(uuid,text,bytea,bytea,text,text)";
    CommitCmsContent: Writer => keyed(commit_content),
        "pipeline.commit_cms_content_v1(uuid,text,bytea,bytea,text,text,boolean,jsonb)";
    ReadCmsContent: Reader => read(read_content),
        "pipeline.read_cms_content_v1(uuid,text,bytea,bytea,text)";
    ListCmsContentHistory: Reader => read(list_content_history),
        "pipeline.list_cms_content_history_v1(uuid,text,bytea,bytea,text)";
    ReviewCmsContent: Writer => keyed(review_content),
        "pipeline.review_cms_content_v1(uuid,text,bytea,bytea,text,text)";
    CompareCmsContent: Reader => read(compare_content),
        "pipeline.read_cms_content_comparison_v1(uuid,text,bytea,bytea,text)";
    ListCmsReviewHistory: Reader => read(list_review_history),
        "pipeline.list_cms_content_review_history_v1(uuid,text,bytea,bytea,text)";
    SelectApprovedCmsContent: Reader => read(select_approved_content),
        "pipeline.select_cms_authored_approved_v1(uuid,text,bytea,bytea,text)";

    // Projects, topics and site plans
    CreateSiteProject: Writer => keyed(create_site_project),
        "pipeline.create_site_project_v1(uuid,text,bytea,bytea,text,text)";
    EditSiteProject: Writer => keyed(edit_site_project),
        "pipeline.commit_site_project_v2(uuid,text,bytea,bytea,text,text)";
    CommitSiteProject: Writer => keyed(commit_site_project),
        "pipeline.commit_site_project_v1(uuid,text,bytea,bytea,text,text)";
    ListSiteProjects: Reader => read(list_site_projects),
        "pipeline.list_site_projects_v1(uuid,text,bytea,bytea,text)";
    CommitSiteTopic: Writer => keyed(commit_site_topic),
        "pipeline.commit_site_topic_v1(uuid,text,bytea,bytea,text,text)";
    CommitSiteTopicV2: Writer => keyed(commit_site_topic_v2),
        "pipeline.commit_site_topic_v2(uuid,text,bytea,bytea,text,text)";
    ListSiteTopics: Reader => read(list_site_topics),
        "pipeline.list_site_topics_v1(uuid,text,bytea,bytea,text)";
    UploadSitePlan: Writer => keyed(postgres_store::site_plan_upload::upload_site_plan),
        "pipeline.upload_site_plan_v1(uuid,text,bytea,bytea,text,text,jsonb)";
    CommitPlanV2: Writer => keyed(postgres_store::site_architecture::commit_site_plan_v2),
        "pipeline.commit_site_plan_v2(uuid,text,bytea,bytea,text,text,jsonb)";
    CommitRouteV2: Writer => keyed(postgres_store::site_architecture::commit_page_route_v2),
        "pipeline.commit_page_route_v2(uuid,text,bytea,bytea,text,text)";
    ReadPlanV2: Reader => read(postgres_store::site_architecture::read_site_plan_v2),
        "pipeline.read_site_plan_v2(uuid,text,bytea,bytea,text)";
    ReadInventoryV2: Reader => read(postgres_store::site_architecture::read_site_inventory_v2),
        "pipeline.read_site_inventory_v2(uuid,text,bytea,bytea,text)";
    ReadSitePlan: Reader => read(read_site_plan),
        "pipeline.read_site_plan_v1(uuid,text,bytea,bytea,text)";
    ReadSiteInventory: Reader => read(read_site_inventory),
        "pipeline.read_site_inventory_v1(uuid,text,bytea,bytea,text)";
    CommitPageRoute: Writer => keyed(commit_page_route),
        "pipeline.commit_page_route_v1(uuid,text,bytea,bytea,text,text)";
    ReadPageRoute: Reader => read(read_page_route),
        "pipeline.read_page_route_v1(uuid,text,bytea,bytea,text)";

    // Knowledge
    CommitKnowledgeSchema: Writer => transaction(KnowledgeSchemaOwner::commit_schema),
        "pipeline.commit_knowledge_schema_v2(uuid,text,bytea,bytea,text,text)";
    ReadKnowledgeSchema: Reader => read(read),
        "pipeline.read_knowledge_schema_v2(uuid,text,bytea,bytea,text)";
    CommitEntityDictionary: Writer => keyed(commit_dictionary),
        "pipeline.write_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text,text,boolean)";
    ReadEntityDictionary: Reader => read(read_dictionary),
        "pipeline.read_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text)";

    // Sources
    ImportAuthoredSource: Writer => transaction(KnowledgeSchemaOwner::import_text),
        "pipeline.import_authored_source_v1(uuid,text,bytea,bytea,text,text,text,integer)";
    ImportSuppliedPdf: Writer => transaction(KnowledgeSchemaOwner::import_pdf),
        "pipeline.import_supplied_pdf_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer)";
    ImportSuppliedOffice: Writer => transaction(KnowledgeSchemaOwner::import_office),
        "pipeline.import_supplied_office_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer)";
    ReadSourceCatalog: Reader => read(read_source_catalog),
        "pipeline.read_source_catalog_v1(uuid,text,bytea,bytea,text)";
    PrepareSourceEmbeddings: Reader => read(prepare_source_embeddings),
        "pipeline.prepare_source_embeddings_v1(uuid,text,bytea,bytea,text)";
    PrepareSourceRerank: Reader => read(prepare_source_rerank),
        "pipeline.prepare_source_rerank_v1(uuid,text,bytea,bytea,text)";
    ReviewSourceSearch: Reader => read(review_source_search),
        "pipeline.review_source_search_v1(uuid,text,bytea,bytea,text)";
    ReviewSourceSearchV2: Reader => read(review_source_search_v2),
        "pipeline.review_source_search_v2(uuid,text,bytea,bytea,text)";
    ReadSourceMatrix: Reader => read(read_source_matrix),
        "pipeline.read_source_matrix_revision_v1(uuid,text,bytea,bytea,text)";

    // Graph snapshots
    PrepareKnowledgeGraph: Reader => keyed(prepare_knowledge_graph),
        "pipeline.prepare_knowledge_graph_history_v1(uuid,text,bytea,bytea,text)";
    PreparePageInventory: Reader => keyed(prepare_page_inventory),
        "pipeline.prepare_page_inventory_graph_v1(uuid,text,bytea,bytea,text)";
    PrepareTopicGraph: Reader => keyed(prepare_topic_graph),
        "pipeline.prepare_topic_graph_v1(uuid,text,bytea,bytea,text)";
    PrepareSiteGraph: Reader => keyed(prepare_site_graph),
        "pipeline.prepare_site_graph_v1(uuid,text,bytea,bytea,text)";
    CompareGraphRevisions: Reader => read(compare_graph_revisions),
        "pipeline.read_graph_revision_pair_v1(uuid,text,bytea,bytea,text)";
    PrepareSiteGraphV2: Reader => keyed(prepare_site_graph_v2),
        "pipeline.prepare_site_graph_v1(uuid,text,bytea,bytea,text)";
    CompareGraphRevisionsV2: Reader => read(compare_saved_graph_revisions_v2),
        "pipeline.read_graph_revision_pair_v1(uuid,text,bytea,bytea,text)";

    // Policies, decisions and verified material
    CommitSourcePolicy: Writer => keyed(commit_source_policy),
        "pipeline.commit_source_policy_v1(uuid,text,bytea,bytea,text,text)";
    ReadSourcePolicy: Reader => read(read_source_policy),
        "pipeline.read_source_policy_v1(uuid,text,bytea,bytea,text)";
    CommitKnowledgeCandidate: Writer => keyed(commit_candidate),
        "pipeline.write_knowledge_candidate_v1(uuid,text,bytea,bytea,text,text,boolean)";
    ReadKnowledgeCandidate: Reader => read(read_candidate),
        "pipeline.read_knowledge_candidate_v1(uuid,text,bytea,bytea,text)";
    SaveExpertDecision: Writer => keyed(save_expert_decision),
        "pipeline.record_candidate_expert_decision_v1(uuid,text,bytea,bytea,text,text)";
    RecordCandidateExpertDecision: Writer => keyed(record_candidate_expert_decision),
        "pipeline.record_candidate_expert_decision_v1(uuid,text,bytea,bytea,text,text)";
    QueryExpertDecisions: Reader => read(query_expert_decisions),
        "pipeline.query_candidate_expert_decisions_v1(uuid,text,bytea,bytea,text)";
    AssessKnowledgeAdmissibility: Reader => read(read_admissibility),
        "pipeline.read_knowledge_admissibility_v1(uuid,text,bytea,bytea,text)";
    CommitVerifiedKnowledge: Writer => keyed(commit_verified_knowledge),
        "pipeline.write_verified_knowledge_v1(uuid,text,bytea,bytea,text,text,boolean)";
    ReadVerifiedKnowledge: Reader => read(read_verified_knowledge),
        "pipeline.read_verified_knowledge_v1(uuid,text,bytea,bytea,text)";
    SearchVerifiedKnowledge: Reader => read(search_verified_knowledge),
        "pipeline.search_verified_knowledge_v1(uuid,text,bytea,bytea,text)";
    CommitResearchQuestion: Writer => keyed(commit_research_question),
        "pipeline.commit_research_question_v1(uuid,text,bytea,bytea,text,text)";
    QueryResearchQuestions: Reader => read(query_research_questions),
        "pipeline.query_research_questions_v1(uuid,text,bytea,bytea,text)";
    RecordSourceFragmentDecision: Writer => keyed(record_source_fragment_decision),
        "pipeline.record_source_fragment_decision_v1(uuid,text,bytea,bytea,text,text)";
    ReadSourceFragmentDecision: Reader => read(read_source_fragment_decision),
        "pipeline.read_source_fragment_decision_v1(uuid,text,bytea,bytea,text)";
}

async fn compare_graph_revisions(
    pool: &PgPool,
    input: &<CompareGraphRevisions as Operation>::Input,
    run: KnowledgeSchemaRun<'_>,
) -> Result<<CompareGraphRevisions as Operation>::Output, Failure> {
    compare_saved_graph_revisions(pool, &input.0, run).await
}

impl Registration {
    pub(super) fn decode(&self, bytes: &[u8], tenant: &str) -> Result<Request, InvocationFailure> {
        if bytes.len() > DAG_MAX_INPUT_BYTES {
            return Err(Failure::WireInvalid.into());
        }
        let request = (self.decode_input)(bytes, tenant)?;
        // The authored-text route must not claim a receipt-backed PDF identity.
        // Reject this at ValidateOnly as well as at the PostgreSQL boundary.
        if let Request::ImportAuthoredSource(input) = &request {
            input.validate_authored_input(tenant)?;
        }
        Ok(request)
    }
}

async fn save_dictionary(
    pool: &PgPool,
    input: &SaveDictionaryRequest,
    run: KnowledgeSchemaRun<'_>,
    key: &str,
) -> Result<<SaveDictionary as Operation>::Output, Failure> {
    commit_dictionary(pool, &input.request, run, key).await
}
async fn save_policy(
    pool: &PgPool,
    input: &SavePolicyRequest,
    run: KnowledgeSchemaRun<'_>,
    key: &str,
) -> Result<<SavePolicy as Operation>::Output, Failure> {
    commit_source_policy(pool, &input.request, run, key).await
}
async fn save_candidate(
    pool: &PgPool,
    input: &SaveCandidateRequest,
    run: KnowledgeSchemaRun<'_>,
    key: &str,
) -> Result<<SaveCandidate as Operation>::Output, Failure> {
    commit_candidate(pool, &input.request, run, key).await
}
async fn save_expert_decision(
    pool: &PgPool,
    input: &SaveExpertDecisionRequest,
    run: KnowledgeSchemaRun<'_>,
    key: &str,
) -> Result<<SaveExpertDecision as Operation>::Output, Failure> {
    record_candidate_expert_decision(pool, &input.request, run, key).await
}
async fn save_question(
    pool: &PgPool,
    input: &SaveQuestionRequest,
    run: KnowledgeSchemaRun<'_>,
    key: &str,
) -> Result<<SaveQuestion as Operation>::Output, Failure> {
    commit_research_question(pool, &input.request, run, key).await
}
async fn save_verified(
    pool: &PgPool,
    input: &SaveVerifiedRequest,
    run: KnowledgeSchemaRun<'_>,
    key: &str,
) -> Result<<SaveVerified as Operation>::Output, Failure> {
    commit_verified_knowledge(pool, &input.request, run, key).await
}
