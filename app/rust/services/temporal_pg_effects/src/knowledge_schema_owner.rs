//! Typed knowledge schema persistence on the existing PG owner queues.
use std::path::Path;

use anyhow::{ensure, Context, Result};
use editorial_core::cms_content::CmsContentFailureV1;
use editorial_core::operation_owner_schema_json::{descriptor, owner_schema, WireRole};
use operation_protocol::{
    decode_unique_schema_json, ArtifactSchema, Operation, OperationContract, OperationRef,
    OwnerInvocationV1, OwnerPayloadResultError, OwnerResultV1, OwnerValidationRequestV1,
    OwnerValidationResultV1, PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, TrustedRouteCatalog,
    DAG_MAX_INPUT_BYTES, OWNER_OPERATION_CHILD_TYPE_V1,
};
use planning_contracts::page_route::{CommitPageRoute, ReadPageRoute};
use planning_contracts::site_inventory::ReadSiteInventory;
use planning_contracts::site_plan_read::ReadSitePlan;
use planning_contracts::site_project::{
    CommitSiteProject, CommitSiteTopic, ListSiteProjects, ListSiteTopics,
};
use postgres_store::{
    knowledge_graph::{
        compare_saved_graph_revisions, prepare_knowledge_graph, prepare_page_inventory,
        prepare_site_graph, prepare_topic_graph, CompareGraphRevisions, PrepareKnowledgeGraph,
        PreparePageInventory, PrepareSiteGraph, PrepareTopicGraph,
    },
    knowledge_schema_store::{
        commit, commit_candidate, commit_dictionary, commit_research_question,
        commit_source_policy, commit_verified_knowledge, import_authored_source,
        persist_supplied_office_in_tx, persist_supplied_pdf_in_tx, prepare_source_embeddings,
        prepare_source_rerank,
        query_expert_decisions, query_research_questions, read, read_admissibility, read_candidate,
        read_dictionary, read_source_catalog, read_source_fragment_decision, read_source_matrix,
        read_source_policy, read_verified_knowledge, record_candidate_expert_decision,
        record_source_fragment_decision, resolve_supplied_office_in_tx, resolve_supplied_pdf_in_tx,
        review_source_search,
        search_verified_knowledge, KnowledgeSchemaRun,
    },
    site_project::{
        commit_page_route, commit_site_project, commit_site_topic, list_site_projects,
        list_site_topics, read_page_route, read_site_inventory, read_site_plan,
    },
    truth_review_effect_v3::PG_OWNER_TASK_QUEUE_V1,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use temporalio_client::Client;
use temporalio_sdk::{
    activities::{ActivityContext, ActivityError},
    ApplicationFailure,
};
use truth_domain::authored_source::{
    AuthoredSourceReceiptV1, ImportAuthoredSource, ImportSuppliedOffice, ImportSuppliedPdf,
};
use truth_domain::knowledge_candidate_store::{
    AssessKnowledgeAdmissibility, CommitKnowledgeCandidate, CommitVerifiedKnowledge,
    QueryExpertDecisions, ReadKnowledgeCandidate, RecordCandidateExpertDecision,
};
use truth_domain::knowledge_entities::{CommitEntityDictionary, ReadEntityDictionary};
use truth_domain::knowledge_schema_store::{
    CommitKnowledgeSchema, KnowledgeSchemaCommitReceiptV1, KnowledgeSchemaFailureV1 as Failure,
    ReadKnowledgeSchema,
};
use truth_domain::research_questions::{CommitResearchQuestion, QueryResearchQuestions};
use truth_domain::source_catalog::ReadSourceCatalog;
use truth_domain::source_fragment_decisions::{
    ReadSourceFragmentDecision, RecordSourceFragmentDecision,
};
use truth_domain::source_policy::{CommitSourcePolicy, ReadSourcePolicy};
use truth_domain::vector_rerank::PrepareSourceRerank;
use truth_domain::vector_similarity::ReadSourceMatrix;
use truth_domain::vector_sources::{PrepareSourceEmbeddings, ReviewSourceSearch};
use truth_domain::verified_knowledge_read::{ReadVerifiedKnowledge, SearchVerifiedKnowledge};
use uuid::Uuid;

use super::cms_content_owner::{
    commit_content, compare_content, list_content_history, list_review_history, read_content,
    review_content, select_approved_content, CommitCmsContent, CompareCmsContent,
    ListCmsContentHistory, ListCmsReviewHistory, ReadCmsContent, ReviewCmsContent,
    SelectApprovedCmsContent,
};

use editorial_core::media_library::MediaLibraryFailureV1;
use editorial_core::site_design::DesignFailureV1;

use super::media_library_owner::{
    commit_media, list_media, read_media, read_media_usage, CommitMediaLibrary, ListMediaLibrary,
    ReadMediaLibrary, ReadMediaUsage,
};

use super::site_design_owner::{
    commit_design, list_design_history, read_design, CommitSiteDesign, ListSiteDesignHistory,
    ReadSiteDesign,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Reader,
    Writer,
}

// Preserve the concrete domain failure through the existing invocation boundary.
#[derive(Debug)]
pub(crate) enum InvocationFailure {
    Storage(Failure),
    Content(CmsContentFailureV1),
    Design(DesignFailureV1),
    Media(MediaLibraryFailureV1),
}

impl From<Failure> for InvocationFailure {
    fn from(failure: Failure) -> Self {
        Self::Storage(failure)
    }
}

impl From<CmsContentFailureV1> for InvocationFailure {
    fn from(failure: CmsContentFailureV1) -> Self {
        Self::Content(failure)
    }
}

impl From<DesignFailureV1> for InvocationFailure {
    fn from(failure: DesignFailureV1) -> Self {
        Self::Design(failure)
    }
}

impl From<MediaLibraryFailureV1> for InvocationFailure {
    fn from(failure: MediaLibraryFailureV1) -> Self {
        Self::Media(failure)
    }
}

impl std::fmt::Display for InvocationFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(failure) => std::fmt::Display::fmt(failure, formatter),
            Self::Content(failure) => formatter.write_str(&failure.diagnostic_message()),
            Self::Design(failure) => formatter.write_str(&failure.diagnostic_message()),
            Self::Media(failure) => formatter.write_str(&failure.diagnostic_message()),
        }
    }
}

