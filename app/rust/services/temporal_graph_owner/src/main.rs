//! Independent native Neo4j owner. Large bodies are resolved only through
//! the PostgreSQL admission call, bound to the exact typed Temporal input.
use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{ensure, Context, Result};
use graph_neo4j::{site_graph, Graph};
use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
use operation_protocol::owner_schema_json::typed_owner_schema;
use operation_protocol::{
    decode_unique_schema_json, named_owner_schema, ArtifactBinding, Operation, OperationContract,
    OperationDagRunV6, OperationRef, OwnerInvocationV1, OwnerPayloadResultError, OwnerResultV1,
    OwnerSchemaErrorV3, OwnerValidationRequestV1, OwnerValidationResultV1,
    PinnedOwnerOperationSchemaV3, PinnedOwnerRouteV1, PortId, TemporalExecutionIdentityV4,
    TrustedRouteCatalog, OWNER_OPERATION_CHILD_TYPE_V1,
};
use projection_contracts::graph::{
    stage4::ReadGraphNeighborhoodV2, AnalyzeGraphCommunities, AnalyzeGraphImpact,
    AnalyzeGraphPageRank, AnalyzeGraphSimilarity, DiscoverGraphLinkCandidates,
    GraphCommunityQueryV1, GraphCommunitySelectionV1, GraphCorpusV1, GraphCoverageV1,
    GraphFailureV1 as Failure, GraphImpactSelectionV1, GraphLinkCandidateQueryV1,
    GraphLinkCandidateSelectionV1, GraphNeighborhoodQueryV1, GraphNeighborhoodSelectionV1,
    GraphPageRankQueryV1, GraphPageRankSelectionV1, GraphRevisionImpactResultV1, GraphRevisionV1,
    GraphSimilarityQueryV1, GraphSimilaritySelectionV1, GraphSnapshotV1,
    MaterializeGraphProjection, ReadGraphNeighborhood, GRAPH_ARTIFACT_BYTES, GRAPH_RECEIPT_BYTES,
};
use serde::de::DeserializeOwned;
use sqlx::PgPool;
use temporal_owner_history::RequiredProducer;
use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, WorkflowHistory};
use temporalio_macros::{activities, workflow, workflow_methods};
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use temporalio_sdk::runtime::RuntimeOptions;
use temporalio_sdk::workflow_replayer::{WorkflowReplayer, WorkflowReplayerOptions};
use temporalio_sdk::{
    ActivityOptions, ApplicationFailure, Runtime, Worker, WorkerOptions, WorkflowContext,
    WorkflowContextView, WorkflowResult, WorkflowTermination,
};
use url::Url;
use uuid::Uuid;

const QUEUE: &str = "alegria-graph-owner-v1";
const MATERIALIZE_SQL: &str = "pipeline.authorize_graph_materialize_v1(uuid,text,bytea,bytea,text)";
const NEIGHBORHOOD_SQL: &str =
    "pipeline.authorize_graph_neighborhood_v1(uuid,text,bytea,text,bytea,bytea)";
const PAGERANK_SQL: &str = "pipeline.authorize_graph_pagerank_v1(uuid,text,bytea,text,bytea,bytea)";
const COMMUNITIES_SQL: &str =
    "pipeline.authorize_graph_communities_v1(uuid,text,bytea,text,bytea,bytea)";
const SIMILARITY_SQL: &str =
    "pipeline.authorize_graph_similarity_v1(uuid,text,bytea,text,bytea,bytea)";
const IMPACT_SQL: &str = "pipeline.authorize_graph_impact_v1(uuid,text,bytea,text,bytea,bytea)";
const LINKS_SQL: &str = "pipeline.authorize_graph_links_v1(uuid,text,bytea,text,bytea,bytea)";
const HISTORY_SQL: &str = "pipeline.record_site_architect_produced_input_v1(uuid,text,bytea,text,text,text,integer,bytea,jsonb)";

struct Registration {
    contract: fn() -> OperationContract,
    schema: fn() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>,
}

macro_rules! named_graph_operation {
    ($operation:ty, $($field:ident),+) => {
        Registration {
            contract: <$operation>::contract,
            schema: || named_owner_schema!($operation, $($field),+),
        }
    };
}

const OPERATIONS: [Registration; 8] = [
    Registration {
        contract: MaterializeGraphProjection::contract,
        schema: typed_owner_schema::<MaterializeGraphProjection>,
    },
    named_graph_operation!(ReadGraphNeighborhood, projection, selection),
    named_graph_operation!(ReadGraphNeighborhoodV2, projection, selection),
    named_graph_operation!(AnalyzeGraphPageRank, projection, selection),
    named_graph_operation!(AnalyzeGraphCommunities, projection, selection),
    named_graph_operation!(AnalyzeGraphSimilarity, projection, selection),
    named_graph_operation!(AnalyzeGraphImpact, snapshot, selection),
    named_graph_operation!(DiscoverGraphLinkCandidates, projection, selection),
];

fn contract_for(operation: &OperationRef) -> Result<OperationContract, Failure> {
    OPERATIONS
        .iter()
        .map(|entry| (entry.contract)())
        .find(|c| &c.reference == operation)
        .ok_or(Failure::InvalidQuery)
}

