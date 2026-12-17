//! Native independent vector owner. The existing Temporal History and
//! one-step SQL grant are mandatory before any paid provider request.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use knowledge_vector_core::{
    budget::{ModelTariff, SearchBudget, SearchUsage},
    execute_admitted_search, SearchConfig,
};
use operation_protocol::owner_failure_diagnostic::OwnerFailureDiagnosticV1;
use operation_protocol::{
    enforce_json_budget, owner_content_hash, AdmittedArtifactV1, Operation, OwnerInvocationV1,
    OwnerResultV1, OwnerValidationRequestV1, OwnerValidationResultV1, PinnedOwnerRouteV1, PortId,
    TemporalExecutionIdentityV4, TrustedRouteCatalog, DAG_MAX_RESULT_BYTES,
    OWNER_OPERATION_CHILD_TYPE_V1,
};
use sqlx::PgPool;
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, WorkflowHistory};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityOptions, ApplicationFailure, Runtime, Worker, WorkerOptions, WorkflowContext,
    WorkflowContextView, WorkflowResult, WorkflowTermination,
};
use truth_domain::operation_owner_schema_json::{
    decode_vector_search_result, encode_candidate_matches, encode_vector_search_catalog,
    encode_vector_search_receipt, knowledge_vector_owner_schema, prepare_vector_search_invocation,
    validate_vector_search_request, PreparedVectorSearchV1, VectorSearchReceiptV1,
};
use truth_domain::vector_candidates_contract::{
    CandidateMatchesV1, CandidateRankingV1, SearchCanonicalVectorCandidates,
};
use url::Url;
use uuid::Uuid;

mod embeddings;
mod multimodal;
mod rerank;
mod scoped_search;
mod source_index;
mod source_search;

const QUEUE: &str = "alegria-knowledge-vector-owner-v1";

fn route(build: &str) -> Result<PinnedOwnerRouteV1> {
    route_for(build, SearchCanonicalVectorCandidates::contract())
}

fn route_for(
    build: &str,
    contract: operation_protocol::OperationContract,
) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|b| b.is_ascii_hexdigit())
            && build.bytes().any(|b| b != b'0'),
        "immutable source SHA required"
    );
    Ok(PinnedOwnerRouteV1 {
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        contract_hash: contract.fingerprint()?,
        workflow_type: OWNER_OPERATION_CHILD_TYPE_V1.into(),
        task_queue: QUEUE.into(),
        build_id: build.into(),
    })
}

fn diagnostic_error(code: &'static str) -> std::io::Error {
    std::io::Error::other(
        OwnerFailureDiagnosticV1 {
            code: code.into(),
            item_index: None,
        }
        .temporal_message(),
    )
}

fn terminal(code: &'static str) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(diagnostic_error(code)))
}

fn workflow_error(
    _: truth_domain::verified_support_contract::KnowledgeFailureV1,
) -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(diagnostic_error(
        "knowledge.vector_search.invalid_request",
    )))
}

#[derive(sqlx::FromRow)]
struct Admission {
    grant_id: Uuid,
    source_hash: String,
    command_hash: String,
    collection: String,
    embedding_model: String,
    rerank_model: String,
    text_count: i32,
    embedding_token_limit: i64,
    rerank_token_limit: i64,
    embedding_rate: i64,
    rerank_rate: i64,
    max_cost: i64,
}

struct InstalledProvider {
    qdrant_url: String,
    collection: String,
    embedding: ModelTariff,
    rerank: ModelTariff,
    api_key: Option<String>,
    media_root: Option<PathBuf>,
}