impl std::error::Error for InvocationFailure {}

macro_rules! failure_schema_id {
    () => {
        "knowledge.schema_store.failure"
    };
    ($id:literal) => {
        $id
    };
}

struct Registration {
    contract: fn() -> OperationContract,
    schema: fn() -> Result<PinnedOwnerOperationSchemaV3>,
    decode: fn(&[u8], &str) -> Result<Request, InvocationFailure>,
    access: Access,
    sql_function: &'static str,
}

// One row per domain operation. IDs, input/output/failure schema and effect
// are obtained from its existing Operation implementation, never restated.
macro_rules! knowledge_operations {
    ($($variant:ident: $operation:ty, $access:ident, $function:literal $(, $failure_schema:literal)?;)*) => {
        pub(crate) enum Request {
            $($variant(<$operation as Operation>::Input),)*
        }

        const REGISTRATIONS: &[Registration] = &[
            $(Registration {
                contract: <$operation as Operation>::contract,
                schema: || {
                    let failure = descriptor::<<$operation as Operation>::Failure>(
                        &ArtifactSchema {
                            id: failure_schema_id!($($failure_schema)?).into(),
                            revision: 1,
                        },
                        WireRole::SerializeFailure,
                    )?;
                    Ok(owner_schema::<$operation>(failure)?)
                },
                decode: |bytes, tenant| {
                    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
                    let input = <<$operation as Operation>::Input as Deserialize>::deserialize(value)
                        .map_err(|_| Failure::WireInvalid)?;
                    input.validate(tenant).map_err(InvocationFailure::from)?;
                    Ok(Request::$variant(input))
                },
                access: Access::$access,
                sql_function: $function,
            },)*
        ];
    };
}

