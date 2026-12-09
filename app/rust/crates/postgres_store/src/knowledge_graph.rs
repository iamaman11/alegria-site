//! PostgreSQL owns the authoritative graph source; no Neo4j SDK, caller
//! supplied vertices, or second registry. A snapshot covers the exact
//! historical verified-knowledge ledger of one admitted topic.
use std::collections::{BTreeMap, BTreeSet};

use futures_util::TryStreamExt;
use operation_protocol::{owner_content_hash, IdempotencyPolicy, Operation, OperationContract};
use projection_contracts::graph::{
    GraphCoverageV1, GraphEdgeV1, GraphEvidenceV1, GraphFailureV1, GraphNodeIdV1, GraphNodeV1,
    GraphOriginV1, GraphRevisionV1, SiteGraphScopeV1, GRAPH_ARTIFACT_BYTES,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{types::Json, PgPool};
use truth_domain::{
    knowledge_model::KnowledgeScopeV1,
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    site_scope::TopicContextIdentity,
    verified_knowledge_read::{VerifiedKnowledgeRecordV1, VerifiedKnowledgeUseV1},
};

use super::knowledge_schema_store::{
    db_error, verified_graph_record, KnowledgeSchemaRun, VerifiedReadState,
};

pub use projection_contracts::graph::{
    GraphCorpusV1, GraphNodeKindV1, GraphRelationV1, GraphSnapshotV1,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareKnowledgeGraphV1 {
    pub scope: KnowledgeScopeV1,
}

impl PrepareKnowledgeGraphV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        Ok(())
    }
}

pub struct PrepareKnowledgeGraph;