impl InstalledProvider {
    fn from_env() -> Result<Self> {
        let qdrant_url = std::env::var("KNOWLEDGE_VECTOR_QDRANT_URL")?;
        let url = Url::parse(&qdrant_url)?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "invalid installed Qdrant endpoint"
        );
        let collection = std::env::var("KNOWLEDGE_VECTOR_COLLECTION")?;
        let api_key = match std::env::var("KNOWLEDGE_VECTOR_VOYAGE_API_KEY") {
            Ok(value) if !value.is_empty() => Some(value),
            Ok(_) | Err(std::env::VarError::NotPresent) => None,
            Err(error) => return Err(error.into()),
        };
        ensure!(
            !collection.trim().is_empty()
                && api_key.as_ref().is_none_or(|key| {
                    key.len() <= 8192 && !key.chars().any(|c| c.is_control() || c.is_whitespace())
                }),
            "invalid installed vector provider configuration"
        );
        let media_root = std::env::var_os("SEO_STATIC_RELEASE_ROOT").map(PathBuf::from);
        ensure!(
            media_root.as_ref().is_none_or(|root| root.is_absolute()),
            "invalid installed private media root"
        );
        Ok(Self {
            qdrant_url,
            collection,
            embedding: ModelTariff {
                model: std::env::var("KNOWLEDGE_VECTOR_EMBEDDING_MODEL")?,
                max_tokens_per_request: std::env::var("KNOWLEDGE_VECTOR_EMBEDDING_TOKEN_LIMIT")?
                    .parse()?,
                usd_micros_per_million_tokens: std::env::var("KNOWLEDGE_VECTOR_EMBEDDING_RATE")?
                    .parse()?,
            },
            rerank: ModelTariff {
                model: std::env::var("KNOWLEDGE_VECTOR_RERANK_MODEL")?,
                max_tokens_per_request: std::env::var("KNOWLEDGE_VECTOR_RERANK_TOKEN_LIMIT")?
                    .parse()?,
                usd_micros_per_million_tokens: std::env::var("KNOWLEDGE_VECTOR_RERANK_RATE")?
                    .parse()?,
            },
            api_key,
            media_root,
        })
    }

    fn config(&self) -> Option<SearchConfig<'_>> {
        Some(SearchConfig {
            qdrant_url: &self.qdrant_url,
            collection: &self.collection,
            embedding_model: &self.embedding.model,
            rerank_model: &self.rerank.model,
            voyage_api_key: self.api_key.as_deref()?,
        })
    }
}

impl Admission {
    fn verify(
        &self,
        prepared: &PreparedVectorSearchV1,
        command: &[u8],
        provider: &InstalledProvider,
    ) -> Result<SearchBudget> {
        ensure!(
            !self.grant_id.is_nil()
                && self.source_hash == prepared.source_hash()
                && self.command_hash == owner_content_hash(command)
                && self.collection == provider.collection
                && usize::try_from(self.text_count)? == prepared.query().texts.len(),
            "vector admission identity differs"
        );
        let embedding = ModelTariff {
            model: self.embedding_model.clone(),
            max_tokens_per_request: u64::try_from(self.embedding_token_limit)?,
            usd_micros_per_million_tokens: u64::try_from(self.embedding_rate)?,
        };
        let rerank = ModelTariff {
            model: self.rerank_model.clone(),
            max_tokens_per_request: u64::try_from(self.rerank_token_limit)?,
            usd_micros_per_million_tokens: u64::try_from(self.rerank_rate)?,
        };
        ensure!(
            embedding == provider.embedding && rerank == provider.rerank,
            "vector admission differs from installed provider tariff"
        );
        let budget = SearchBudget {
            embedding,
            rerank,
            max_provider_requests: prepared.query().max_paid_requests()?,
            max_cost_usd_micros: u64::try_from(self.max_cost)?,
        };
        ensure!(
            budget.maximum_cost(prepared.query())? == budget.max_cost_usd_micros,
            "vector admission monetary ceiling differs"
        );
        Ok(budget)
    }
}

#[derive(sqlx::FromRow)]
struct BeginResult {
    state: String,
    send_permit: Option<Uuid>,
    result: Option<Vec<u8>>,
    result_hash: Option<String>,
}

enum SendDecision {
    First(Uuid),
    Confirmed(Vec<u8>, String),
    Uncertain,
}

impl BeginResult {
    fn decide(self) -> Result<SendDecision> {
        match (
            self.state.as_str(),
            self.send_permit,
            self.result,
            self.result_hash,
        ) {
            ("started", Some(permit), None, None) if !permit.is_nil() => {
                Ok(SendDecision::First(permit))
            }
            ("confirmed", None, Some(bytes), Some(hash)) => {
                Ok(SendDecision::Confirmed(bytes, hash))
            }
            ("uncertain", None, None, None) => Ok(SendDecision::Uncertain),
            _ => anyhow::bail!("invalid send decision"),
        }
    }
}

#[derive(sqlx::FromRow)]
struct StoredReceipt {
    result_bytes: Vec<u8>,
    result_sha256: String,
    embedding_call_tokens: Vec<i64>,
    rerank_call_tokens: Vec<i64>,
    actual_cost: i64,
}

fn signed_tokens(tokens: &[u64]) -> Result<Vec<i64>> {
    Ok(tokens
        .iter()
        .copied()
        .map(i64::try_from)
        .collect::<Result<Vec<_>, _>>()?)
}