fn route(contract: &OperationContract, build: &str) -> Result<PinnedOwnerRouteV1> {
    ensure!(
        build.len() == 40
            && build.bytes().all(|b| b.is_ascii_hexdigit())
            && build.bytes().any(|b| b != b'0'),
        "immutable graph owner build required"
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

fn catalog_document(build: &str) -> Result<String> {
    let entries = OPERATIONS.iter().map(|entry| {
        let contract = (entry.contract)();
        Ok(serde_json::json!({
            "contract": contract,
            "route": route(&contract, build)?,
            "owner_schema": (entry.schema)()?,
            "parameter_schema": {"type":"object","additionalProperties":false},
            "native_effect_admission": trusted_owner_catalog::NativeEffectAdmissionV1::LocalPolicyV1
        }))
    }).collect::<Result<Vec<_>>>()?;
    Ok(serde_json::to_string(
        &serde_json::json!({"schema_revision":3,"entries":entries}),
    )?)
}

fn decode<T: DeserializeOwned>(bytes: &[u8], limit: usize) -> Result<T, Failure> {
    if bytes.is_empty() || bytes.len() > limit {
        return Err(Failure::ResultTooLarge);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    serde_json::from_value(value).map_err(|_| Failure::WireInvalid)
}

fn validate_revision(revision: &GraphRevisionV1, tenant: &str) -> Result<(), Failure> {
    revision.validate(tenant)
}

fn decode_snapshot(bytes: &[u8], tenant: &str) -> Result<GraphSnapshotV1, Failure> {
    let snapshot: GraphSnapshotV1 = decode(bytes, GRAPH_ARTIFACT_BYTES)?;
    snapshot.validate(tenant)?;
    validate_revision(&snapshot.projection, tenant)?;
    if !matches!(
        snapshot.coverage,
        GraphCoverageV1::WholeRevision | GraphCoverageV1::StoredRevision
    ) {
        return Err(Failure::ProjectionIncomplete);
    }
    Ok(snapshot)
}

// The admitted PostgreSQL receipt is already bounded and hash-checked by
// SQL. Deserialize straight into the DTO, without a second full JSON tree.
fn decode_stored_receipt(
    reference: &GraphSnapshotV1,
    bytes: &[u8],
    tenant: &str,
) -> Result<GraphSnapshotV1, Failure> {
    if bytes.len() > GRAPH_RECEIPT_BYTES {
        return Err(Failure::InvalidSnapshot);
    }
    let full: GraphSnapshotV1 = serde_json::from_slice(bytes).map_err(|_| Failure::WireInvalid)?;
    reference.resolve_receipt(full, tenant)
}

fn validate_request(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1, Failure> {
    let contract = contract_for(&request.operation)?;
    request
        .verify_contract(&contract, b"{}")
        .map_err(|_| Failure::AdmissionDenied)?;
    let tenant = &request.scope.tenant_id;
    if contract.reference == MaterializeGraphProjection::contract().reference {
        if let Some(input) = request.external_inputs.get(&PortId::from("input")) {
            decode_snapshot(&input.payload, tenant)?;
        }
    } else {
        if let Some(input) = request.external_inputs.get(&PortId::from("projection")) {
            validate_revision(&decode(&input.payload, 8192)?, tenant)?;
        }
        let selection = request
            .external_inputs
            .get(&PortId::from("selection"))
            .ok_or(Failure::InvalidQuery)?;
        if contract.reference == AnalyzeGraphPageRank::contract().reference {
            let selection = decode::<GraphPageRankSelectionV1>(&selection.payload, 8192)?;
            selection.validate()?;
            if let Some(input) = request.external_inputs.get(&PortId::from("projection")) {
                GraphPageRankQueryV1 {
                    projection: decode(&input.payload, 8192)?,
                    selection,
                }
                .validate(tenant)?;
            }
        } else if contract.reference == AnalyzeGraphCommunities::contract().reference {
            let selection = decode::<GraphCommunitySelectionV1>(&selection.payload, 8192)?;
            selection.validate()?;
            if let Some(input) = request.external_inputs.get(&PortId::from("projection")) {
                GraphCommunityQueryV1 {
                    projection: decode(&input.payload, 8192)?,
                    selection,
                }
                .validate(tenant)?;
            }
        } else if contract.reference == AnalyzeGraphSimilarity::contract().reference {
            let selection = decode::<GraphSimilaritySelectionV1>(&selection.payload, 8192)?;
            selection.validate()?;
            if let Some(input) = request.external_inputs.get(&PortId::from("projection")) {
                GraphSimilarityQueryV1 {
                    projection: decode(&input.payload, 8192)?,
                    selection,
                }
                .validate(tenant)?;
            }
        } else if contract.reference == AnalyzeGraphImpact::contract().reference {
            let selection = decode::<GraphImpactSelectionV1>(&selection.payload, 8192)?;
            selection.validate()?;
            if let Some(input) = request.external_inputs.get(&PortId::from("snapshot")) {
                let snapshot: GraphSnapshotV1 = decode(&input.payload, GRAPH_ARTIFACT_BYTES)?;
                validate_revision(&snapshot.projection, tenant)?;
                GraphRevisionImpactResultV1::from_snapshot(snapshot, selection, tenant)?;
            }
        } else if contract.reference == DiscoverGraphLinkCandidates::contract().reference {
            let selection = decode::<GraphLinkCandidateSelectionV1>(&selection.payload, 8192)?;
            selection.validate()?;
            if let Some(input) = request.external_inputs.get(&PortId::from("projection")) {
                GraphLinkCandidateQueryV1 {
                    projection: decode(&input.payload, 8192)?,
                    selection,
                }
                .validate(tenant)?;
            }
        } else {
            decode::<GraphNeighborhoodSelectionV1>(&selection.payload, 8192)?.validate()?;
        }
    }
    OwnerValidationResultV1::accepted(request).map_err(|_| Failure::AdmissionDenied)
}

fn terminal(failure: Failure) -> ActivityError {
    ActivityError::application(ApplicationFailure::non_retryable(std::io::Error::other(
        failure.temporal_message(),
    )))
}

fn provider_error(error: anyhow::Error) -> ActivityError {
    if let Some(failure) = error.downcast_ref::<Failure>() {
        return terminal(*failure);
    }
    // Never log source bodies, connection strings or provider credentials.
    ActivityError::application(ApplicationFailure::new(std::io::Error::other(
        Failure::ProjectionUnavailable.temporal_message(),
    )))
}

fn sql_error(error: sqlx::Error) -> ActivityError {
    let code = error.as_database_error().and_then(|db| db.code());
    eprintln!(
        "GRAPH_OWNER_SQLSTATE={}",
        code.as_deref().unwrap_or("transport")
    );
    if matches!(code.as_deref(), Some("P0002" | "40001" | "40P01"))
        || matches!(error, sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)
    {
        ActivityError::application(ApplicationFailure::new(std::io::Error::other(
            Failure::ProjectionUnavailable.temporal_message(),
        )))
    } else {
        terminal(Failure::AdmissionDenied)
    }
}

struct GraphActivities {
    graph: Graph,
    pool: PgPool,
    history_writer: PgPool,
    client: Client,
    namespace: String,
    routes: TrustedRouteCatalog,
}

#[activities]
impl GraphActivities {
    #[activity(name = "execute_graph_owner_v1")]
    async fn execute_graph_owner_v1(
        self: Arc<Self>,
        ctx: ActivityContext,
        invocation: OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let contract = contract_for(&checked.operation).map_err(terminal)?;
        invocation
            .verify_integrity(&self.routes)
            .map_err(|_| terminal(Failure::AdmissionDenied))?;
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != QUEUE
            || invocation.command_bytes != b"{}"
        {
            return Err(terminal(Failure::HistoryUnverified));
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info
                .workflow_id
                .clone()
                .ok_or_else(|| terminal(Failure::HistoryUnverified))?,
            run_id: info
                .workflow_run_id
                .clone()
                .ok_or_else(|| terminal(Failure::HistoryUnverified))?,
        };
        let materialize = contract.reference == MaterializeGraphProjection::contract().reference;
        let impact = contract.reference == AnalyzeGraphImpact::contract().reference;
        let port = PortId::from(if materialize {
            "input"
        } else if impact {
            "snapshot"
        } else {
            "projection"
        });
        let bound = invocation
            .bound_inputs
            .get(&port)
            .ok_or_else(|| terminal(Failure::InvalidQuery))?;
        let producer = if materialize {
            let snapshot = decode_snapshot(&bound.artifact.payload, &checked.scope.tenant_id)
                .map_err(terminal)?;
            let id = match snapshot.projection.corpus {
                GraphCorpusV1::TopicKnowledgeHistory { .. } => "graph.knowledge_history.prepare",
                GraphCorpusV1::TopicPageInventory { .. } => "graph.page_inventory.prepare",
                GraphCorpusV1::TopicGraph { .. } => "graph.topic.prepare",
                GraphCorpusV1::SiteRevision => "graph.site.prepare",
            };
            OperationRef {
                id: id.into(),
                revision: 1,
            }
        } else if impact {
            ReadGraphNeighborhood::contract().reference
        } else {
            MaterializeGraphProjection::contract().reference
        };
        let output = PortId::from("output");
        let site_source = materialize && producer.id.as_str() == "graph.site.prepare";
        let required = if !site_source && matches!(&bound.source, ArtifactBinding::Produced { .. })
        {
            vec![RequiredProducer {
                consumer_port: &port,
                operation: &producer,
                output_port: &output,
            }]
        } else {
            Vec::new()
        };
        let proof = temporal_owner_history::attest_owner_invocation_with_producers(
            &self.client,
            &self.namespace,
            &invocation,
            &execution,
            &self.routes,
            &required,
        )
        .await
        .map_err(|_| terminal(Failure::HistoryUnverified))?;
        // The v1 and v2 site producers deliberately share the graph snapshot
        // wire. Resolve the exact allowed producer from the attested parent.
        if site_source {
            if let ArtifactBinding::Produced {
                producer: instance,
                port,
                ..
            } = &bound.source
            {
                let parent: OperationDagRunV6 = serde_json::from_slice(proof.parent_start_bytes())
                    .map_err(|_| terminal(Failure::HistoryUnverified))?;
                if port != &output
                    || !parent.plan.nodes.iter().any(|node| {
                        &node.instance == instance
                            && node.operation.id == producer.id
                            && matches!(node.operation.revision, 1 | 2)
                    })
                {
                    return Err(terminal(Failure::HistoryUnverified));
                }
            }
        }
        let tenant = &checked.scope.tenant_id;
        let run = Uuid::parse_str(&checked.scope.run_id)
            .map_err(|_| terminal(Failure::AdmissionDenied))?;
        if let Some(evidence) = proof
            .verified_produced_input(&invocation, &port)
            .map_err(|_| terminal(Failure::HistoryUnverified))?
        {
            let saved: bool = sqlx::query_scalar(
                "SELECT pipeline.record_site_architect_produced_input_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(checked.instance.as_str())
            .bind(port.as_str())
            .bind(bound.artifact.schema.id.as_str())
            .bind(i32::try_from(bound.artifact.schema.revision).map_err(|_| terminal(Failure::WireInvalid))?)
            .bind(&bound.artifact.payload)
            .bind(sqlx::types::Json(evidence))
            .fetch_one(&self.history_writer)
            .await.map_err(sql_error)?;
            if !saved {
                return Err(terminal(Failure::HistoryUnverified));
            }
        }
        let bytes = if materialize {
            let snapshot = decode_snapshot(&bound.artifact.payload, tenant).map_err(terminal)?;
            let receipt: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT pipeline.authorize_graph_materialize_v1($1,$2,$3,$4,$5)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(&bound.artifact.payload)
            .bind(checked.instance.as_str())
            .fetch_one(&self.pool)
            .await
            .map_err(sql_error)?;
            let snapshot = match (receipt, &snapshot.coverage) {
                (Some(bytes), GraphCoverageV1::StoredRevision) => {
                    decode_stored_receipt(&snapshot, &bytes, tenant).map_err(terminal)?
                }
                (None, GraphCoverageV1::WholeRevision) => snapshot,
                _ => return Err(terminal(Failure::ProjectionIncomplete)),
            };
            site_graph::materialize(&self.graph, &snapshot, tenant)
                .await
                .map_err(provider_error)?;
            serde_json::to_vec(&snapshot.projection)
        } else {
            let selection = invocation
                .bound_inputs
                .get(&PortId::from("selection"))
                .ok_or_else(|| terminal(Failure::InvalidQuery))?;
            if !matches!(&selection.source, ArtifactBinding::External { .. }) {
                return Err(terminal(Failure::AdmissionDenied));
            }
            let projection: GraphRevisionV1 = if impact {
                decode::<GraphSnapshotV1>(&bound.artifact.payload, GRAPH_ARTIFACT_BYTES)
                    .map_err(terminal)?
                    .projection
            } else {
                decode(&bound.artifact.payload, 8192).map_err(terminal)?
            };
            validate_revision(&projection, tenant).map_err(terminal)?;
            let page_rank = contract.reference == AnalyzeGraphPageRank::contract().reference;
            if page_rank {
                let request = GraphPageRankQueryV1 {
                    projection,
                    selection: decode(&selection.artifact.payload, 8192).map_err(terminal)?,
                };
                request.validate(tenant).map_err(terminal)?;
                sqlx::query("SELECT pipeline.authorize_graph_pagerank_v1($1,$2,$3,$4,$5,$6)")
                    .bind(run)
                    .bind(&invocation.parent.run_id)
                    .bind(proof.parent_start_bytes())
                    .bind(checked.instance.as_str())
                    .bind(&bound.artifact.payload)
                    .bind(&selection.artifact.payload)
                    .execute(&self.pool)
                    .await
                    .map_err(sql_error)?;
                let result = site_graph::page_rank(&self.graph, &request, tenant)
                    .await
                    .map_err(provider_error)?;
                serde_json::to_vec(&result)
            } else if contract.reference == AnalyzeGraphCommunities::contract().reference {
                let request = GraphCommunityQueryV1 {
                    projection,
                    selection: decode(&selection.artifact.payload, 8192).map_err(terminal)?,
                };
                request.validate(tenant).map_err(terminal)?;
                sqlx::query("SELECT pipeline.authorize_graph_communities_v1($1,$2,$3,$4,$5,$6)")
                    .bind(run)
                    .bind(&invocation.parent.run_id)
                    .bind(proof.parent_start_bytes())
                    .bind(checked.instance.as_str())
                    .bind(&bound.artifact.payload)
                    .bind(&selection.artifact.payload)
                    .execute(&self.pool)
                    .await
                    .map_err(sql_error)?;
                let result = site_graph::communities(&self.graph, &request, tenant)
                    .await
                    .map_err(provider_error)?;
                serde_json::to_vec(&result)
            } else if contract.reference == AnalyzeGraphSimilarity::contract().reference {
                let request = GraphSimilarityQueryV1 {
                    projection,
                    selection: decode(&selection.artifact.payload, 8192).map_err(terminal)?,
                };
                request.validate(tenant).map_err(terminal)?;
                sqlx::query("SELECT pipeline.authorize_graph_similarity_v1($1,$2,$3,$4,$5,$6)")
                    .bind(run)
                    .bind(&invocation.parent.run_id)
                    .bind(proof.parent_start_bytes())
                    .bind(checked.instance.as_str())
                    .bind(&bound.artifact.payload)
                    .bind(&selection.artifact.payload)
                    .execute(&self.pool)
                    .await
                    .map_err(sql_error)?;
                let result = site_graph::node_similarity(&self.graph, &request, tenant)
                    .await
                    .map_err(provider_error)?;
                serde_json::to_vec(&result)
            } else if impact {
                let snapshot: GraphSnapshotV1 =
                    decode(&bound.artifact.payload, GRAPH_ARTIFACT_BYTES).map_err(terminal)?;
                let selection_value: GraphImpactSelectionV1 =
                    decode(&selection.artifact.payload, 8192).map_err(terminal)?;
                let result =
                    GraphRevisionImpactResultV1::from_snapshot(snapshot, selection_value, tenant)
                        .map_err(terminal)?;
                sqlx::query("SELECT pipeline.authorize_graph_impact_v1($1,$2,$3,$4,$5,$6)")
                    .bind(run)
                    .bind(&invocation.parent.run_id)
                    .bind(proof.parent_start_bytes())
                    .bind(checked.instance.as_str())
                    .bind(&bound.artifact.payload)
                    .bind(&selection.artifact.payload)
                    .execute(&self.pool)
                    .await
                    .map_err(sql_error)?;
                // A produced snapshot is attested to G02's actual History.
                // A saved external snapshot must be corroborated against
                // the immutable physical revision before claiming closure.
                if matches!(&bound.source, ArtifactBinding::External { .. }) {
                    let actual = site_graph::neighborhood(
                        &self.graph,
                        &GraphNeighborhoodQueryV1 {
                            projection,
                            selection: result.selection.neighborhood(),
                        },
                        tenant,
                    )
                    .await
                    .map_err(provider_error)?;
                    if actual != result.snapshot {
                        return Err(terminal(Failure::ProjectionIncomplete));
                    }
                }
                serde_json::to_vec(&result)
            } else if contract.reference == DiscoverGraphLinkCandidates::contract().reference {
                let request = GraphLinkCandidateQueryV1 {
                    projection,
                    selection: decode(&selection.artifact.payload, 8192).map_err(terminal)?,
                };
                request.validate(tenant).map_err(terminal)?;
                sqlx::query("SELECT pipeline.authorize_graph_links_v1($1,$2,$3,$4,$5,$6)")
                    .bind(run)
                    .bind(&invocation.parent.run_id)
                    .bind(proof.parent_start_bytes())
                    .bind(checked.instance.as_str())
                    .bind(&bound.artifact.payload)
                    .bind(&selection.artifact.payload)
                    .execute(&self.pool)
                    .await
                    .map_err(sql_error)?;
                let result = site_graph::link_candidates(
                    &self.graph,
                    &request.projection,
                    &request.selection,
                    tenant,
                )
                .await
                .map_err(provider_error)?;
                serde_json::to_vec(&result)
            } else {
                let request = GraphNeighborhoodQueryV1 {
                    projection,
                    selection: decode(&selection.artifact.payload, 8192).map_err(terminal)?,
                };
                request.validate(tenant).map_err(terminal)?;
                sqlx::query("SELECT pipeline.authorize_graph_neighborhood_v1($1,$2,$3,$4,$5,$6)")
                    .bind(run)
                    .bind(&invocation.parent.run_id)
                    .bind(proof.parent_start_bytes())
                    .bind(checked.instance.as_str())
                    .bind(&bound.artifact.payload)
                    .bind(&selection.artifact.payload)
                    .execute(&self.pool)
                    .await
                    .map_err(sql_error)?;
                if contract.reference == ReadGraphNeighborhoodV2::contract().reference {
                    let result = site_graph::neighborhood_v2(&self.graph, &request, tenant)
                        .await
                        .map_err(provider_error)?;
                    serde_json::to_vec(&result)
                } else {
                    let snapshot = site_graph::neighborhood(&self.graph, &request, tenant)
                        .await
                        .map_err(provider_error)?;
                    serde_json::to_vec(&snapshot)
                }
            }
        }
        .map_err(|_| terminal(Failure::WireInvalid))?;
        OwnerResultV1::from_single_payload(checked, &self.routes, bytes, "neo4j.graph.v1", None)
            .map_err(|error| {
                terminal(match error {
                    OwnerPayloadResultError::Wire(_) => Failure::WireInvalid,
                    OwnerPayloadResultError::Budget(_) => Failure::ResultTooLarge,
                    OwnerPayloadResultError::Integrity(_) => Failure::ProjectionIncomplete,
                })
            })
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
        let request = ctx.state(|state| state.request.clone());
        validate_request(&request).map_err(|failure| {
            WorkflowTermination::failed_application(ApplicationFailure::non_retryable(
                std::io::Error::other(failure.temporal_message()),
            ))
        })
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
        let invocation = ctx.state(|state| state.invocation.clone());
        let mut options = ActivityOptions::schedule_to_close_timeout(Duration::from_secs(300));
        options.retry_policy = Some(
            temporalio_common::RetryPolicy::builder()
                .maximum_attempts(3)
                .build(),
        );
        Ok(ctx
            .execute_activity(GraphActivities::execute_graph_owner_v1, invocation, options)
            .await?)
    }
}

async fn check_role(pool: &PgPool, functions: &[&str]) -> Result<()> {
    let functions: Vec<_> = functions.iter().map(|s| (*s).to_string()).collect();
    let allowed: bool = sqlx::query_scalar(
        "SELECT current_user=session_user AND EXISTS(
          SELECT 1 FROM pg_roles r WHERE r.rolname=session_user AND r.rolcanlogin AND NOT r.rolinherit
          AND NOT r.rolsuper AND NOT r.rolbypassrls AND NOT r.rolcreaterole AND NOT r.rolcreatedb
          AND NOT r.rolreplication AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE m.member=r.oid))
         AND NOT EXISTS(SELECT 1 FROM unnest($1::text[]) f(signature)
            WHERE to_regprocedure(f.signature) IS NULL
               OR NOT has_function_privilege(current_user,to_regprocedure(f.signature),'EXECUTE'))
         AND NOT EXISTS(SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
             WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
               AND c.relkind IN ('r','p','v','m','f')
               AND (has_any_column_privilege(current_user,c.oid,'SELECT')
                 OR has_any_column_privilege(current_user,c.oid,'INSERT')
                 OR has_any_column_privilege(current_user,c.oid,'UPDATE')
                 OR has_table_privilege(current_user,c.oid,'DELETE')
                 OR has_table_privilege(current_user,c.oid,'TRUNCATE')))
         AND NOT EXISTS(SELECT 1 FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
             WHERE n.nspname !~ '^pg_' AND n.nspname<>'information_schema'
               AND p.prosecdef AND has_function_privilege(current_user,p.oid,'EXECUTE')
               AND p.oid <> 'pipeline.current_session_tenant_v1()'::regprocedure
               AND NOT EXISTS(SELECT 1 FROM unnest($1::text[]) f(signature)
                               WHERE p.oid=to_regprocedure(f.signature)))",
    ).bind(functions).fetch_one(pool).await?;
    ensure!(allowed, "independent graph SQL capability denied");
    Ok(())
}

async fn run_worker() -> Result<()> {
    let build = std::env::var("WORKER_BUILD_ID")?;
    let catalog = std::env::var_os("TEMPORAL_OPERATION_DAG_CATALOG_PATH")
        .context("installed catalog required")?;
    let bundle = trusted_owner_catalog::load_trusted_owner_bundle(Path::new(&catalog))?;
    for entry in &OPERATIONS {
        let contract = (entry.contract)();
        ensure!(
            bundle.routes.catalog().contract(&contract.reference) == Some(&contract)
                && bundle.routes.trusted_snapshot_for([&contract.reference])?
                    == vec![route(&contract, &build)?]
                && bundle.native_start_mode(&contract.reference)
                    == Some(trusted_owner_catalog::NativeStartModeV1::InstalledPolicy),
            "installed graph route mismatch"
        );
        bundle.verify_caller_schema(&contract.reference, &(entry.schema)()?)?;
    }
    let pool = PgPool::connect(&std::env::var("GRAPH_OWNER_DATABASE_URL")?)
        .await
        .map_err(|_| anyhow::anyhow!("graph admission database unavailable"))?;
    check_role(
        &pool,
        &[
            MATERIALIZE_SQL,
            NEIGHBORHOOD_SQL,
            PAGERANK_SQL,
            COMMUNITIES_SQL,
            SIMILARITY_SQL,
            IMPACT_SQL,
            LINKS_SQL,
        ],
    )
    .await?;
    let history_writer = PgPool::connect(&std::env::var("GRAPH_HISTORY_DATABASE_URL")?)
        .await
        .map_err(|_| anyhow::anyhow!("graph History database unavailable"))?;
    // Reuse the installed History principal. It must not be the graph
    // effect login or have any graph authorization capability.
    let can_record: bool = sqlx::query_scalar(
        "SELECT current_user=session_user
         AND has_function_privilege(current_user,$1,'EXECUTE')
         AND NOT has_function_privilege(current_user,$2,'EXECUTE')
         AND NOT has_function_privilege(current_user,$3,'EXECUTE')
         AND NOT has_function_privilege(current_user,$4,'EXECUTE')
         AND NOT has_function_privilege(current_user,$5,'EXECUTE')
         AND NOT has_function_privilege(current_user,$6,'EXECUTE')
         AND NOT has_function_privilege(current_user,$7,'EXECUTE')
         AND NOT has_function_privilege(current_user,$8,'EXECUTE')",
    )
    .bind(HISTORY_SQL)
    .bind(MATERIALIZE_SQL)
    .bind(NEIGHBORHOOD_SQL)
    .bind(PAGERANK_SQL)
    .bind(COMMUNITIES_SQL)
    .bind(SIMILARITY_SQL)
    .bind(IMPACT_SQL)
    .bind(LINKS_SQL)
    .fetch_one(&history_writer)
    .await?;
    ensure!(can_record, "separate installed History principal required");
    let graph = graph_neo4j::connect_neo4j(
        &std::env::var("NEO4J_URI")?,
        &std::env::var("NEO4J_USER")?,
        &std::env::var("NEO4J_PASSWORD")?,
    )
    .await
    .map_err(|_| anyhow::anyhow!("installed Neo4j unavailable or schema mismatch"))?;
    graph_neo4j::capability::verify(&graph, true).await?;
    let namespace = std::env::var("TEMPORAL_NAMESPACE")?;
    let runtime = Runtime::from_current_tokio(
        RuntimeOptions::builder()
            .build()
            .map_err(|e| anyhow::anyhow!("{e}"))?,
    )?;
    let connection = Connection::connect(
        ConnectionOptions::new(Url::parse(&std::env::var("TEMPORAL_URL")?)?)
            .identity(format!("alegria-graph-owner:{}", std::process::id()))
            .build(),
    )
    .await?;
    let client = Client::new(connection, ClientOptions::new(&namespace).build())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut options = WorkerOptions::new(QUEUE)
        .register_activities(GraphActivities {
            graph,
            pool,
            history_writer,
            client: client.clone(),
            namespace,
            routes: bundle.routes,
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
            ensure!(args.next().is_none(), "unexpected catalog argument");
            println!("{}", catalog_document(&std::env::var("WORKER_BUILD_ID")?)?);
            return Ok(());
        }
        if argument == "--install-schema" {
            ensure!(
                args.next().is_none(),
                "unexpected schema installation argument"
            );
            let graph = Graph::new(
                &std::env::var("NEO4J_URI")?,
                &std::env::var("NEO4J_USER")?,
                &std::env::var("NEO4J_PASSWORD")?,
            )?;
            graph_neo4j::capability::verify(&graph, true).await?;
            graph_neo4j::schema::install_projection_schema(&graph).await?;
            println!("GRAPH_SCHEMA_INSTALL=PASS");
            return Ok(());
        }
        ensure!(
            argument == "--replay-history",
            "unknown graph owner command"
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
        println!("CI_TEMPORAL_GRAPH_OWNER_REPLAY=PASS");
        return Ok(());
    }
    run_worker().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, AdmittedArtifactV1, RunScope,
        OWNER_VALIDATION_SCHEMA_REVISION_V1,
    };
    use projection_contracts::graph::{
        GraphDirectionV1, GraphNodeIdV1, GraphNodeKindV1, GraphNodeV1, GraphOriginV1,
        GraphRelationV1, SiteGraphScopeV1,
    };

    fn request(
        contract: &OperationContract,
        external: Vec<(&str, Vec<u8>)>,
    ) -> OwnerValidationRequestV1 {
        let scope = RunScope {
            tenant_id: "tenant".into(),
            run_id: "00000000-0000-4000-8000-000000000001".into(),
        };
        let external_inputs: BTreeMap<_, _> = external
            .into_iter()
            .map(|(name, payload)| {
                let port = PortId::from(name);
                let artifact = AdmittedArtifactV1 {
                    schema: contract.inputs[&port].clone(),
                    scope: scope.clone(),
                    provenance: "validation-test".into(),
                    payload,
                };
                (port, artifact)
            })
            .collect();
        let produced_input_ports = contract
            .inputs
            .keys()
            .filter(|port| !external_inputs.contains_key(*port))
            .cloned()
            .collect();
        OwnerValidationRequestV1 {
            schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "validation-test".into(),
            },
            scope,
            plan_hash: "validation-test".into(),
            instance: "graph-node".into(),
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            command_bytes: b"{}".to_vec(),
            input_schemas: contract.inputs.clone(),
            external_inputs,
            produced_input_ports,
        }
    }

    fn snapshot() -> GraphSnapshotV1 {
        let origin = GraphOriginV1 {
            owner: "postgres_store".into(),
            artifact_key: "topic|site|topic".into(),
            revision: "1".into(),
            content_hash: "a".repeat(64),
        };
        let nodes = vec![GraphNodeV1 {
            id: GraphNodeIdV1 {
                kind: GraphNodeKindV1::Knowledge,
                key: "claim".into(),
                revision: "1".into(),
            },
            origin: origin.clone(),
        }];
        let content_hash = GraphSnapshotV1::body_hash(&nodes, &[]).unwrap();
        GraphSnapshotV1 {
            projection: GraphRevisionV1 {
                scope: SiteGraphScopeV1 {
                    tenant_id: "tenant".into(),
                    site_key: "site".into(),
                },
                corpus: GraphCorpusV1::TopicKnowledgeHistory {
                    topic_key: "topic".into(),
                },
                revision: "1".into(),
                source: origin,
                node_count: 1,
                edge_count: 0,
                content_hash,
            },
            coverage: GraphCoverageV1::WholeRevision,
            nodes,
            edges: Vec::new(),
            snapshot_hash: String::new(),
        }
        .seal("tenant")
        .unwrap()
    }

    #[test]
    fn materialize_preflight_accepts_saved_or_produced_snapshot() {
        let contract = MaterializeGraphProjection::contract();
        let snapshot = snapshot();
        let saved = request(
            &contract,
            vec![("input", serde_json::to_vec(&snapshot).unwrap())],
        );
        assert!(validate_request(&saved).unwrap().accepted);
        let produced = request(&contract, Vec::new());
        assert!(validate_request(&produced).unwrap().accepted);
    }

    #[test]
    fn stored_receipt_wire_is_typed_and_exact() {
        let full = snapshot();
        let reference = full.stored_reference("tenant").unwrap();
        let bytes = serde_json::to_vec(&full).unwrap();
        assert_eq!(
            decode_stored_receipt(&reference, &bytes, "tenant").unwrap(),
            full
        );
        assert!(decode_stored_receipt(&reference, &bytes, "other").is_err());
        assert!(decode_stored_receipt(&reference, b"{}", "tenant").is_err());
        assert!(decode_stored_receipt(&reference, b"", "tenant").is_err());
        let reference_bytes = serde_json::to_vec(&reference).unwrap();
        assert!(decode_stored_receipt(&reference, &reference_bytes, "tenant").is_err());
        let mut changed = full;
        changed.nodes.clear();
        let changed_bytes = serde_json::to_vec(&changed).unwrap();
        assert!(decode_stored_receipt(&reference, &changed_bytes, "tenant").is_err());
    }

    #[test]
    fn neighborhood_preflight_accepts_saved_or_produced_revision() {
        let snapshot = snapshot();
        let selection = GraphNeighborhoodSelectionV1 {
            root: snapshot.nodes[0].id.clone(),
            direction: GraphDirectionV1::Both,
            relations: [GraphRelationV1::DependsOn].into(),
            max_hops: 2,
            max_nodes: 10,
            max_edges: 10,
        };
        let selection_bytes = serde_json::to_vec(&selection).unwrap();
        for contract in [
            ReadGraphNeighborhood::contract(),
            ReadGraphNeighborhoodV2::contract(),
        ] {
            let saved = request(
                &contract,
                vec![
                    (
                        "projection",
                        serde_json::to_vec(&snapshot.projection).unwrap(),
                    ),
                    ("selection", selection_bytes.clone()),
                ],
            );
            assert!(validate_request(&saved).unwrap().accepted);
            let produced = request(&contract, vec![("selection", selection_bytes.clone())]);
            assert!(validate_request(&produced).unwrap().accepted);

            let mut foreign = snapshot.projection.clone();
            foreign.scope.tenant_id = "foreign".into();
            let rejected = request(
                &contract,
                vec![
                    ("projection", serde_json::to_vec(&foreign).unwrap()),
                    ("selection", selection_bytes.clone()),
                ],
            );
            assert_eq!(
                validate_request(&rejected).unwrap_err(),
                Failure::InvalidScope
            );
            let invalid = request(&contract, vec![("selection", b"{}".to_vec())]);
            assert_eq!(
                validate_request(&invalid).unwrap_err(),
                Failure::WireInvalid
            );
        }
    }

    #[test]
    fn pagerank_preflight_accepts_saved_or_produced_revision() {
        let contract = AnalyzeGraphPageRank::contract();
        let snapshot = snapshot();
        let selection = GraphPageRankSelectionV1 {
            relations: [GraphRelationV1::DependsOn].into(),
            include_candidates: false,
            top_k: 10,
            damping_millis: 850,
            max_iterations: 20,
        };
        let selection_bytes = serde_json::to_vec(&selection).unwrap();
        let saved = request(
            &contract,
            vec![
                (
                    "projection",
                    serde_json::to_vec(&snapshot.projection).unwrap(),
                ),
                ("selection", selection_bytes.clone()),
            ],
        );
        assert!(validate_request(&saved).unwrap().accepted);
        let produced = request(&contract, vec![("selection", selection_bytes)]);
        assert!(validate_request(&produced).unwrap().accepted);

        let mut invalid = selection;
        invalid.damping_millis = 1000;
        let rejected = request(
            &contract,
            vec![("selection", serde_json::to_vec(&invalid).unwrap())],
        );
        assert_eq!(
            validate_request(&rejected).unwrap_err(),
            Failure::InvalidQuery
        );
    }

    #[test]
    fn communities_preflight_accepts_saved_or_produced_revision() {
        use projection_contracts::graph::GraphCommunityAlgorithmV1;

        let contract = AnalyzeGraphCommunities::contract();
        let snapshot = snapshot();
        let selection = GraphCommunitySelectionV1 {
            algorithm: GraphCommunityAlgorithmV1::Leiden { random_seed: 19 },
            relations: [GraphRelationV1::DependsOn].into(),
            include_candidates: false,
        };
        let selection_bytes = serde_json::to_vec(&selection).unwrap();
        let saved = request(
            &contract,
            vec![
                (
                    "projection",
                    serde_json::to_vec(&snapshot.projection).unwrap(),
                ),
                ("selection", selection_bytes.clone()),
            ],
        );
        assert!(validate_request(&saved).unwrap().accepted);
        let produced = request(&contract, vec![("selection", selection_bytes)]);
        assert!(validate_request(&produced).unwrap().accepted);
        let mut invalid = selection;
        invalid.relations.clear();
        let rejected = request(
            &contract,
            vec![("selection", serde_json::to_vec(&invalid).unwrap())],
        );
        assert_eq!(
            validate_request(&rejected).unwrap_err(),
            Failure::InvalidQuery
        );
    }

    #[test]
    fn similarity_preflight_accepts_saved_or_produced_revision() {
        use projection_contracts::graph::GraphSimilarityMetricV1;

        let contract = AnalyzeGraphSimilarity::contract();
        let snapshot = snapshot();
        let selection = GraphSimilaritySelectionV1 {
            metric: GraphSimilarityMetricV1::Jaccard,
            relations: [GraphRelationV1::DependsOn].into(),
            include_candidates: false,
            minimum_degree: 1,
            cutoff_millis: 500,
            top_k: 10,
            top_n: 100,
        };
        let selection_bytes = serde_json::to_vec(&selection).unwrap();
        let saved = request(
            &contract,
            vec![
                (
                    "projection",
                    serde_json::to_vec(&snapshot.projection).unwrap(),
                ),
                ("selection", selection_bytes.clone()),
            ],
        );
        assert!(validate_request(&saved).unwrap().accepted);
        let produced = request(&contract, vec![("selection", selection_bytes)]);
        assert!(validate_request(&produced).unwrap().accepted);
        let mut invalid = selection;
        invalid.cutoff_millis = 0;
        let rejected = request(
            &contract,
            vec![("selection", serde_json::to_vec(&invalid).unwrap())],
        );
        assert_eq!(
            validate_request(&rejected).unwrap_err(),
            Failure::InvalidQuery
        );
    }

    #[test]
    fn impact_preflight_accepts_saved_or_produced_snapshot() {
        let contract = AnalyzeGraphImpact::contract();
        let snapshot = snapshot();
        let selection = GraphImpactSelectionV1 {
            changed: snapshot.nodes[0].id.clone(),
            max_hops: 16,
            max_nodes: 100,
            max_edges: 100,
        };
        let bounded = projection_contracts::graph::select_neighborhood(
            &snapshot,
            &GraphNeighborhoodQueryV1 {
                projection: snapshot.projection.clone(),
                selection: selection.neighborhood(),
            },
            "tenant",
        )
        .unwrap();
        let selection_bytes = serde_json::to_vec(&selection).unwrap();
        let saved = request(
            &contract,
            vec![
                ("snapshot", serde_json::to_vec(&bounded).unwrap()),
                ("selection", selection_bytes.clone()),
            ],
        );
        assert!(validate_request(&saved).unwrap().accepted);
        let forged = request(
            &contract,
            vec![
                ("snapshot", serde_json::to_vec(&snapshot).unwrap()),
                ("selection", selection_bytes.clone()),
            ],
        );
        assert!(validate_request(&forged).is_err());
        let produced = request(&contract, vec![("selection", selection_bytes)]);
        assert!(validate_request(&produced).unwrap().accepted);
        let mut invalid = selection;
        invalid.max_hops = 0;
        let rejected = request(
            &contract,
            vec![("selection", serde_json::to_vec(&invalid).unwrap())],
        );
        assert_eq!(
            validate_request(&rejected).unwrap_err(),
            Failure::InvalidQuery
        );
    }

    #[test]
    fn links_preflight_accepts_saved_or_produced_inventory() {
        use projection_contracts::graph::{GraphNodeIdV1, GraphNodeKindV1};
        let contract = DiscoverGraphLinkCandidates::contract();
        let mut projection = snapshot().projection;
        projection.corpus = GraphCorpusV1::TopicPageInventory {
            topic_key: "topic".into(),
        };
        let selection = GraphLinkCandidateSelectionV1 {
            source: GraphNodeIdV1 {
                kind: GraphNodeKindV1::PageRevision,
                key: "source-page".into(),
                revision: "r1".into(),
            },
            eligible_targets: [GraphNodeIdV1 {
                kind: GraphNodeKindV1::PageRevision,
                key: "target-page".into(),
                revision: "r1".into(),
            }]
            .into(),
            max_candidates: 5,
        };
        let bytes = serde_json::to_vec(&selection).unwrap();
        let saved = request(
            &contract,
            vec![
                ("projection", serde_json::to_vec(&projection).unwrap()),
                ("selection", bytes.clone()),
            ],
        );
        assert!(validate_request(&saved).unwrap().accepted);
        let produced = request(&contract, vec![("selection", bytes)]);
        assert!(validate_request(&produced).unwrap().accepted);
        projection.corpus = GraphCorpusV1::TopicKnowledgeHistory {
            topic_key: "topic".into(),
        };
        let rejected = request(
            &contract,
            vec![
                ("projection", serde_json::to_vec(&projection).unwrap()),
                ("selection", serde_json::to_vec(&selection).unwrap()),
            ],
        );
        assert!(validate_request(&rejected).is_err());
    }

    #[test]
    fn graph_owner_contracts_pin_exact_shared_ports() {
        for entry in &OPERATIONS {
            let contract = (entry.contract)();
            (entry.schema)().unwrap().validate(&contract).unwrap();
            assert_eq!(contract.owner.0, "graph_neo4j");
        }
        let project = MaterializeGraphProjection::contract();
        let read = ReadGraphNeighborhood::contract();
        assert_eq!(
            project.outputs[&"output".into()],
            read.inputs[&"projection".into()]
        );
        let rank = AnalyzeGraphPageRank::contract();
        assert_eq!(
            project.outputs[&"output".into()],
            rank.inputs[&"projection".into()]
        );
        let communities = AnalyzeGraphCommunities::contract();
        assert_eq!(
            project.outputs[&"output".into()],
            communities.inputs[&"projection".into()]
        );
        let similarity = AnalyzeGraphSimilarity::contract();
        assert_eq!(
            project.outputs[&"output".into()],
            similarity.inputs[&"projection".into()]
        );
        let impact = AnalyzeGraphImpact::contract();
        assert_eq!(
            read.outputs[&"output".into()],
            impact.inputs[&"snapshot".into()]
        );
        let document: serde_json::Value =
            serde_json::from_str(&catalog_document(&"a".repeat(40)).unwrap()).unwrap();
        assert_eq!(document["entries"].as_array().unwrap().len(), 8);
        let read_v2 = ReadGraphNeighborhoodV2::contract();
        assert_eq!(read_v2.inputs, read.inputs);
        assert_ne!(read_v2.outputs, read.outputs);
        assert!(catalog_document("dev").is_err());
    }
}