impl Operation for PrepareKnowledgeGraph {
    type Input = PrepareKnowledgeGraphV1;
    type Output = GraphSnapshotV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = truth_domain::verified_support_contract::contract(
            "graph.knowledge_history.prepare",
            "postgres_store",
            &[("input", "graph.knowledge_history_query")],
            ("output", "graph.snapshot"),
            Some("postgres.graph.knowledge_history.prepare"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

fn graph_error(error: GraphFailureV1) -> Failure {
    match error {
        GraphFailureV1::ResultTooLarge => Failure::ResultTooLarge,
        GraphFailureV1::InvalidScope => Failure::AdmissionDenied,
        _ => Failure::ReceiptInvalid,
    }
}

fn digest<T: Serialize>(value: &T) -> Result<String, Failure> {
    let bytes = serde_json::to_vec(value).map_err(|_| Failure::WireInvalid)?;
    Ok(owner_content_hash(&bytes))
}

struct HistoryGraph {
    context: String,
    nodes: BTreeMap<GraphNodeIdV1, GraphNodeV1>,
    edges: BTreeSet<GraphEdgeV1>,
    last: BTreeMap<String, (u64, GraphNodeIdV1)>,
    bytes: usize,
}

impl HistoryGraph {
    fn new(context: String) -> Self {
        Self {
            context,
            nodes: BTreeMap::new(),
            edges: BTreeSet::new(),
            last: BTreeMap::new(),
            bytes: 0,
        }
    }

    fn reserve(&mut self, added: usize) -> Result<(), Failure> {
        self.bytes = self.bytes.saturating_add(added);
        if self.bytes > GRAPH_ARTIFACT_BYTES {
            return Err(Failure::ResultTooLarge);
        }
        Ok(())
    }

    fn add_node(
        &mut self,
        kind: GraphNodeKindV1,
        key: String,
        revision: String,
        artifact: &str,
        content_hash: String,
    ) -> Result<GraphNodeIdV1, Failure> {
        let id = GraphNodeIdV1 {
            kind,
            key,
            revision: revision.clone(),
        };
        let node = GraphNodeV1 {
            id: id.clone(),
            origin: GraphOriginV1 {
                owner: "postgres_store".into(),
                artifact_key: format!("{}|{}|{}", self.context, artifact, id.key),
                revision,
                content_hash,
            },
        };
        if !node.id.valid() || !node.origin.valid() {
            return Err(Failure::ReceiptInvalid);
        }
        if let Some(existing) = self.nodes.get(&id) {
            if existing != &node {
                return Err(Failure::ReceiptInvalid);
            }
        } else {
            self.reserve(node.wire_len().map_err(graph_error)?)?;
            self.nodes.insert(id.clone(), node);
        }
        Ok(id)
    }

    fn relate(
        &mut self,
        from: &GraphNodeIdV1,
        to: &GraphNodeIdV1,
        relation: GraphRelationV1,
    ) -> Result<(), Failure> {
        let origin = self
            .nodes
            .get(from)
            .ok_or(Failure::ReceiptInvalid)?
            .origin
            .clone();
        let edge = GraphEdgeV1 {
            from: from.clone(),
            to: to.clone(),
            relation,
            evidence: GraphEvidenceV1::Confirmed,
            origin,
        };
        if !self.edges.contains(&edge) {
            self.reserve(edge.wire_len().map_err(graph_error)?)?;
            self.edges.insert(edge);
        }
        Ok(())
    }

    /// The caller has restored and verified the historical original basis
    /// through the existing verified_knowledge reader. Confirmed here
    /// means durable provenance, not present-day truth eligibility.
    fn push(&mut self, record: VerifiedKnowledgeRecordV1) -> Result<(), Failure> {
        let receipt = &record.receipt;
        let commit = &receipt.commit;
        let revoked = record.use_state == VerifiedKnowledgeUseV1::Revoked;
        if !matches!(
            record.use_state,
            VerifiedKnowledgeUseV1::Historical | VerifiedKnowledgeUseV1::Revoked
        ) {
            return Err(Failure::ReceiptInvalid);
        }
        let previous = self.last.get(&commit.claim_key).cloned();
        if previous.as_ref().map_or(0, |(revision, _)| *revision) != commit.expected_revision {
            return Err(Failure::ReceiptInvalid);
        }
        let current = self.add_node(
            if revoked {
                GraphNodeKindV1::KnowledgeRevocation
            } else {
                GraphNodeKindV1::Knowledge
            },
            commit.claim_key.clone(),
            commit.revision.to_string(),
            "verified_knowledge",
            digest(receipt)?,
        )?;
        if let Some((_, id)) = previous {
            self.relate(
                &current,
                &id,
                if revoked {
                    GraphRelationV1::Revokes
                } else {
                    GraphRelationV1::Supersedes
                },
            )?;
        }
        if let Some(evidence) = &record.evidence {
            let candidate = &evidence.candidate;
            let candidate_id = self.add_node(
                GraphNodeKindV1::KnowledgeCandidate,
                commit.claim_key.clone(),
                candidate.revision.to_string(),
                "candidate",
                digest(candidate)?,
            )?;
            let decision = &evidence.decision;
            let decision_id = self.add_node(
                GraphNodeKindV1::ExpertDecision,
                format!("{}:{}", commit.claim_key, candidate.revision),
                decision.decision.decision_revision.to_string(),
                "expert_decision",
                digest(decision)?,
            )?;
            let policy = &evidence.source_policy;
            let policy_id = self.add_node(
                GraphNodeKindV1::SourcePolicyRevision,
                digest(&policy.policy.source)?,
                policy.policy.revision.to_string(),
                "source_policy",
                digest(policy)?,
            )?;
            let citation = &candidate.claim.evidence;
            // Exact section identity and content digest; source text and
            // original locator are restored from the candidate's record.
            let fragment_id = self.add_node(
                GraphNodeKindV1::SourceFragment,
                digest(&citation.source)?,
                citation.section_content_hash.clone(),
                "source_fragment",
                citation.section_content_hash.clone(),
            )?;
            self.relate(&current, &candidate_id, GraphRelationV1::DerivedFrom)?;
            self.relate(&current, &decision_id, GraphRelationV1::DependsOn)?;
            self.relate(&current, &policy_id, GraphRelationV1::DependsOn)?;
            self.relate(&candidate_id, &fragment_id, GraphRelationV1::Cites)?;
            self.relate(&decision_id, &candidate_id, GraphRelationV1::DependsOn)?;
        } else if !revoked {
            return Err(Failure::ReceiptInvalid);
        }
        self.last
            .insert(commit.claim_key.clone(), (commit.revision, current));
        Ok(())
    }

    fn finish(self, request: &PrepareKnowledgeGraphV1) -> Result<GraphSnapshotV1, Failure> {
        let nodes: Vec<_> = self.nodes.into_values().collect();
        let edges: Vec<_> = self.edges.into_iter().collect();
        let content_hash = GraphSnapshotV1::body_hash(&nodes, &edges).map_err(graph_error)?;
        let revision = digest(&(&request.scope, &content_hash))?;
        let snapshot = GraphSnapshotV1 {
            projection: GraphRevisionV1 {
                scope: SiteGraphScopeV1 {
                    tenant_id: request.scope.tenant_id.clone(),
                    site_key: request.scope.site_key.clone(),
                },
                corpus: GraphCorpusV1::TopicKnowledgeHistory {
                    topic_key: request.scope.topic_key.clone(),
                },
                revision: revision.clone(),
                source: GraphOriginV1 {
                    owner: "postgres_store".into(),
                    artifact_key: self.context,
                    revision,
                    content_hash: content_hash.clone(),
                },
                node_count: nodes.len() as u64,
                edge_count: edges.len() as u64,
                content_hash,
            },
            coverage: GraphCoverageV1::WholeRevision,
            nodes,
            edges,
            snapshot_hash: String::new(),
        };
        snapshot.seal(&request.scope.tenant_id).map_err(graph_error)
    }
}

/// The SQL statement fixes the authorized topic and resolves all immutable
/// rows in one MVCC snapshot. Rust restores the exact original evidence and
/// emits a bounded, canonical graph artifact, never a partial history.
pub async fn prepare_knowledge_graph(
    pool: &PgPool,
    request: &PrepareKnowledgeGraphV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<GraphSnapshotV1, Failure> {
    request.validate(run.tenant_id)?;
    let context = TopicContextIdentity::new(&request.scope.site_key, &request.scope.topic_key)
        .map_err(|_| Failure::InvalidInput)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let saved: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT pipeline.knowledge_graph_receipt_v1($1,$2,$3,$4,$5,$6,NULL)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .bind(dispatch_key)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    if let Some(saved) = saved {
        let snapshot: GraphSnapshotV1 =
            serde_json::from_slice(&saved).map_err(|_| Failure::ReceiptInvalid)?;
        validate_snapshot(&snapshot, request, &saved, run.tenant_id)?;
        tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
        return Ok(snapshot);
    }
    let mut builder = HistoryGraph::new(context.context_key().to_string());
    let mut rows = sqlx::query_scalar::<_, Json<VerifiedReadState>>(
        "SELECT * FROM pipeline.prepare_knowledge_graph_history_v1($1,$2,$3,$4,$5)",
    )
    .bind(run.run_id)
    .bind(run.parent_run)
    .bind(run.parent_start)
    .bind(run.input_bytes)
    .bind(run.instance)
    .fetch(&mut *tx);
    while let Some(Json(state)) = rows.try_next().await.map_err(db_error)? {
        let record = verified_graph_record(&request.scope, state, run.tenant_id)?;
        builder.push(record)?;
    }
    drop(rows);
    let snapshot = builder.finish(request)?;
    let bytes = serde_json::to_vec(&snapshot).map_err(|_| Failure::WireInvalid)?;
    validate_snapshot(&snapshot, request, &bytes, run.tenant_id)?;
    let saved: Vec<u8> =
        sqlx::query_scalar("SELECT pipeline.knowledge_graph_receipt_v1($1,$2,$3,$4,$5,$6,$7)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .bind(dispatch_key)
            .bind(&bytes)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    if saved != bytes {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(snapshot)
}

fn validate_snapshot(
    snapshot: &GraphSnapshotV1,
    request: &PrepareKnowledgeGraphV1,
    bytes: &[u8],
    tenant: &str,
) -> Result<(), Failure> {
    snapshot.validate(tenant).map_err(graph_error)?;
    if bytes.len() > GRAPH_ARTIFACT_BYTES {
        return Err(Failure::ResultTooLarge);
    }
    if snapshot.projection.scope.site_key != request.scope.site_key
        || snapshot.projection.corpus
            != (GraphCorpusV1::TopicKnowledgeHistory {
                topic_key: request.scope.topic_key.clone(),
            })
        || snapshot.coverage != GraphCoverageV1::WholeRevision
        || snapshot.projection.revision
            != digest(&(&request.scope, &snapshot.projection.content_hash))?
        || serde_json::to_vec(snapshot).map_err(|_| Failure::WireInvalid)? != bytes
    {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(())
}