fn unsigned_tokens(tokens: &[i64]) -> Result<Vec<u64>> {
    Ok(tokens
        .iter()
        .copied()
        .map(u64::try_from)
        .collect::<Result<Vec<_>, _>>()?)
}

fn reranked_count(matches: &CandidateMatchesV1) -> usize {
    matches
        .groups
        .iter()
        .filter(|group| group.ranking == CandidateRankingV1::Reranked)
        .count()
}

struct VectorActivities {
    pool: PgPool,
    history_writer: Option<PgPool>,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
    provider: InstalledProvider,
}

fn read_error(error: sqlx::Error) -> ActivityError {
    let code = error.as_database_error().and_then(|e| e.code());
    if matches!(code.as_deref(), Some("P0002" | "40001" | "40P01"))
        || matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
    {
        ActivityError::application(ApplicationFailure::new(diagnostic_error(
            "knowledge.vector_search.admission_or_read_pending",
        )))
    } else {
        terminal("knowledge.vector_search.admission_denied")
    }
}

impl VectorActivities {
    async fn result_sha(&self, bytes: &[u8]) -> Result<String, ActivityError> {
        sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
            .bind(bytes)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| terminal("knowledge.vector_search.persistence_unknown"))
    }

    fn result(
        &self,
        invocation: &OwnerInvocationV1,
        admission: &Admission,
        bytes: Vec<u8>,
        usage: &SearchUsage,
        sha: &str,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let port = PortId::from("matches");
        let receipt = encode_vector_search_receipt(&VectorSearchReceiptV1 {
            grant_id: &admission.grant_id.to_string(),
            dispatch_execution_key: &checked.execution_key,
            source_content_hash: &admission.source_hash,
            result_sha256: sha,
            result_content_hash: &owner_content_hash(&bytes),
            collection: &admission.collection,
            embedding_model: &admission.embedding_model,
            rerank_model: &admission.rerank_model,
            embedding_call_tokens: &usage.embedding_call_tokens,
            rerank_call_tokens: &usage.rerank_call_tokens,
            calculated_cost_usd_micros: usage.cost_usd_micros,
        })
        .map_err(|_| terminal("knowledge.vector_search.invalid_receipt"))?;
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: SearchCanonicalVectorCandidates::contract().outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!(
                        "knowledge.vector_candidates.search:{}",
                        admission.grant_id
                    ),
                    payload: bytes,
                },
            )]),
            receipt_bytes: receipt,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "vector search result")
            .map_err(|_| terminal("knowledge.vector_search.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal("knowledge.vector_search.invalid_result"))?;
        Ok(result)
    }

    async fn execute(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != QUEUE
        {
            return Err(terminal("knowledge.vector_search.history_unverified"));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal("knowledge.vector_search.history_unverified"))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal("knowledge.vector_search.history_unverified"))?,
        };
        let proof = temporal_owner_history::attest_owner_invocation_with_producers(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            &self.routes,
            &[],
        )
        .await
        .map_err(|_| terminal("knowledge.vector_search.history_unverified"))?;
        let prepared = prepare_vector_search_invocation(invocation, &self.routes)
            .map_err(|_| terminal("knowledge.vector_search.invalid_request"))?;
        let source = &invocation.bound_inputs[&PortId::from("query")]
            .artifact
            .payload;
        let checked = &invocation.checked_dispatch;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| terminal("knowledge.vector_search.invalid_scope"))?;
        let admission: Admission = sqlx::query_as(
            "SELECT * FROM pipeline.read_knowledge_vector_admission_v1($1,$2,$3,$4)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .fetch_one(&self.pool)
        .await
        .map_err(read_error)?;
        let budget = admission
            .verify(&prepared, &invocation.command_bytes, &self.provider)
            .map_err(|_| terminal("knowledge.vector_search.admission_mismatch"))?;
        // A missing credential is a known no-send failure, not an uncertain
        // paid effect. Validate History and admission first, but do not claim
        // the irreversible dispatch until a transport is configured.
        let provider_config = self
            .provider
            .config()
            .ok_or_else(|| terminal("knowledge.vector_search.transport_unavailable"))?;
        let mut tx = self.pool.begin().await.map_err(read_error)?;
        let begin: BeginResult = sqlx::query_as(
            "SELECT * FROM pipeline.begin_knowledge_vector_v1($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(admission.grant_id)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .bind(&admission.source_hash)
        .bind(&admission.command_hash)
        .fetch_one(&mut *tx)
        .await
        .map_err(read_error)?;
        tx.commit().await.map_err(read_error)?;
        match begin
            .decide()
            .map_err(|_| terminal("knowledge.vector_search.invalid_send_decision"))?
        {
            SendDecision::Uncertain => Err(terminal("knowledge.vector_search.outcome_unknown")),
            SendDecision::Confirmed(bytes, sha) => {
                let saved: StoredReceipt = sqlx::query_as(
                    "SELECT * FROM pipeline.read_knowledge_vector_receipt_v1($1,$2,$3,$4)",
                )
                .bind(admission.grant_id)
                .bind(&invocation.parent.run_id)
                .bind(&execution.run_id)
                .bind(&checked.execution_key)
                .fetch_one(&self.pool)
                .await
                .map_err(read_error)?;
                let matches = decode_vector_search_result(prepared.query(), &bytes)
                    .map_err(|_| terminal("knowledge.vector_search.receipt_conflict"))?;
                if bytes != saved.result_bytes
                    || sha != saved.result_sha256
                    || sha != self.result_sha(&bytes).await?
                    || matches.collection != admission.collection
                    || matches.embedding_model != admission.embedding_model
                {
                    return Err(terminal("knowledge.vector_search.receipt_conflict"));
                }
                let usage = budget
                    .verify_usage(
                        prepared.query(),
                        &unsigned_tokens(&saved.embedding_call_tokens)
                            .map_err(|_| terminal("knowledge.vector_search.usage_invalid"))?,
                        &unsigned_tokens(&saved.rerank_call_tokens)
                            .map_err(|_| terminal("knowledge.vector_search.usage_invalid"))?,
                        reranked_count(&matches),
                        u64::try_from(saved.actual_cost)
                            .map_err(|_| terminal("knowledge.vector_search.usage_invalid"))?,
                    )
                    .map_err(|_| terminal("knowledge.vector_search.receipt_conflict"))?;
                self.result(invocation, &admission, bytes, &usage, &sha)
            }
            SendDecision::First(permit) => {
                let metered = execute_admitted_search(prepared.query(), &provider_config, &budget)
                    .await
                    .map_err(|_| terminal("knowledge.vector_search.outcome_unknown"))?;
                let bytes = encode_candidate_matches(prepared.query(), &metered.matches)
                    .map_err(|_| terminal("knowledge.vector_search.result_invalid"))?;
                let usage = budget
                    .verify_usage(
                        prepared.query(),
                        &metered.usage.embedding_call_tokens,
                        &metered.usage.rerank_call_tokens,
                        reranked_count(&metered.matches),
                        metered.usage.cost_usd_micros,
                    )
                    .map_err(|_| terminal("knowledge.vector_search.usage_invalid"))?;
                let sha = self.result_sha(&bytes).await?;
                let result = self.result(invocation, &admission, bytes.clone(), &usage, &sha)?;
                let mut tx = self.pool.begin().await.map_err(read_error)?;
                let stored: String = sqlx::query_scalar(
                    "SELECT pipeline.confirm_knowledge_vector_v1($1,$2,$3,$4,$5,$6,$7)",
                )
                .bind(admission.grant_id)
                .bind(permit)
                .bind(&checked.execution_key)
                .bind(&bytes)
                .bind(
                    signed_tokens(&usage.embedding_call_tokens)
                        .map_err(|_| terminal("knowledge.vector_search.usage_invalid"))?,
                )
                .bind(
                    signed_tokens(&usage.rerank_call_tokens)
                        .map_err(|_| terminal("knowledge.vector_search.usage_invalid"))?,
                )
                .bind(
                    i64::try_from(usage.cost_usd_micros)
                        .map_err(|_| terminal("knowledge.vector_search.usage_invalid"))?,
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(read_error)?;
                if stored != sha {
                    return Err(terminal("knowledge.vector_search.receipt_conflict"));
                }
                tx.commit().await.map_err(read_error)?;
                Ok(result)
            }
        }
    }
}

#[activities]
impl VectorActivities {
    #[activity(name = "search_knowledge_vector_owner_v1")]
    async fn search_knowledge_vector_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        if embeddings::is_embedding(&invocation.checked_dispatch.operation) {
            self.execute_embedding(&ctx, &invocation).await
        } else if multimodal::is_compute(&invocation.checked_dispatch.operation) {
            self.execute_multimodal_compute(&ctx, &invocation).await
        } else if multimodal::is_read(&invocation.checked_dispatch.operation)
            || multimodal::is_search(&invocation.checked_dispatch.operation)
        {
            self.execute_multimodal_read_or_search(&ctx, &invocation)
                .await
        } else if rerank::is_rerank(&invocation.checked_dispatch.operation) {
            self.execute_rerank(&ctx, &invocation).await
        } else if scoped_search::handles(&invocation.checked_dispatch.operation) {
            self.execute_scoped_search(&ctx, &invocation).await
        } else if source_search::is_text_search(&invocation.checked_dispatch.operation)
            || source_search::is_discovery(&invocation.checked_dispatch.operation)
            || source_search::is_matrix(&invocation.checked_dispatch.operation)
        {
            self.execute_standalone_search(&ctx, &invocation).await
        } else if source_search::is_source_search(&invocation.checked_dispatch.operation) {
            self.execute_source_search(&ctx, &invocation).await
        } else if source_index::is_source_index(&invocation.checked_dispatch.operation)
            || source_index::is_embedding_read(&invocation.checked_dispatch.operation)
        {
            self.execute_reference_operation(&ctx, &invocation).await
        } else {
            self.execute(&ctx, &invocation).await
        }
    }
}