knowledge_operations! {
    CommitMedia: CommitMediaLibrary, Writer,
        "pipeline.commit_media_library_v1(uuid,text,bytea,bytea,text,text)", "media.library.failure";
    ReadMedia: ReadMediaLibrary, Reader,
        "pipeline.read_media_library_v1(uuid,text,bytea,bytea,text)", "media.library.failure";
    ListMedia: ListMediaLibrary, Reader,
        "pipeline.list_media_library_v1(uuid,text,bytea,bytea,text)", "media.library.failure";
    MediaUsage: ReadMediaUsage, Reader,
        "pipeline.read_media_usage_v1(uuid,text,bytea,bytea,text)", "media.library.failure";
    CommitDesign: CommitSiteDesign, Writer,
        "pipeline.commit_site_design_v1(uuid,text,bytea,bytea,text,text)", "design.site_spec.storage_failure";
    ReadDesign: ReadSiteDesign, Reader,
        "pipeline.read_site_design_v1(uuid,text,bytea,bytea,text)", "design.site_spec.storage_failure";
    DesignHistory: ListSiteDesignHistory, Reader,
        "pipeline.list_site_design_history_v1(uuid,text,bytea,bytea,text)", "design.site_spec.storage_failure";
    CommitContent: CommitCmsContent, Writer,
        "pipeline.commit_cms_content_v1(uuid,text,bytea,bytea,text,text,boolean,jsonb)", "cms.content.failure";
    ReadContent: ReadCmsContent, Reader,
        "pipeline.read_cms_content_v1(uuid,text,bytea,bytea,text)", "cms.content.failure";
    ContentHistory: ListCmsContentHistory, Reader,
        "pipeline.list_cms_content_history_v1(uuid,text,bytea,bytea,text)", "cms.content.failure";
    ReviewContent: ReviewCmsContent, Writer,
        "pipeline.review_cms_content_v1(uuid,text,bytea,bytea,text,text)", "cms.content.failure";
    CompareContent: CompareCmsContent, Reader,
        "pipeline.read_cms_content_comparison_v1(uuid,text,bytea,bytea,text)", "cms.content.failure";
    ReviewHistory: ListCmsReviewHistory, Reader,
        "pipeline.list_cms_content_review_history_v1(uuid,text,bytea,bytea,text)", "cms.content.failure";
    ApprovedContent: SelectApprovedCmsContent, Reader,
        "pipeline.select_cms_authored_approved_v1(uuid,text,bytea,bytea,text)", "cms.content.failure";
    CommitProject: CommitSiteProject, Writer,
        "pipeline.commit_site_project_v1(uuid,text,bytea,bytea,text,text)";
    ListProjects: ListSiteProjects, Reader,
        "pipeline.list_site_projects_v1(uuid,text,bytea,bytea,text)";
    CommitTopic: CommitSiteTopic, Writer,
        "pipeline.commit_site_topic_v1(uuid,text,bytea,bytea,text,text)";
    ListTopics: ListSiteTopics, Reader,
        "pipeline.list_site_topics_v1(uuid,text,bytea,bytea,text)";
    ReadPlan: ReadSitePlan, Reader,
        "pipeline.read_site_plan_v1(uuid,text,bytea,bytea,text)";
    ReadInventory: ReadSiteInventory, Reader,
        "pipeline.read_site_inventory_v1(uuid,text,bytea,bytea,text)";
    CommitRoute: CommitPageRoute, Writer,
        "pipeline.commit_page_route_v1(uuid,text,bytea,bytea,text,text)";
    ReadRoute: ReadPageRoute, Reader,
        "pipeline.read_page_route_v1(uuid,text,bytea,bytea,text)";
    Commit: CommitKnowledgeSchema, Writer,
        "pipeline.commit_knowledge_schema_v2(uuid,text,bytea,bytea,text,text)";
    Read: ReadKnowledgeSchema, Reader,
        "pipeline.read_knowledge_schema_v2(uuid,text,bytea,bytea,text)";
    CommitEntities: CommitEntityDictionary, Writer,
        "pipeline.write_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text,text,boolean)";
    ReadEntities: ReadEntityDictionary, Reader,
        "pipeline.read_knowledge_entity_dictionary_v1(uuid,text,bytea,bytea,text)";
    ImportSource: ImportAuthoredSource, Writer,
        "pipeline.import_authored_source_v1(uuid,text,bytea,bytea,text,text,text,integer)";
    ImportPdf: ImportSuppliedPdf, Writer,
        "pipeline.import_supplied_pdf_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer)";
    ImportOffice: ImportSuppliedOffice, Writer,
        "pipeline.import_supplied_office_v1(uuid,text,bytea,bytea,text,text,jsonb,text,integer)";
    ReadSource: ReadSourceCatalog, Reader,
        "pipeline.read_source_catalog_v1(uuid,text,bytea,bytea,text)";
    PrepareSourceEmbeddings: PrepareSourceEmbeddings, Reader,
        "pipeline.prepare_source_embeddings_v1(uuid,text,bytea,bytea,text)";
    PrepareSourceRerank: PrepareSourceRerank, Reader,
        "pipeline.prepare_source_rerank_v1(uuid,text,bytea,bytea,text)";
    ReviewSourceSearch: ReviewSourceSearch, Reader,
        "pipeline.review_source_search_v1(uuid,text,bytea,bytea,text)";
    ReadMatrix: ReadSourceMatrix, Reader,
        "pipeline.read_source_matrix_revision_v1(uuid,text,bytea,bytea,text)";
    PrepareKnowledgeGraph: PrepareKnowledgeGraph, Reader,
        "pipeline.prepare_knowledge_graph_history_v1(uuid,text,bytea,bytea,text)";
    PreparePageInventory: PreparePageInventory, Reader,
        "pipeline.prepare_page_inventory_graph_v1(uuid,text,bytea,bytea,text)";
    PrepareTopicGraph: PrepareTopicGraph, Reader,
        "pipeline.prepare_topic_graph_v1(uuid,text,bytea,bytea,text)";
    PrepareSiteGraph: PrepareSiteGraph, Reader,
        "pipeline.prepare_site_graph_v1(uuid,text,bytea,bytea,text)";
    CompareGraphRevisions: CompareGraphRevisions, Reader,
        "pipeline.read_graph_revision_pair_v1(uuid,text,bytea,bytea,text)";
    CommitPolicy: CommitSourcePolicy, Writer,
        "pipeline.commit_source_policy_v1(uuid,text,bytea,bytea,text,text)";
    ReadPolicy: ReadSourcePolicy, Reader,
        "pipeline.read_source_policy_v1(uuid,text,bytea,bytea,text)";
    CommitCandidate: CommitKnowledgeCandidate, Writer,
        "pipeline.write_knowledge_candidate_v1(uuid,text,bytea,bytea,text,text,boolean)";
    ReadCandidate: ReadKnowledgeCandidate, Reader,
        "pipeline.read_knowledge_candidate_v1(uuid,text,bytea,bytea,text)";
    ExpertDecision: RecordCandidateExpertDecision, Writer,
        "pipeline.record_candidate_expert_decision_v1(uuid,text,bytea,bytea,text,text)";
    ExpertDecisions: QueryExpertDecisions, Reader,
        "pipeline.query_candidate_expert_decisions_v1(uuid,text,bytea,bytea,text)";
    Admissibility: AssessKnowledgeAdmissibility, Reader,
        "pipeline.read_knowledge_admissibility_v1(uuid,text,bytea,bytea,text)";
    VerifiedKnowledge: CommitVerifiedKnowledge, Writer,
        "pipeline.write_verified_knowledge_v1(uuid,text,bytea,bytea,text,text,boolean)";
    ReadVerified: ReadVerifiedKnowledge, Reader,
        "pipeline.read_verified_knowledge_v1(uuid,text,bytea,bytea,text)";
    SearchVerified: SearchVerifiedKnowledge, Reader,
        "pipeline.search_verified_knowledge_v1(uuid,text,bytea,bytea,text)";
    CommitQuestion: CommitResearchQuestion, Writer,
        "pipeline.commit_research_question_v1(uuid,text,bytea,bytea,text,text)";
    QueryQuestions: QueryResearchQuestions, Reader,
        "pipeline.query_research_questions_v1(uuid,text,bytea,bytea,text)";
    RecordFragment: RecordSourceFragmentDecision, Writer,
        "pipeline.record_source_fragment_decision_v1(uuid,text,bytea,bytea,text,text)";
    ReadFragment: ReadSourceFragmentDecision, Reader,
        "pipeline.read_source_fragment_decision_v1(uuid,text,bytea,bytea,text)";
}