#[workflow]
struct AlegriaOwnerValidateV1Workflow {
    request: OwnerValidationRequestV1,
}
#[workflow_methods]
impl AlegriaOwnerValidateV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, request: OwnerValidationRequestV1) -> Self {
        Self { request }
    }
    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerValidationResultV1> {
        let request = ctx.state(|s| s.request.clone());
        if embeddings::is_embedding(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_embedding_request(&request).map_err(
                |_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.embeddings.invalid"),
                    ))
                },
            )
        } else if multimodal::is_compute(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_multimodal_compute(&request)
                .map_err(|_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.multimodal.compute"),
                    ))
                })
        } else if multimodal::is_read(&request.operation)
            || multimodal::is_search(&request.operation)
        {
            truth_domain::operation_owner_schema_json::validate_multimodal_read_or_search(&request)
                .map_err(|_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.multimodal.invalid"),
                    ))
                })
        } else if rerank::is_rerank(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_rerank_request(&request).map_err(
                |_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.rerank.invalid"),
                    ))
                },
            )
        } else if scoped_search::handles(&request.operation) {
            scoped_search::validate(&request)
        } else if source_search::is_matrix(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_source_matrix(&request).map_err(
                |_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.source_matrix.invalid"),
                    ))
                },
            )
        } else if source_search::is_discovery(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_source_discovery(&request).map_err(
                |_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.source_discovery.invalid"),
                    ))
                },
            )
        } else if source_search::is_text_search(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_source_text_search(&request)
                .map_err(|_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.source_text.invalid"),
                    ))
                })
        } else if source_search::is_source_search(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_source_search_request(&request)
                .map_err(|_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.source_vectors.invalid"),
                    ))
                })
        } else if source_index::is_source_index(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_source_index_request(&request)
                .map_err(|_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.source_vectors.index"),
                    ))
                })
        } else if source_index::is_embedding_read(&request.operation) {
            truth_domain::operation_owner_schema_json::validate_embedding_read_request(&request)
                .map_err(|_| {
                    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                        diagnostic_error("knowledge.embeddings.read"),
                    ))
                })
        } else {
            validate_vector_search_request(&request).map_err(workflow_error)
        }
    }
}