fn registration(operation: &OperationRef) -> Option<&'static Registration> {
    REGISTRATIONS
        .iter()
        .find(|entry| &(entry.contract)().reference == operation)
}

pub(crate) fn supports(operation: &OperationRef) -> bool {
    registration(operation).is_some()
}

fn contract_for(operation: &OperationRef) -> Result<OperationContract, Failure> {
    registration(operation)
        .map(|entry| (entry.contract)())
        .ok_or(Failure::InvalidInput)
}

fn functions(access: Access) -> Vec<&'static str> {
    let mut functions: Vec<_> = REGISTRATIONS
        .iter()
        .filter(|entry| entry.access == access)
        .map(|entry| entry.sql_function)
        .collect();
    if access == Access::Reader {
        functions
            .push("pipeline.knowledge_graph_receipt_v1(uuid,text,bytea,bytea,text,text,bytea)");
    }
    functions
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|byte| byte.is_ascii_hexdigit())
            && build.bytes().any(|byte| byte != b'0'),
        "Knowledge schema requires immutable build SHA"
    );
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: PG_OWNER_TASK_QUEUE_V1.into(),
        build_id: build.into(),
    })
}

fn schema(operation: &OperationRef) -> Result<PinnedOwnerOperationSchemaV3> {
    let entry = registration(operation).context("Unknown knowledge operation")?;
    (entry.schema)()
}

#[derive(Serialize)]
struct ParameterSchema {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "additionalProperties")]
    additional_properties: bool,
}

#[derive(Serialize)]
struct CatalogEntry {
    contract: OperationContract,
    route: PinnedOwnerRouteV1,
    parameter_schema: ParameterSchema,
    owner_schema: PinnedOwnerOperationSchemaV3,
    native_effect_admission: trusted_owner_catalog::NativeEffectAdmissionV1,
}

#[derive(Serialize)]
struct Catalog {
    schema_revision: u16,
    entries: Vec<CatalogEntry>,
}

fn contracts() -> impl Iterator<Item = OperationContract> {
    REGISTRATIONS.iter().map(|entry| (entry.contract)())
}

pub(crate) fn catalog_document(build: &str) -> Result<String> {
    let entries = contracts()
        .map(|contract| {
            Ok(CatalogEntry {
                route: route(&contract, build)?,
                owner_schema: schema(&contract.reference)?,
                native_effect_admission:
                    trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1,
                contract,
                parameter_schema: ParameterSchema {
                    kind: "object",
                    additional_properties: false,
                },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::to_string(&Catalog {
        schema_revision: 3,
        entries,
    })?)
}

fn decode(
    operation: &OperationRef,
    bytes: &[u8],
    tenant: &str,
) -> Result<Request, InvocationFailure> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::WireInvalid.into());
    }
    let entry = registration(operation).ok_or(Failure::WireInvalid)?;
    let request = (entry.decode)(bytes, tenant)?;
    // The authored-text route must not claim a receipt-backed PDF identity.
    // Reject this at ValidateOnly as well as at the PostgreSQL boundary.
    if let Request::ImportSource(input) = &request {
        input.validate_authored_input(tenant)?;
    }
    Ok(request)
}

pub(crate) fn validate_preflight(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1> {
    let contract = contract_for(&request.operation)?;
    if let Some(bytes) = request.single_input_payload(&contract, b"{}")? {
        decode(&request.operation, bytes, &request.scope.tenant_id)?;
    }
    Ok(OwnerValidationResultV1::accepted(request)?)
}

pub(crate) fn prepare_invocation(
    invocation: &OwnerInvocationV1,
) -> Result<(&[u8], Request), InvocationFailure> {
    let checked = &invocation.checked_dispatch;
    let contract = contract_for(&checked.operation)?;
    let bound = invocation
        .single_bound_input(&contract, b"{}")
        .map_err(|_| Failure::AdmissionDenied)?;
    let bytes = bound.artifact.payload.as_slice();
    Ok((
        bytes,
        decode(&checked.operation, bytes, &checked.scope.tenant_id)?,
    ))
}

pub(crate) struct KnowledgeSchemaOwner {
    history_writer: PgPool,
    writer: Option<PgPool>,
    reader: Option<PgPool>,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

impl KnowledgeSchemaOwner {
    pub(crate) async fn from_env(
        effect_pool: &PgPool,
        client: Client,
        namespace: &str,
    ) -> Result<Option<Self>> {
        let writer = super::function_role::connect_role_group(
            effect_pool,
            "PG_KNOWLEDGE_WRITER_DATABASE_URL_FILE",
            &functions(Access::Writer),
        )
        .await?;
        let reader = super::function_role::connect_role_group(
            effect_pool,
            "PG_KNOWLEDGE_READER_DATABASE_URL_FILE",
            &functions(Access::Reader),
        )
        .await?;
        if writer.is_none() && reader.is_none() {
            return Ok(None);
        }
        if let (Some(writer), Some(reader)) = (&writer, &reader) {
            let w: String = sqlx::query_scalar("SELECT session_user::text")
                .fetch_one(writer)
                .await?;
            let r: String = sqlx::query_scalar("SELECT session_user::text")
                .fetch_one(reader)
                .await?;
            ensure!(
                w != r,
                "Knowledge schema reader and writer require separate LOGINs"
            );
        }
        let build = std::env::var("WORKER_BUILD_ID")?;
        let path = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
            .context("Knowledge schema requires installed route catalog")?;
        let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&path))?;
        for contract in contracts() {
            ensure!(
                bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                    && bundle.routes.trusted_snapshot_for([&contract.reference])?
                        == vec![route(&contract, &build)?]
                    && bundle.native_start_mode(&contract.reference)
                        == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
                "Knowledge schema route differs from compiled owner"
            );
            bundle.verify_caller_schema(&contract.reference, &schema(&contract.reference)?)?;
        }
        Ok(Some(Self {
            history_writer: effect_pool.clone(),
            writer,
            reader,
            client,
            namespace: namespace.into(),
            routes: bundle.routes,
        }))
    }

    pub(crate) async fn execute(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let proof =
            super::attest_pg_owner(ctx, &self.client, &self.namespace, invocation, &self.routes)
                .await
                .map_err(|_| terminal(Failure::AdmissionDenied))?;
        let (bytes, request) = prepare_invocation(invocation)
            .map_err(|failure| super::activity_terminal(&failure.to_string()))?;
        let checked = &invocation.checked_dispatch;
        let run = KnowledgeSchemaRun {
            run_id: Uuid::parse_str(&checked.scope.run_id)
                .map_err(|_| terminal(Failure::InvalidInput))?,
            instance: checked.instance.as_str(),
            parent_run: &invocation.parent.run_id,
            parent_start: proof.parent_start_bytes(),
            input_bytes: bytes,
            tenant_id: &checked.scope.tenant_id,
        };
        let entry =
            registration(&checked.operation).ok_or_else(|| terminal(Failure::InvalidInput))?;
        let pool = match entry.access {
            Access::Reader => &self.reader,
            Access::Writer => &self.writer,
        }
        .as_ref()
        .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
        super::record_pg_produced_inputs(&self.history_writer, invocation, &proof)
            .await
            .map_err(|failure| {
                use postgres_store::produced_input::ProducedInputFailure as ProofFailure;
                activity_failure(match failure {
                    ProofFailure::Denied => Failure::AdmissionDenied,
                    ProofFailure::GovernancePending => Failure::GovernancePending,
                    ProofFailure::EvidenceInvalid => Failure::ReceiptInvalid,
                    ProofFailure::DatabaseUnavailable => Failure::PersistenceUnavailable,
                })
            })?;
        match request {
            Request::CommitMedia(input) => {
                let output = commit_media(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(media_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadMedia(input) => {
                let output = read_media(pool, &input, run)
                    .await
                    .map_err(media_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::MediaUsage(input) => {
                let output = read_media_usage(pool, &input, run)
                    .await
                    .map_err(media_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ListMedia(input) => {
                let output = list_media(pool, &input, run)
                    .await
                    .map_err(media_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitDesign(input) => {
                let output = commit_design(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(design_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadDesign(input) => {
                let output = read_design(pool, &input, run)
                    .await
                    .map_err(design_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::DesignHistory(input) => {
                let output = list_design_history(pool, &input, run)
                    .await
                    .map_err(design_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitContent(input) => {
                let output = commit_content(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(cms_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadContent(input) => {
                let output = read_content(pool, &input, run)
                    .await
                    .map_err(cms_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ContentHistory(input) => {
                let output = list_content_history(pool, &input, run)
                    .await
                    .map_err(cms_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReviewContent(input) => {
                let output = review_content(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(cms_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CompareContent(input) => {
                let output = compare_content(pool, &input, run)
                    .await
                    .map_err(cms_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReviewHistory(input) => {
                let output = list_review_history(pool, &input, run)
                    .await
                    .map_err(cms_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ApprovedContent(input) => {
                let output = select_approved_content(pool, &input, run)
                    .await
                    .map_err(cms_activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitRoute(input) => {
                let output = commit_page_route(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadRoute(input) => {
                let output = read_page_route(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadInventory(input) => {
                let output = read_site_inventory(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadPlan(input) => {
                let output = read_site_plan(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitTopic(input) => {
                let output = commit_site_topic(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ListTopics(input) => {
                let output = list_site_topics(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitProject(input) => {
                let output = commit_site_project(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ListProjects(input) => {
                let output = list_site_projects(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::Commit(input) => {
                // Check the exact projected result before a durable mutation.
                let expected = KnowledgeSchemaCommitReceiptV1 {
                    schema: input.schema.clone(),
                    dispatch_key: checked.execution_key.clone(),
                    previous_revision: input.expected_revision,
                };
                let result = self.result(invocation, &expected)?;
                let stored = commit(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                if stored != expected {
                    return Err(terminal(Failure::ReceiptInvalid));
                }
                Ok(result)
            }
            Request::Read(input) => {
                let output = read(pool, &input, run).await.map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitEntities(input) => {
                let output = commit_dictionary(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadEntities(input) => {
                let output = read_dictionary(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ImportSource(input) => {
                let expected = AuthoredSourceReceiptV1 {
                    source: input.summary(),
                    dispatch_key: checked.execution_key.clone(),
                };
                let result = self.result(invocation, &expected)?;
                let stored = import_authored_source(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                if stored != expected {
                    return Err(terminal(Failure::ReceiptInvalid));
                }
                Ok(result)
            }
            Request::ImportPdf(input) => {
                let root = std::env::var_os("SEO_STATIC_RELEASE_ROOT")
                    .map(std::path::PathBuf::from)
                    .filter(|root| root.is_absolute())
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let mut tx = pool
                    .begin()
                    .await
                    .map_err(|_| activity_failure(Failure::PersistenceUnavailable))?;
                let original =
                    resolve_supplied_pdf_in_tx(&mut tx, &input, &run, &checked.execution_key)
                        .await
                        .map_err(activity_failure)?;
                let tenant = run.tenant_id.to_owned();
                let material = tokio::task::spawn_blocking(move || {
                    use source_pdf::media::MediaPdfPreparationFailureV1 as PdfFailure;
                    let site = editorial_core::media_library::MediaSiteV1 {
                        tenant_id: tenant.clone(),
                        site_key: input.scope.site_key.clone(),
                    };
                    let prepared = source_pdf::media::prepare_media_pdf_v1(
                        &root,
                        &site,
                        &site,
                        &original.manifest,
                    )
                    .map_err(|error| match error {
                        PdfFailure::ScopeMismatch => Failure::AdmissionDenied,
                        PdfFailure::UnsupportedFormat => Failure::InvalidInput,
                        PdfFailure::Storage(_) => Failure::ReceiptInvalid,
                        PdfFailure::Parse(error) => supplied_pdf_parse_failure(error),
                    })?;
                    input.prepare_material(&tenant, &original, &prepared.sections)
                })
                .await
                .map_err(|_| activity_failure(Failure::PersistenceUnavailable))?
                .map_err(activity_failure)?;
                let expected = AuthoredSourceReceiptV1 {
                    source: material.summary(),
                    dispatch_key: checked.execution_key.clone(),
                };
                let result = self.result(invocation, &expected)?;
                let stored =
                    persist_supplied_pdf_in_tx(&mut tx, &material, &run, &checked.execution_key)
                        .await
                        .map_err(activity_failure)?;
                if stored != expected {
                    return Err(terminal(Failure::ReceiptInvalid));
                }
                tx.commit()
                    .await
                    .map_err(|_| terminal(Failure::OutcomeUnknown))?;
                Ok(result)
            }
            Request::ImportOffice(input) => {
                let root = std::env::var_os("SEO_STATIC_RELEASE_ROOT")
                    .map(std::path::PathBuf::from)
                    .filter(|root| root.is_absolute())
                    .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
                let mut tx = pool
                    .begin()
                    .await
                    .map_err(|_| activity_failure(Failure::PersistenceUnavailable))?;
                let original =
                    resolve_supplied_office_in_tx(&mut tx, &input, &run, &checked.execution_key)
                        .await
                        .map_err(activity_failure)?;
                let tenant = run.tenant_id.to_owned();
                let material = tokio::task::spawn_blocking(move || {
                    let site = editorial_core::media_library::MediaSiteV1 {
                        tenant_id: tenant.clone(),
                        site_key: input.scope.site_key.clone(),
                    };
                    let sections = source_office::prepare_media_office_v1(
                        &root,
                        &site,
                        &original.manifest,
                        input.format,
                    )
                    .map_err(supplied_office_failure)?;
                    input.prepare_material(&tenant, &original, &sections)
                })
                .await
                .map_err(|_| activity_failure(Failure::PersistenceUnavailable))?
                .map_err(activity_failure)?;
                let expected = AuthoredSourceReceiptV1 {
                    source: material.summary(),
                    dispatch_key: checked.execution_key.clone(),
                };
                let result = self.result(invocation, &expected)?;
                let stored =
                    persist_supplied_office_in_tx(&mut tx, &material, &run, &checked.execution_key)
                        .await
                        .map_err(activity_failure)?;
                if stored != expected {
                    return Err(terminal(Failure::ReceiptInvalid));
                }
                tx.commit()
                    .await
                    .map_err(|_| terminal(Failure::OutcomeUnknown))?;
                Ok(result)
            }
            Request::ReadSource(input) => {
                let output = read_source_catalog(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::PrepareSourceEmbeddings(input) => {
                let output = prepare_source_embeddings(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::PrepareSourceRerank(input) => {
                let output = prepare_source_rerank(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReviewSourceSearch(input) => {
                let output = review_source_search(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::PrepareKnowledgeGraph(input) => {
                let output = prepare_knowledge_graph(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::PreparePageInventory(input) => {
                let output = prepare_page_inventory(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::PrepareTopicGraph(input) => {
                let output = prepare_topic_graph(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::PrepareSiteGraph(input) => {
                let output = prepare_site_graph(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CompareGraphRevisions(input) => {
                let output = compare_saved_graph_revisions(pool, &input.0, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadMatrix(input) => {
                let output = read_source_matrix(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitPolicy(input) => {
                let output = commit_source_policy(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadPolicy(input) => {
                let output = read_source_policy(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitCandidate(input) => {
                let output = commit_candidate(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadCandidate(input) => {
                let output = read_candidate(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ExpertDecision(input) => {
                let output =
                    record_candidate_expert_decision(pool, &input, run, &checked.execution_key)
                        .await
                        .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ExpertDecisions(input) => {
                let output = query_expert_decisions(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::Admissibility(input) => {
                let output = read_admissibility(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::VerifiedKnowledge(input) => {
                let output = commit_verified_knowledge(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadVerified(input) => {
                let output = read_verified_knowledge(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::SearchVerified(input) => {
                let output = search_verified_knowledge(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::CommitQuestion(input) => {
                let output = commit_research_question(pool, &input, run, &checked.execution_key)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::QueryQuestions(input) => {
                let output = query_research_questions(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::RecordFragment(input) => {
                let output =
                    record_source_fragment_decision(pool, &input, run, &checked.execution_key)
                        .await
                        .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
            Request::ReadFragment(input) => {
                let output = read_source_fragment_decision(pool, &input, run)
                    .await
                    .map_err(activity_failure)?;
                self.result(invocation, &output)
            }
        }
    }

    fn result<T: Serialize>(
        &self,
        invocation: &OwnerInvocationV1,
        output: &T,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let payload = serde_json::to_vec(output).map_err(|_| terminal(Failure::WireInvalid))?;
        OwnerResultV1::from_single_payload(
            checked,
            &self.routes,
            payload,
            "pg.knowledge_schema.v1",
            None,
        )
        .map_err(|error| {
            terminal(match error {
                OwnerPayloadResultError::Wire(_) => Failure::WireInvalid,
                OwnerPayloadResultError::Budget(_) => Failure::ResultTooLarge,
                OwnerPayloadResultError::Integrity(_) => Failure::ReceiptInvalid,
            })
        })
    }
}

fn supplied_office_failure(error: source_office::OfficeFailureV1) -> Failure {
    use source_office::OfficeFailureV1 as Office;

    match error {
        Office::ResourceLimit => Failure::ResultTooLarge,
        Office::InvalidIdentity | Office::Storage(_) => Failure::ReceiptInvalid,
        Office::InvalidPackage | Office::UnsupportedContent | Office::InvalidXml => {
            Failure::InvalidInput
        }
    }
}

fn supplied_pdf_parse_failure(error: source_pdf::PdfParseFailureV1) -> Failure {
    use source_pdf::PdfParseFailureV1 as Pdf;

    match error {
        Pdf::InputTooLarge
        | Pdf::ObjectLimitExceeded
        | Pdf::LoadStreamLimitExceeded
        | Pdf::PageStreamLimitExceeded { .. }
        | Pdf::PageCountOutOfRange
        | Pdf::TextLimitExceeded { .. } => Failure::ResultTooLarge,
        Pdf::InvalidDigest => Failure::ReceiptInvalid,
        Pdf::InvalidDocument | Pdf::UnreadablePage { .. } | Pdf::EmptyPage { .. } => {
            Failure::InvalidInput
        }
    }
}

fn media_activity_failure(failure: MediaLibraryFailureV1) -> ActivityError {
    let message = failure.diagnostic_message();
    if failure.retryable() {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(message)))
    } else {
        super::activity_terminal(&message)
    }
}

fn design_activity_failure(failure: DesignFailureV1) -> ActivityError {
    let message = failure.diagnostic_message();
    if failure.retryable() {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(message)))
    } else {
        super::activity_terminal(&message)
    }
}

fn cms_activity_failure(failure: CmsContentFailureV1) -> ActivityError {
    eprintln!("CMS_CONTENT_FAILURE={failure}");
    let message = failure.diagnostic_message();
    if failure.retryable() {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(message)))
    } else {
        super::activity_terminal(&message)
    }
}

fn terminal(failure: Failure) -> ActivityError {
    super::activity_terminal(&failure.to_string())
}

fn activity_failure(failure: Failure) -> ActivityError {
    eprintln!("KNOWLEDGE_PG_OWNER_FAILURE={failure}");
    if failure.retryable() {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            failure.to_string(),
        )))
    } else {
        terminal(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_registered_knowledge_operations_accept_only_structurally_valid_deferred_ports() {
        use operation_protocol::{
            operation_dag_parent_workflow_id_v2, PlanHash, RunScope, TemporalExecutionIdentityV4,
            OWNER_VALIDATION_SCHEMA_REVISION_V1,
        };
        for contract in contracts() {
            let scope = RunScope {
                tenant_id: "tenant".into(),
                run_id: "fixture-run".into(),
            };
            let mut request = OwnerValidationRequestV1 {
                schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
                parent: TemporalExecutionIdentityV4 {
                    workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                    run_id: "fixture-parent".into(),
                },
                plan_hash: PlanHash("fixture-plan".into()),
                scope,
                instance: "consumer".into(),
                operation: contract.reference.clone(),
                owner: contract.owner.clone(),
                contract_hash: contract.fingerprint().unwrap(),
                command_bytes: b"{}".to_vec(),
                input_schemas: contract.inputs.clone(),
                external_inputs: std::collections::BTreeMap::new(),
                produced_input_ports: contract.inputs.keys().cloned().collect(),
            };
            assert!(validate_preflight(&request).is_ok());
            request.produced_input_ports.clear();
            assert!(validate_preflight(&request).is_err());
        }
    }

    #[test]
    fn supplied_pdf_parse_diagnostics_distinguish_limits_identity_and_content() {
        use source_pdf::PdfParseFailureV1 as Pdf;

        for error in [
            Pdf::InputTooLarge,
            Pdf::ObjectLimitExceeded,
            Pdf::LoadStreamLimitExceeded,
            Pdf::PageStreamLimitExceeded { page: 2 },
            Pdf::PageCountOutOfRange,
            Pdf::TextLimitExceeded { page: 2 },
        ] {
            assert_eq!(supplied_pdf_parse_failure(error), Failure::ResultTooLarge);
        }
        assert_eq!(
            supplied_pdf_parse_failure(Pdf::InvalidDigest),
            Failure::ReceiptInvalid
        );
        for error in [
            Pdf::InvalidDocument,
            Pdf::UnreadablePage { page: 1 },
            Pdf::EmptyPage { page: 2 },
        ] {
            assert_eq!(supplied_pdf_parse_failure(error), Failure::InvalidInput);
        }
    }

    #[test]
    fn authored_source_preflight_refuses_reserved_pdf_identity() {
        use truth_domain::{
            authored_source::{
                AuthoredSourceImportV1, AuthoredSourceOriginV1, DeclaredMaterialPermissionV1,
            },
            knowledge_model::KnowledgeScopeV1,
        };

        let operation = ImportAuthoredSource::contract().reference;
        let mut input = AuthoredSourceImportV1 {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            origin: AuthoredSourceOriginV1::SuppliedDocument,
            origin_reference: "customer document".into(),
            permission: DeclaredMaterialPermissionV1::InternalResearch,
            observed_at_utc_seconds: 123,
            text: "Customer supplied text".into(),
        };
        let bytes = serde_json::to_vec(&input).unwrap();
        assert!(matches!(
            decode(&operation, &bytes, "tenant"),
            Ok(Request::ImportSource(_))
        ));
        input.origin_reference = "media-pdf:forged".into();
        let bytes = serde_json::to_vec(&input).unwrap();
        assert!(matches!(
            decode(&operation, &bytes, "tenant"),
            Err(InvocationFailure::Storage(Failure::AdmissionDenied))
        ));
    }

    #[test]
    fn cms_decode_preserves_structural_diagnostics() {
        use editorial_core::cms_content::ContentIssueCodeV1;
        let input = br#"{"page":{"tenant_id":"tenant","site_key":"catalog","page_key":"home"},"expected_revision_id":null,"reason":"Create","content":{"title":"Home","meta_description":null,"blocks":[{"key":"intro","body":{"kind":"text","runs":[{"kind":"text","text":"First"}]},"evidence":[]},{"key":"intro","body":{"kind":"text","runs":[{"kind":"text","text":"Second"}]},"evidence":[]}]}}"#;
        let failure = match decode(&CommitCmsContent::contract().reference, input, "tenant") {
            Err(InvocationFailure::Content(CmsContentFailureV1::Structure { issue })) => issue,
            _ => panic!("expected exact CMS structure failure"),
        };
        assert_eq!(failure.code, ContentIssueCodeV1::DuplicateBlock);
        assert_eq!(failure.block_index, Some(1));
        let failure = CmsContentFailureV1::Structure { issue: failure };
        assert!(!failure.retryable());
        assert!(failure.to_string().contains("DuplicateBlock"));
        assert!(failure.to_string().contains("Some(1)"));
    }

    #[test]
    fn exact_contract_schemas_and_scoped_decode() {
        let writers = functions(Access::Writer);
        let readers = functions(Access::Reader);
        let unique: std::collections::BTreeSet<_> = writers.iter().chain(&readers).collect();
        assert_eq!(unique.len(), REGISTRATIONS.len() + 1);
        assert_eq!(writers.len() + readers.len(), REGISTRATIONS.len() + 1);
        let refs: std::collections::BTreeSet<_> =
            contracts().map(|contract| contract.reference).collect();
        assert_eq!(refs.len(), REGISTRATIONS.len());
        let catalog = catalog_document(&"a".repeat(40)).unwrap();
        for contract in contracts() {
            schema(&contract.reference)
                .unwrap()
                .validate(&contract)
                .unwrap();
            assert!(catalog.contains(contract.reference.id.as_str()));
            assert_eq!(contract.owner.0, "postgres_store");
            assert_eq!(contract.inputs.len(), 1);
            assert_eq!(contract.outputs.len(), 1);
            assert_eq!(contract.effects.len(), 1);
            assert!(decode(&contract.reference, br#"{"scope":{},"scope":{}}"#, "tenant").is_err());
            assert!(decode(
                &contract.reference,
                br#"{"scope":{"tenant_id":"foreign","context_key":"context"},"page":{"limit":0}}"#,
                "tenant"
            )
            .is_err());
        }
        assert!(catalog_document("dev").is_err());
        let read = br#"{"scope":{"tenant_id":"tenant","site_key":"catalog","topic_key":"furniture"},"schema_key":"products","version":{"kind":"exact","revision":1}}"#;
        let operation = ReadKnowledgeSchema::contract().reference;
        assert!(matches!(
            decode(&operation, read, "tenant"),
            Ok(Request::Read(_))
        ));
        assert!(decode(&operation, read, "foreign").is_err());
        let zero = br#"{"scope":{"tenant_id":"tenant","site_key":"catalog","topic_key":"furniture"},"schema_key":"products","version":{"kind":"exact","revision":0}}"#;
        assert!(decode(&operation, zero, "tenant").is_err());
        assert!(!Failure::OutcomeUnknown.retryable());
        assert!(!Failure::RevisionConflict.retryable());
    }
}