#[workflow]
struct AlegriaOwnerOperationV1Workflow {
    invocation: OwnerInvocationV1,
}
#[workflow_methods]
impl AlegriaOwnerOperationV1Workflow {
    #[init]
    fn new(_ctx: &WorkflowContextView, invocation: OwnerInvocationV1) -> Self {
        Self { invocation }
    }
    #[run]
    async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<OwnerResultV1> {
        let invocation = ctx.state(|s| s.invocation.clone());
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(2400));
        // Retry only transient reads/preclaim uncertainty. SQL permanently
        // fences the paid send, even after an Activity process crash.
        options.retry_policy = Some(
            temporalio_common::RetryPolicy::builder()
                .maximum_attempts(3)
                .build(),
        );
        Ok(ctx
            .execute_activity(
                VectorActivities::search_knowledge_vector_owner_v1,
                invocation,
                options,
            )
            .await?)
    }
}

async fn run_worker() -> Result<()> {
    ensure!(
        std::env::var("ALEGRIA_ENABLE_KNOWLEDGE_VECTOR_OWNER_V1").as_deref() == Ok("true"),
        "explicit knowledge vector owner opt-in required"
    );
    let build = std::env::var("WORKER_BUILD_ID")?;
    let catalog = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
        .context("installed catalog required")?;
    let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog))?;
    let contract = SearchCanonicalVectorCandidates::contract();
    ensure!(
        bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
            && bundle.routes.trusted_snapshot_for([&contract.reference])? == vec![route(&build)?],
        "installed knowledge vector route mismatch"
    );
    bundle.verify_caller_schema(&contract.reference, &knowledge_vector_owner_schema()?)?;
    let embedding = embeddings::contract();
    ensure!(
        bundle.routes.catalog().contract(&embedding.reference) == Some(&embedding)
            && bundle.routes.trusted_snapshot_for([&embedding.reference])?
                == vec![route_for(&build, embedding.clone())?],
        "installed embedding route mismatch"
    );
    bundle.verify_caller_schema(
        &embedding.reference,
        &truth_domain::operation_owner_schema_json::embedding_owner_schema()?,
    )?;
    let source_search = source_search::contract();
    ensure!(
        bundle.routes.catalog().contract(&source_search.reference) == Some(&source_search)
            && bundle
                .routes
                .trusted_snapshot_for([&source_search.reference])?
                == vec![route_for(&build, source_search.clone())?]
            && bundle.native_start_mode(&source_search.reference)
                == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
        "installed source vector route mismatch"
    );
    bundle.verify_caller_schema(
        &source_search.reference,
        &truth_domain::operation_owner_schema_json::source_vector_search_owner_schema()?,
    )?;
    let source_index = source_index::contract();
    ensure!(
        bundle.routes.catalog().contract(&source_index.reference) == Some(&source_index)
            && bundle
                .routes
                .trusted_snapshot_for([&source_index.reference])?
                == vec![route_for(&build, source_index.clone())?]
            && bundle.native_start_mode(&source_index.reference)
                == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
        "installed source vector index route mismatch"
    );
    bundle.verify_caller_schema(
        &source_index.reference,
        &truth_domain::operation_owner_schema_json::source_vector_index_owner_schema()?,
    )?;
    let embedding_read = truth_domain::vector_embedding_contract::ReadEmbeddingResult::contract();
    ensure!(
        bundle.routes.catalog().contract(&embedding_read.reference) == Some(&embedding_read)
            && bundle
                .routes
                .trusted_snapshot_for([&embedding_read.reference])?
                == vec![route_for(&build, embedding_read.clone())?]
            && bundle.native_start_mode(&embedding_read.reference)
                == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
        "installed embedding read route mismatch"
    );
    bundle.verify_caller_schema(
        &embedding_read.reference,
        &truth_domain::operation_owner_schema_json::embedding_read_owner_schema()?,
    )?;
    let rerank = rerank::contract();
    ensure!(
        bundle.routes.catalog().contract(&rerank.reference) == Some(&rerank)
            && bundle.routes.trusted_snapshot_for([&rerank.reference])?
                == vec![route_for(&build, rerank.clone())?]
            && bundle.native_start_mode(&rerank.reference)
                == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
        "installed rerank route mismatch"
    );
    bundle.verify_caller_schema(
        &rerank.reference,
        &truth_domain::operation_owner_schema_json::rerank_owner_schema()?,
    )?;
    let text_search = source_search::text_contract();
    ensure!(
        bundle.routes.catalog().contract(&text_search.reference) == Some(&text_search)
            && bundle
                .routes
                .trusted_snapshot_for([&text_search.reference])?
                == vec![route_for(&build, text_search.clone())?]
            && bundle.native_start_mode(&text_search.reference)
                == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
        "installed source text route mismatch"
    );
    bundle.verify_caller_schema(
        &text_search.reference,
        &truth_domain::operation_owner_schema_json::source_text_search_owner_schema()?,
    )?;
    let discovery = source_search::discovery_contract();
    ensure!(
        bundle.routes.catalog().contract(&discovery.reference) == Some(&discovery)
            && bundle.routes.trusted_snapshot_for([&discovery.reference])?
                == vec![route_for(&build, discovery.clone())?]
            && bundle.native_start_mode(&discovery.reference)
                == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
        "installed source discovery route mismatch"
    );
    bundle.verify_caller_schema(
        &discovery.reference,
        &truth_domain::operation_owner_schema_json::source_discovery_owner_schema()?,
    )?;
    let matrix = source_search::matrix_contract();
    ensure!(
        bundle.routes.catalog().contract(&matrix.reference) == Some(&matrix)
            && bundle.routes.trusted_snapshot_for([&matrix.reference])?
                == vec![route_for(&build, matrix.clone())?]
            && bundle.native_start_mode(&matrix.reference)
                == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
        "installed source matrix route mismatch"
    );
    bundle.verify_caller_schema(
        &matrix.reference,
        &truth_domain::operation_owner_schema_json::source_matrix_owner_schema()?,
    )?;
    for (contract, schema) in [
        (
            multimodal::compute_contract(),
            truth_domain::operation_owner_schema_json::multimodal_compute_owner_schema()?,
        ),
        (
            multimodal::read_contract(),
            truth_domain::operation_owner_schema_json::multimodal_read_owner_schema()?,
        ),
        (
            multimodal::search_contract(),
            truth_domain::operation_owner_schema_json::multimodal_search_owner_schema()?,
        ),
    ] {
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route_for(&build, contract.clone())?]
                && bundle.native_start_mode(&contract.reference)
                    == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
            "installed multimodal route mismatch"
        );
        bundle.verify_caller_schema(&contract.reference, &schema)?;
    }
    for (contract, schema) in
        truth_domain::operation_owner_schema_json::stage_three_vector_read_schemas()?
    {
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route_for(&build, contract.clone())?]
                && bundle.native_start_mode(&contract.reference)
                    == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
            "installed versioned retrieval route mismatch"
        );
        bundle.verify_caller_schema(&contract.reference, &schema)?;
    }
    // The deployment injects any provider secret only into this dedicated
    // worker. A missing credential allows ValidateOnly and a diagnostic
    // refusal, never a paid claim. No caller/plan/catalog contains secrets.
    let dsn =
        std::env::var("KNOWLEDGE_VECTOR_DATABASE_URL").context("independent owner DSN required")?;
    let provider = InstalledProvider::from_env()?;
    let pool = PgPool::connect(&dsn)
        .await
        .map_err(|_| anyhow::anyhow!("knowledge vector owner database unavailable"))?;
    let rights:bool=sqlx::query_scalar(
        "SELECT current_user=session_user AND EXISTS(
          SELECT 1 FROM pg_roles r WHERE r.rolname=session_user AND r.rolcanlogin AND NOT r.rolinherit
          AND NOT r.rolsuper AND NOT r.rolbypassrls AND NOT r.rolcreaterole AND NOT r.rolcreatedb
          AND NOT r.rolreplication AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE m.member=r.oid))
         AND has_function_privilege(current_user,'pipeline.begin_knowledge_vector_v1(uuid,text,text,text,bytea,bytea,text,text)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.confirm_knowledge_vector_v1(uuid,uuid,text,bytea,bigint[],bigint[],bigint)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.read_knowledge_vector_admission_v1(uuid,text,bytea,bytea)','EXECUTE')
         AND has_function_privilege(current_user,'pipeline.read_knowledge_vector_receipt_v1(uuid,text,text,text)','EXECUTE')
         AND NOT has_any_column_privilege(current_user,'pipeline.knowledge_vector_attempts_v1','SELECT')
         AND NOT has_any_column_privilege(current_user,'pipeline.knowledge_vector_admissions_v1','INSERT')")
        .fetch_one(&pool).await.map_err(|_|anyhow::anyhow!("knowledge vector owner privileges unavailable"))?;
    ensure!(rights, "independent knowledge vector role not provisioned");
    let history_writer = match std::env::var("KNOWLEDGE_VECTOR_HISTORY_DATABASE_URL") {
        Ok(dsn) if !dsn.is_empty() => {
            let writer = PgPool::connect(&dsn)
                .await
                .context("knowledge vector History database unavailable")?;
            let can_record: bool = sqlx::query_scalar(
                "SELECT has_function_privilege(current_user,
                 'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)',
                 'EXECUTE')",
            )
            .fetch_one(&writer)
            .await?;
            let effect_can_record: bool = sqlx::query_scalar(
                "SELECT has_function_privilege(current_user,
                 'pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)',
                 'EXECUTE')",
            )
            .fetch_one(&pool)
            .await?;
            ensure!(
                can_record && !effect_can_record,
                "separate History principal required"
            );
            Some(writer)
        }
        Ok(_) | Err(std::env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let endpoint = std::env::var("TEMPORAL_URL")?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|e| anyhow::anyhow!("{e}"))?,
    )?;
    let connection = Connection::connect(
        ConnectionOptions::new(Url::parse(&endpoint)?)
            .identity(format!("alegria-knowledge-vector:{}", std::process::id()))
            .build(),
    )
    .await?;
    let client = Client::new(connection, ClientOptions::new(&namespace).build())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut options = WorkerOptions::new(QUEUE)
        .register_activities(VectorActivities {
            pool,
            history_writer,
            client: client.clone(),
            namespace,
            routes: bundle.routes,
            provider,
        })
        .build();
    options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
    options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
    Worker::new(&runtime, client, options)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .run()
        .await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if let Some(argument) = args.next() {
        if argument == "--export-trusted-catalog-v3" {
            ensure!(args.next().is_none(), "unexpected catalog export argument");
            let build = std::env::var("WORKER_BUILD_ID")?;
            println!(
                "{}",
                encode_vector_search_catalog(
                    &route(&build)?,
                    &route_for(&build, embeddings::contract())?,
                    &route_for(&build, source_search::contract())?,
                    &route_for(&build, source_index::contract())?,
                    &route_for(
                        &build,
                        truth_domain::vector_embedding_contract::ReadEmbeddingResult::contract()
                    )?,
                    &route_for(&build, rerank::contract())?,
                    &route_for(&build, source_search::text_contract())?,
                    &route_for(&build, source_search::discovery_contract())?,
                    &route_for(&build, source_search::matrix_contract())?,
                    &route_for(&build, multimodal::compute_contract())?,
                    &route_for(&build, multimodal::read_contract())?,
                    &route_for(&build, multimodal::search_contract())?,
                )?
            );
            return Ok(());
        }
        ensure!(
            argument == "--replay-history",
            "unknown knowledge vector owner command"
        );
        let path = args.next().context("missing History file")?;
        ensure!(args.next().is_none(), "unexpected replay argument");
        let history = WorkflowHistory::from_json(&std::fs::read(path)?)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut options = WorkflowReplayerOptions::new()
            .namespace("default".to_owned())
            .task_queue(QUEUE.to_owned())
            .build();
        options.register_workflow::<AlegriaOwnerValidateV1Workflow>()?;
        options.register_workflow::<AlegriaOwnerOperationV1Workflow>()?;
        WorkflowReplayer::new(options)
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .replay_workflow(history)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        println!("CI_TEMPORAL_KNOWLEDGE_VECTOR_OWNER_REPLAY=PASS");
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_vector_diagnostics_round_trip() {
        for code in [
            "knowledge.vector_search.admission_denied",
            "knowledge.vector_search.admission_or_read_pending",
            "knowledge.vector_search.transport_unavailable",
            "knowledge.multimodal.compute.transport_unavailable",
            "knowledge.multimodal.read_receipt_denied",
            "knowledge.multimodal.search_receipt_denied",
            "knowledge.source_vectors.invalid",
        ] {
            let error = diagnostic_error(code);
            let diagnostic =
                OwnerFailureDiagnosticV1::from_temporal_message(&error.to_string()).unwrap();
            assert_eq!(diagnostic.code, code);
            assert_eq!(diagnostic.item_index, None);
        }
    }

    #[test]
    fn send_decision_is_exclusive_and_never_reissues_permit() {
        let permit = Uuid::new_v4();
        assert!(
            matches!(BeginResult{state:"started".into(),send_permit:Some(permit),result:None,result_hash:None}.decide().unwrap(),SendDecision::First(value) if value==permit)
        );
        assert!(matches!(
            BeginResult {
                state: "uncertain".into(),
                send_permit: None,
                result: None,
                result_hash: None
            }
            .decide()
            .unwrap(),
            SendDecision::Uncertain
        ));
        assert!(BeginResult {
            state: "confirmed".into(),
            send_permit: Some(permit),
            result: Some(vec![1]),
            result_hash: Some("hash".into())
        }
        .decide()
        .is_err());
    }

    #[test]
    fn absent_credential_has_no_provider_transport() {
        let tariff = ModelTariff {
            model: "fixture-model".into(),
            max_tokens_per_request: 100,
            usd_micros_per_million_tokens: 100_000,
        };
        let mut provider = InstalledProvider {
            qdrant_url: "http://127.0.0.1:1".into(),
            collection: "fixture-collection".into(),
            embedding: tariff.clone(),
            rerank: tariff,
            api_key: None,
            media_root: None,
        };
        assert!(provider.config().is_none());
        provider.api_key = Some("unit-test-credential".into());
        assert_eq!(
            provider.config().unwrap().voyage_api_key,
            "unit-test-credential"
        );
    }

    #[test]
    fn route_is_exact_and_build_pinned() {
        let compiled = route(&"a".repeat(40)).unwrap();
        assert_eq!(
            compiled.operation,
            SearchCanonicalVectorCandidates::contract().reference
        );
        assert_eq!(compiled.task_queue, QUEUE);
        assert!(route("dev").is_err());
    }
}
