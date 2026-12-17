//! PostgreSQL owns the authoritative graph source; no Neo4j SDK, caller
//! supplied vertices, or second registry. A snapshot covers the exact
//! historical verified-knowledge ledger of one admitted topic.
use std::collections::{BTreeMap, BTreeSet};

use futures_util::TryStreamExt;
use operation_protocol::{owner_content_hash, IdempotencyPolicy, Operation, OperationContract};
use projection_contracts::graph::{
    GraphCoverageV1, GraphEdgeV1, GraphEvidenceV1, GraphFailureV1, GraphNodeIdV1, GraphNodeV1,
    GraphOriginV1, GraphRevisionV1, SiteGraphScopeV1, GRAPH_INLINE_BYTES, GRAPH_RECEIPT_BYTES,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{types::Json, PgPool};
use truth_domain::{
    knowledge_editions::Edition,
    knowledge_model::KnowledgeScopeV1,
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    site_scope::TopicContextIdentity,
    source_policy::PolicySourceV1,
    verified_knowledge_read::{
        EditorialKnowledgeReferenceV1, VerifiedKnowledgeRecordV1, VerifiedKnowledgeUseV1,
    },
};

use super::knowledge_schema_store::{
    db_error, verified_graph_record, KnowledgeSchemaRun, VerifiedReadState,
};

pub mod stage4;

pub use projection_contracts::graph::{
    GraphCorpusV1, GraphNodeKindV1, GraphRelationV1, GraphRevisionComparisonV1,
    GraphRevisionPairV1, GraphSnapshotV1,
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

/// The current owned topic's planning and CMS page inventory. This is
/// not a full published-site link crawl or a truth-freshness assertion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreparePageInventoryV1 {
    pub scope: KnowledgeScopeV1,
}

impl PreparePageInventoryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        Ok(())
    }
}

pub struct PreparePageInventory;

impl Operation for PreparePageInventory {
    type Input = PreparePageInventoryV1;
    type Output = GraphSnapshotV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = truth_domain::verified_support_contract::contract(
            "graph.page_inventory.prepare",
            "postgres_store",
            &[("input", "graph.page_inventory_query")],
            ("output", "graph.snapshot"),
            Some("postgres.graph.page_inventory.prepare"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

/// Complete graph of one authorized topic, from a single durable read.
pub struct PrepareTopicGraph;

impl Operation for PrepareTopicGraph {
    type Input = PreparePageInventoryV1;
    type Output = GraphSnapshotV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = truth_domain::verified_support_contract::contract(
            "graph.topic.prepare",
            "postgres_store",
            &[("input", "graph.topic_query")],
            ("output", "graph.snapshot"),
            Some("postgres.graph.topic.prepare"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareSiteGraphV1 {
    pub scope: SiteGraphScopeV1,
}

impl PrepareSiteGraphV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.scope.validate(tenant).map_err(graph_error)
    }
}

pub struct PrepareSiteGraph;

impl Operation for PrepareSiteGraph {
    type Input = PrepareSiteGraphV1;
    type Output = GraphSnapshotV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = truth_domain::verified_support_contract::contract(
            "graph.site.prepare",
            "postgres_store",
            &[("input", "graph.site_query")],
            ("output", "graph.snapshot"),
            Some("postgres.graph.site.prepare"),
        );
        contract.idempotency = IdempotencyPolicy::Idempotent;
        contract
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct CompareGraphRevisionsV1(pub GraphRevisionPairV1);

impl CompareGraphRevisionsV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.0.validate(tenant).map_err(graph_error)
    }
}

pub struct CompareGraphRevisions;

impl Operation for CompareGraphRevisions {
    type Input = CompareGraphRevisionsV1;
    type Output = GraphRevisionComparisonV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        truth_domain::verified_support_contract::contract(
            "graph.revisions.compare",
            "postgres_store",
            &[("input", "graph.revision_pair")],
            ("output", "graph.revision_comparison"),
            Some("postgres.graph.revisions.compare"),
        )
    }
}

pub async fn compare_saved_graph_revisions(
    pool: &PgPool,
    request: &GraphRevisionPairV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<GraphRevisionComparisonV1, Failure> {
    let (baseline, observed) = read_saved_graph_revisions(pool, request, &run).await?;
    projection_contracts::graph::compare_graph_revisions(&baseline, &observed, run.tenant_id)
        .map_err(graph_error)
}

pub async fn compare_saved_graph_revisions_v2(
    pool: &PgPool,
    request: &CompareGraphRevisionsV1,
    run: KnowledgeSchemaRun<'_>,
) -> Result<projection_contracts::graph::stage4::GraphRevisionDiffV2, Failure> {
    let (baseline, observed) = read_saved_graph_revisions(pool, &request.0, &run).await?;
    if stage4::version(&baseline) != stage4::version(&observed) {
        return Err(Failure::InvalidInput);
    }
    projection_contracts::graph::stage4::compare_dependency_revisions(
        &baseline,
        &observed,
        run.tenant_id,
    )
    .map_err(graph_error)
}

async fn read_saved_graph_revisions(
    pool: &PgPool,
    request: &GraphRevisionPairV1,
    run: &KnowledgeSchemaRun<'_>,
) -> Result<(GraphSnapshotV1, GraphSnapshotV1), Failure> {
    request.validate(run.tenant_id).map_err(graph_error)?;
    let (baseline, observed): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT * FROM pipeline.read_graph_revision_pair_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let decode = |bytes: Vec<u8>, manifest: &GraphRevisionV1| {
        if bytes.len() > GRAPH_RECEIPT_BYTES {
            return Err(Failure::ResultTooLarge);
        }
        let snapshot: GraphSnapshotV1 =
            serde_json::from_slice(&bytes).map_err(|_| Failure::ReceiptInvalid)?;
        if &snapshot.projection != manifest
            || serde_json::to_vec(&snapshot).map_err(|_| Failure::WireInvalid)? != bytes
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(snapshot)
    };
    let baseline = decode(baseline, &request.baseline)?;
    let observed = decode(observed, &request.observed)?;
    Ok((baseline, observed))
}

#[derive(Clone, Copy)]
enum GraphSourceScope<'a> {
    Topic(&'a KnowledgeScopeV1),
    Site(&'a SiteGraphScopeV1),
}

impl GraphSourceScope<'_> {
    fn site(self) -> SiteGraphScopeV1 {
        match self {
            Self::Topic(scope) => SiteGraphScopeV1 {
                tenant_id: scope.tenant_id.clone(),
                site_key: scope.site_key.clone(),
            },
            Self::Site(scope) => scope.clone(),
        }
    }

    fn context(self) -> Result<String, Failure> {
        match self {
            Self::Topic(scope) => TopicContextIdentity::new(&scope.site_key, &scope.topic_key)
                .map(|context| context.context_key().to_string())
                .map_err(|_| Failure::InvalidInput),
            Self::Site(scope) => Ok(format!("site|{}", scope.site_key)),
        }
    }

    fn revision(self, corpus: &GraphCorpusV1, content_hash: &str) -> Result<String, Failure> {
        match self {
            Self::Topic(scope) => digest(&(scope, corpus, content_hash)),
            Self::Site(scope) => digest(&(scope, corpus, content_hash)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum AuthoredKnowledge {
    Knowledge {
        context_key: String,
        claim_key: String,
        revision: u64,
        receipt_hash: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InventoryRevision {
    revision_id: String,
    revision_status: String,
    freshness_class: String,
    body_sha256: String,
    truth_snapshot_ref: Option<String>,
    support_refs: Vec<String>,
    support_evidence: Vec<InventorySupportEvidence>,
    confirmed_knowledge: Vec<InventoryKnowledgeProof>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    authored_knowledge: Vec<AuthoredKnowledge>,
    section_template_bindings: Vec<InventoryTemplateBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InventorySupportEvidence {
    support_ref: String,
    content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InventoryKnowledgeProof {
    support_ref: String,
    grant_id: String,
    dispatch_key: String,
    result_sha256: String,
    provenance_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InventoryTemplateBinding {
    template_key: String,
    template_version: u32,
    content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishedTarget {
    page_node_key: String,
    revision_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishedMediaFile {
    relative_path: String,
    content_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishedPage {
    page_key: String,
    revision_id: String,
    revision: InventoryRevision,
    delivery_key: String,
    verification_key: String,
    candidate_hash: String,
    html_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_path: Option<String>,
    targets: Vec<PublishedTarget>,
    inline_style_hashes: Vec<String>,
    media_files: Vec<PublishedMediaFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InventoryPage {
    key: String,
    scope_signature: String,
    canonical_path: String,
    locale: String,
    lifecycle_state: String,
    parent_key: Option<String>,
    cluster_key: Option<String>,
    blueprint_key: Option<String>,
    cms_status: Option<String>,
    current_revision_id: Option<String>,
    current_revision: Option<InventoryRevision>,
    published: Option<PublishedPage>,
    planned_targets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    market: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    current_blocks: Vec<stage4::DependencyBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    published_blocks: Vec<stage4::DependencyBlock>,
}

fn graph_error(error: GraphFailureV1) -> Failure {
    match error {
        GraphFailureV1::ResultTooLarge => Failure::ResultTooLarge,
        GraphFailureV1::InvalidScope => Failure::AdmissionDenied,
        _ => Failure::ReceiptInvalid,
    }
}

// Numeric revisions are local to an edition, including when the same
// source is used by multiple languages. Preserve unlabelled graph keys.
fn policy_node_key(source: &PolicySourceV1, edition: Option<&Edition>) -> Result<String, Failure> {
    match edition {
        Some(edition) => digest(&(source, edition)),
        None => digest(source),
    }
}

// A legacy claim key can itself be a 64-character digest. The colon
// makes the edition namespace disjoint from all legal legacy keys.
fn claim_node_key(claim: &str, edition: Option<&Edition>) -> Result<String, Failure> {
    match edition {
        Some(ed) => Ok(format!("edition:{}", digest(&(claim, ed))?)),
        None => Ok(claim.to_owned()),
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
    editorial_references: BTreeMap<String, GraphNodeIdV1>,
    bytes: usize,
}

impl HistoryGraph {
    fn new(context: String) -> Self {
        Self {
            context,
            nodes: BTreeMap::new(),
            edges: BTreeSet::new(),
            last: BTreeMap::new(),
            editorial_references: BTreeMap::new(),
            bytes: 0,
        }
    }

    fn reserve(&mut self, added: usize) -> Result<(), Failure> {
        self.bytes = self.bytes.saturating_add(added);
        if self.bytes > GRAPH_RECEIPT_BYTES {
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
        self.insert_node(node)
    }

    fn insert_node(&mut self, node: GraphNodeV1) -> Result<GraphNodeIdV1, Failure> {
        let id = node.id.clone();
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

    /// A confirmed edge here proves only that this revision stores the
    /// reference. The reference node never masquerades as Verified Knowledge.
    fn attach_editorial_references(
        &mut self,
        page: &GraphNodeIdV1,
        revision: &InventoryRevision,
    ) -> Result<(), Failure> {
        for binding in &revision.section_template_bindings {
            if binding.template_version == 0 || !is_sha256(&binding.content_hash) {
                return Err(Failure::ReceiptInvalid);
            }
            let template_revision =
                format!("{}:{}", binding.template_version, binding.content_hash);
            let template = self.insert_node(GraphNodeV1 {
                id: GraphNodeIdV1 {
                    kind: GraphNodeKindV1::Template,
                    key: binding.template_key.clone(),
                    revision: template_revision.clone(),
                },
                origin: GraphOriginV1 {
                    owner: "postgres_store".into(),
                    artifact_key: binding.template_key.clone(),
                    revision: template_revision,
                    content_hash: binding.content_hash.clone(),
                },
            })?;
            self.relate(page, &template, GraphRelationV1::UsesTemplate)?;
        }
        let Some(snapshot_ref) = &revision.truth_snapshot_ref else {
            return if revision.support_refs.is_empty()
                && revision.support_evidence.is_empty()
                && revision.confirmed_knowledge.is_empty()
            {
                Ok(())
            } else {
                Err(Failure::ReceiptInvalid)
            };
        };
        let snapshot_identity = digest(&(&self.context, snapshot_ref))?;
        let snapshot = self.insert_node(GraphNodeV1 {
            id: GraphNodeIdV1 {
                kind: GraphNodeKindV1::EditorialSnapshotReference,
                key: snapshot_ref.clone(),
                revision: snapshot_identity.clone(),
            },
            origin: GraphOriginV1 {
                owner: "postgres_store".into(),
                artifact_key: snapshot_ref.clone(),
                revision: snapshot_identity.clone(),
                content_hash: snapshot_identity.clone(),
            },
        })?;
        self.relate(page, &snapshot, GraphRelationV1::DependsOn)?;
        let mut evidence_by_ref = BTreeMap::new();
        for evidence in &revision.support_evidence {
            if !revision.support_refs.contains(&evidence.support_ref)
                || !is_sha256(&evidence.content_hash)
                || evidence_by_ref
                    .insert(&evidence.support_ref, &evidence.content_hash)
                    .is_some()
            {
                return Err(Failure::ReceiptInvalid);
            }
        }
        for proof in &revision.confirmed_knowledge {
            if !revision.support_refs.contains(&proof.support_ref)
                || proof.grant_id.is_empty()
                || !is_sha256(&proof.dispatch_key)
                || !is_sha256(&proof.result_sha256)
                || !is_sha256(&proof.provenance_hash)
            {
                return Err(Failure::ReceiptInvalid);
            }
            // The page-only inventory has no restored knowledge ledger.
            // In the combined corpus the independently observed exact
            // reference resolves to the original confirmed revision.
            if let Some(target) = self.editorial_references.get(&proof.support_ref).cloned() {
                self.relate_origin(
                    page,
                    &target,
                    GraphRelationV1::DependsOn,
                    GraphEvidenceV1::Confirmed,
                    GraphOriginV1 {
                        owner: "editorial_provider".into(),
                        artifact_key: format!("editorial-generation|{}", proof.grant_id),
                        revision: proof.dispatch_key.clone(),
                        content_hash: proof.result_sha256.clone(),
                    },
                )?;
            }
        }
        for support_ref in &revision.support_refs {
            let reference_hash = digest(&(&self.context, snapshot_ref, support_ref))?;
            let support = self.insert_node(GraphNodeV1 {
                id: GraphNodeIdV1 {
                    kind: GraphNodeKindV1::EditorialSupportReference,
                    key: support_ref.clone(),
                    revision: snapshot_identity.clone(),
                },
                origin: GraphOriginV1 {
                    owner: "postgres_store".into(),
                    artifact_key: snapshot_ref.clone(),
                    revision: snapshot_identity.clone(),
                    content_hash: reference_hash,
                },
            })?;
            self.relate(page, &support, GraphRelationV1::DependsOn)?;
            self.relate(&support, &snapshot, GraphRelationV1::DependsOn)?;
            if let Some(hash) = evidence_by_ref.get(support_ref) {
                let evidence = self.insert_node(GraphNodeV1 {
                    id: GraphNodeIdV1 {
                        kind: GraphNodeKindV1::EditorialSupportEvidence,
                        key: support_ref.clone(),
                        revision: (*hash).clone(),
                    },
                    origin: GraphOriginV1 {
                        owner: "postgres_store".into(),
                        artifact_key: support_ref.clone(),
                        revision: (*hash).clone(),
                        content_hash: (*hash).clone(),
                    },
                })?;
                // This revision used this exact payload. No claim is made
                // about equivalence to a new verified-knowledge revision.
                self.relate(page, &evidence, GraphRelationV1::DependsOn)?;
            }
        }
        Ok(())
    }

    fn relate(
        &mut self,
        from: &GraphNodeIdV1,
        to: &GraphNodeIdV1,
        relation: GraphRelationV1,
    ) -> Result<(), Failure> {
        self.relate_evidence(from, to, relation, GraphEvidenceV1::Confirmed)
    }

    fn relate_evidence(
        &mut self,
        from: &GraphNodeIdV1,
        to: &GraphNodeIdV1,
        relation: GraphRelationV1,
        evidence: GraphEvidenceV1,
    ) -> Result<(), Failure> {
        let origin = self
            .nodes
            .get(from)
            .ok_or(Failure::ReceiptInvalid)?
            .origin
            .clone();
        self.relate_origin(from, to, relation, evidence, origin)
    }

    fn relate_origin(
        &mut self,
        from: &GraphNodeIdV1,
        to: &GraphNodeIdV1,
        relation: GraphRelationV1,
        evidence: GraphEvidenceV1,
        origin: GraphOriginV1,
    ) -> Result<(), Failure> {
        if !self.nodes.contains_key(from) || !self.nodes.contains_key(to) || !origin.valid() {
            return Err(Failure::ReceiptInvalid);
        }
        let edge = GraphEdgeV1 {
            from: from.clone(),
            to: to.clone(),
            relation,
            evidence,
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
    fn push(
        &mut self,
        (record, edition): (VerifiedKnowledgeRecordV1, Option<Edition>),
    ) -> Result<(), Failure> {
        let receipt = &record.receipt;
        let commit = &receipt.commit;
        let revoked = record.use_state == VerifiedKnowledgeUseV1::Revoked;
        if !matches!(
            record.use_state,
            VerifiedKnowledgeUseV1::Historical | VerifiedKnowledgeUseV1::Revoked
        ) {
            return Err(Failure::ReceiptInvalid);
        }
        let claim_id = claim_node_key(&commit.claim_key, edition.as_ref())?;
        let previous = self.last.get(&claim_id).cloned();
        if previous.as_ref().map_or(0, |(revision, _)| *revision) != commit.expected_revision {
            return Err(Failure::ReceiptInvalid);
        }
        let current = self.add_node(
            if revoked {
                GraphNodeKindV1::KnowledgeRevocation
            } else {
                GraphNodeKindV1::Knowledge
            },
            claim_id.clone(),
            commit.revision.to_string(),
            "verified_knowledge",
            digest(receipt)?,
        )?;
        if !revoked
            && self
                .editorial_references
                .insert(
                    EditorialKnowledgeReferenceV1::support_ref_for_dispatch(&receipt.dispatch_key),
                    current.clone(),
                )
                .is_some()
        {
            return Err(Failure::ReceiptInvalid);
        }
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
                claim_id.clone(),
                candidate.revision.to_string(),
                "candidate",
                digest(candidate)?,
            )?;
            let decision = &evidence.decision;
            let decision_id = self.add_node(
                GraphNodeKindV1::ExpertDecision,
                format!("{}:{}", claim_id, candidate.revision),
                decision.decision.decision_revision.to_string(),
                "expert_decision",
                digest(decision)?,
            )?;
            let policy = &evidence.source_policy;
            let policy_id = self.add_node(
                GraphNodeKindV1::SourcePolicyRevision,
                policy_node_key(&policy.policy.source, edition.as_ref())?,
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
        self.last.insert(claim_id, (commit.revision, current));
        Ok(())
    }

    fn finish(
        self,
        scope: &KnowledgeScopeV1,
        corpus: GraphCorpusV1,
    ) -> Result<GraphSnapshotV1, Failure> {
        self.seal(GraphSourceScope::Topic(scope), corpus)
    }

    fn seal(
        self,
        scope: GraphSourceScope<'_>,
        corpus: GraphCorpusV1,
    ) -> Result<GraphSnapshotV1, Failure> {
        let nodes: Vec<_> = self.nodes.into_values().collect();
        let edges: Vec<_> = self.edges.into_iter().collect();
        let content_hash = GraphSnapshotV1::body_hash(&nodes, &edges).map_err(graph_error)?;
        let revision = scope.revision(&corpus, &content_hash)?;
        let site = scope.site();
        let snapshot = GraphSnapshotV1 {
            projection: GraphRevisionV1 {
                scope: site.clone(),
                corpus,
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
        snapshot.seal(&site.tenant_id).map_err(graph_error)
    }
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn inventory_snapshot(
    context: String,
    scope: &KnowledgeScopeV1,
    pages: Vec<InventoryPage>,
) -> Result<GraphSnapshotV1, Failure> {
    let mut builder = HistoryGraph::new(context);
    populate_inventory(&mut builder, scope, &pages, false)?;
    builder.finish(
        scope,
        GraphCorpusV1::TopicPageInventory {
            topic_key: scope.topic_key.clone(),
        },
    )
}

fn populate_inventory(
    builder: &mut HistoryGraph,
    scope: &KnowledgeScopeV1,
    pages: &[InventoryPage],
    site_scope: bool,
) -> Result<GraphNodeIdV1, Failure> {
    let topic_digest = digest(scope)?;
    let topic = builder.add_node(
        GraphNodeKindV1::Topic,
        scope.topic_key.clone(),
        topic_digest.clone(),
        "topic",
        topic_digest,
    )?;
    let mut identities = BTreeMap::new();
    let mut revisions = BTreeMap::new();
    let mut published_revisions = BTreeMap::new();
    for page in pages {
        if !page.canonical_path.starts_with('/')
            || page.canonical_path.starts_with("//")
            || page.scope_signature.is_empty()
            || page.locale.is_empty()
            || page.lifecycle_state.is_empty()
            || page.current_revision_id.as_deref()
                != page
                    .current_revision
                    .as_ref()
                    .map(|r| r.revision_id.as_str())
        {
            return Err(Failure::ReceiptInvalid);
        }
        let hash = digest(page)?;
        let id = builder.add_node(
            GraphNodeKindV1::Page,
            page.key.clone(),
            hash.clone(),
            "page_inventory",
            hash,
        )?;
        if identities.insert(page.key.clone(), id.clone()).is_some() {
            return Err(Failure::ReceiptInvalid);
        }
        builder.relate(&id, &topic, GraphRelationV1::About)?;
        if let Some(revision) = &page.current_revision {
            let hash = digest(revision)?;
            let revision_id = builder.add_node(
                GraphNodeKindV1::PageRevision,
                page.key.clone(),
                revision.revision_id.clone(),
                "cms_revision",
                hash,
            )?;
            builder.relate(&revision_id, &id, GraphRelationV1::About)?;
            builder.relate(&revision_id, &topic, GraphRelationV1::About)?;
            builder.attach_editorial_references(&revision_id, revision)?;
            revisions.insert(page.key.clone(), revision_id);
        }
        if let Some(published) = &page.published {
            if published.page_key != page.key
                || published.revision_id != published.revision.revision_id
                || !is_sha256(&published.revision.body_sha256)
                || !is_sha256(&published.candidate_hash)
                || !is_sha256(&published.delivery_key)
                || !is_sha256(&published.verification_key)
                || !is_sha256(&published.html_sha256)
            {
                return Err(Failure::ReceiptInvalid);
            }
            // The finalization identifies the public revision independently
            // of the current editorial pointer. Equal identities must have
            // the same authoritative revision metadata.
            let revision_id = builder.add_node(
                GraphNodeKindV1::PageRevision,
                page.key.clone(),
                published.revision_id.clone(),
                "cms_revision",
                digest(&published.revision)?,
            )?;
            builder.relate(&revision_id, &id, GraphRelationV1::About)?;
            builder.relate(&revision_id, &topic, GraphRelationV1::About)?;
            builder.attach_editorial_references(&revision_id, &published.revision)?;
            published_revisions.insert(page.key.clone(), (revision_id, published));
        }
        if let Some(key) = &page.cluster_key {
            let hash = digest(&(&page.scope_signature, key))?;
            let group = builder.add_node(
                GraphNodeKindV1::QueryGroup,
                key.clone(),
                hash.clone(),
                "query_group_identity",
                hash,
            )?;
            builder.relate(&id, &group, GraphRelationV1::About)?;
            if let Some(revision) = revisions.get(&page.key) {
                builder.relate(revision, &group, GraphRelationV1::About)?;
            }
        }
        if let Some(key) = &page.blueprint_key {
            let hash = digest(key)?;
            let template = builder.add_node(
                GraphNodeKindV1::Template,
                key.clone(),
                hash.clone(),
                "blueprint_identity",
                hash,
            )?;
            // This is a planning assignment, not observed published use.
            builder.relate_evidence(
                &id,
                &template,
                GraphRelationV1::UsesTemplate,
                GraphEvidenceV1::Candidate,
            )?;
        }
    }
    for page in pages {
        let id = &identities[&page.key];
        if let Some(parent) = &page.parent_key {
            if let Some(parent) = identities.get(parent) {
                if parent == id {
                    return Err(Failure::ReceiptInvalid);
                }
                // Navigation hierarchy is not a content dependency.
                builder.relate(id, parent, GraphRelationV1::RelatedTo)?;
            }
        }
        if let Some((source, published)) = published_revisions.get(&page.key) {
            let origin = GraphOriginV1 {
                owner: "publication_runtime".into(),
                artifact_key: format!("publishing-{}", published.delivery_key),
                revision: published.verification_key.clone(),
                content_hash: published.html_sha256.clone(),
            };
            for hash in &published.inline_style_hashes {
                if !is_sha256(hash) {
                    return Err(Failure::ReceiptInvalid);
                }
                let style = builder.insert_node(GraphNodeV1 {
                    id: GraphNodeIdV1 {
                        kind: GraphNodeKindV1::Design,
                        key: "inline-css".into(),
                        revision: hash.clone(),
                    },
                    origin: GraphOriginV1 {
                        owner: "publication_runtime".into(),
                        artifact_key: "inline-css".into(),
                        revision: hash.clone(),
                        content_hash: hash.clone(),
                    },
                })?;
                builder.relate_origin(
                    source,
                    &style,
                    GraphRelationV1::DependsOn,
                    GraphEvidenceV1::Confirmed,
                    origin.clone(),
                )?;
            }
            for media in &published.media_files {
                if !is_sha256(&media.content_hash) {
                    return Err(Failure::ReceiptInvalid);
                }
                let file = builder.insert_node(GraphNodeV1 {
                    id: GraphNodeIdV1 {
                        kind: GraphNodeKindV1::Media,
                        key: media.relative_path.clone(),
                        revision: media.content_hash.clone(),
                    },
                    origin: GraphOriginV1 {
                        owner: "publication_runtime".into(),
                        artifact_key: media.relative_path.clone(),
                        revision: media.content_hash.clone(),
                        content_hash: media.content_hash.clone(),
                    },
                })?;
                builder.relate_origin(
                    source,
                    &file,
                    GraphRelationV1::UsesMedia,
                    GraphEvidenceV1::Confirmed,
                    origin.clone(),
                )?;
            }
            for target in &published.targets {
                let Some((target_id, target_publication)) =
                    published_revisions.get(&target.page_node_key)
                else {
                    if site_scope {
                        // Site assembly restores and validates cross-topic targets.
                        continue;
                    }
                    return Err(Failure::ReceiptInvalid);
                };
                if target_id.revision != target.revision_id
                    || target_id == source
                    || target_publication.delivery_key != published.delivery_key
                    || target_publication.verification_key != published.verification_key
                    || target_publication.candidate_hash != published.candidate_hash
                {
                    return Err(Failure::ReceiptInvalid);
                }
                builder.relate_origin(
                    source,
                    target_id,
                    GraphRelationV1::LinksTo,
                    GraphEvidenceV1::Confirmed,
                    origin.clone(),
                )?;
            }
        }
        for target in &page.planned_targets {
            let Some(target) = identities.get(target) else {
                if site_scope {
                    continue;
                }
                return Err(Failure::ReceiptInvalid);
            };
            if target == id {
                return Err(Failure::ReceiptInvalid);
            }
            builder.relate_evidence(
                id,
                target,
                GraphRelationV1::LinksTo,
                GraphEvidenceV1::Candidate,
            )?;
        }
    }
    Ok(topic)
}

#[derive(Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum TopicGraphRow {
    Knowledge(Box<VerifiedReadState>),
    Page(Box<InventoryPage>),
}

fn finish_topic_graph(
    mut builder: HistoryGraph,
    scope: &KnowledgeScopeV1,
    pages: Vec<InventoryPage>,
) -> Result<GraphSnapshotV1, Failure> {
    populate_topic_graph(&mut builder, scope, pages, false)?;
    builder.finish(
        scope,
        GraphCorpusV1::TopicGraph {
            topic_key: scope.topic_key.clone(),
        },
    )
}

/// Resolve exact saved editorial locators against the already restored
/// knowledge receipts of this topic. A locator alone cannot establish
/// that the independent editorial admission verified the same evidence.
fn resolve_editorial_knowledge_references(builder: &mut HistoryGraph) -> Result<(), Failure> {
    let references: Vec<_> = builder
        .nodes
        .keys()
        .filter(|id| id.kind == GraphNodeKindV1::EditorialSupportReference)
        .filter_map(|id| {
            builder
                .editorial_references
                .get(&id.key)
                .map(|target| (id.clone(), target.clone()))
        })
        .collect();
    for (reference, target) in references {
        builder.relate_evidence(
            &reference,
            &target,
            GraphRelationV1::DependsOn,
            GraphEvidenceV1::Candidate,
        )?;
    }
    Ok(())
}

/// A stored CMS citation proves use of a specific historical receipt, even
/// after it has been superseded. Never bind to the latest claim by name.
fn resolve_authored_knowledge(
    graph: &mut HistoryGraph,
    page: &InventoryPage,
    site_scope: bool,
) -> Result<(), Failure> {
    for revision in page
        .current_revision
        .iter()
        .chain(page.published.iter().map(|p| &p.revision))
    {
        for AuthoredKnowledge::Knowledge {
            context_key,
            claim_key,
            revision: number,
            receipt_hash,
        } in &revision.authored_knowledge
        {
            if !site_scope && context_key != &graph.context {
                continue;
            }
            let target = GraphNodeIdV1 {
                kind: GraphNodeKindV1::Knowledge,
                key: if site_scope {
                    format!("{context_key}|{}", digest(claim_key)?)
                } else {
                    claim_key.clone()
                },
                revision: number.to_string(),
            };
            let node = graph.nodes.get(&target).ok_or(Failure::ReceiptInvalid)?;
            if &node.origin.content_hash != receipt_hash
                || node.origin.artifact_key
                    != format!("{context_key}|verified_knowledge|{claim_key}")
            {
                return Err(Failure::ReceiptInvalid);
            }
            let source = GraphNodeIdV1 {
                kind: GraphNodeKindV1::PageRevision,
                key: page.key.clone(),
                revision: revision.revision_id.clone(),
            };
            graph.relate(&source, &target, GraphRelationV1::DependsOn)?;
        }
    }
    Ok(())
}

fn populate_topic_graph(
    builder: &mut HistoryGraph,
    scope: &KnowledgeScopeV1,
    pages: Vec<InventoryPage>,
    site_scope: bool,
) -> Result<(), Failure> {
    let topic = populate_inventory(builder, scope, &pages, site_scope)?;
    if !site_scope {
        for page in &pages {
            resolve_authored_knowledge(builder, page, false)?;
        }
    }
    resolve_editorial_knowledge_references(builder)?;
    let knowledge: Vec<_> = builder
        .nodes
        .keys()
        .filter(|id| {
            matches!(
                id.kind,
                GraphNodeKindV1::Knowledge | GraphNodeKindV1::KnowledgeRevocation
            )
        })
        .cloned()
        .collect();
    for id in knowledge {
        // Topic membership is not proof that a page uses this knowledge.
        builder.relate(&id, &topic, GraphRelationV1::About)?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SiteGraphRow {
    topic_key: String,
    row: Option<TopicGraphRow>,
}

struct SiteTopic {
    scope: KnowledgeScopeV1,
    builder: HistoryGraph,
    pages: Vec<InventoryPage>,
}

/// Keep globally identified pages and byte-identical shared artifacts. Local
/// claim/template planning identities are namespaced, not guessed to be equal.
fn merge_site_topic(site: &mut HistoryGraph, topic: HistoryGraph) -> Result<(), Failure> {
    let mut ids = BTreeMap::new();
    let prefix = format!("{}|", topic.context);
    for mut node in topic.nodes.into_values() {
        let old = node.id.clone();
        let scoped = node.origin.artifact_key.starts_with(&prefix);
        if scoped
            && !matches!(
                node.id.kind,
                GraphNodeKindV1::Page | GraphNodeKindV1::PageRevision | GraphNodeKindV1::Topic
            )
        {
            node.id.key = format!("{}|{}", topic.context, digest(&node.id.key)?);
        }
        let id = site.insert_node(node)?;
        ids.insert(old, id);
    }
    // A dispatch identifies one historical revision. Preserve its mapping
    // through namespacing so other topics can refer to the same receipt.
    for (reference, local) in topic.editorial_references {
        let target = ids.get(&local).ok_or(Failure::ReceiptInvalid)?;
        if site
            .editorial_references
            .insert(reference, target.clone())
            .is_some()
        {
            return Err(Failure::ReceiptInvalid);
        }
    }
    for edge in topic.edges {
        let from = ids.get(&edge.from).ok_or(Failure::ReceiptInvalid)?;
        let to = ids.get(&edge.to).ok_or(Failure::ReceiptInvalid)?;
        site.relate_origin(from, to, edge.relation, edge.evidence, edge.origin)?;
    }
    Ok(())
}

fn assemble_site_graph(
    scope: &SiteGraphScopeV1,
    topics: BTreeMap<String, SiteTopic>,
    dependency_v2: bool,
) -> Result<GraphSnapshotV1, Failure> {
    let mut site = HistoryGraph::new(format!("site|{}", scope.site_key));
    let mut pages = BTreeMap::new();
    for (_, mut topic) in topics {
        for page in &topic.pages {
            if pages.insert(page.key.clone(), page.clone()).is_some() {
                return Err(Failure::ReceiptInvalid);
            }
        }
        populate_topic_graph(&mut topic.builder, &topic.scope, topic.pages, true)?;
        merge_site_topic(&mut site, topic.builder)?;
    }
    // Resolve only within the assembled, tenant-owned site. A cross-topic
    // locator is a candidate dependency, never proof of editorial admission.
    resolve_editorial_knowledge_references(&mut site)?;
    let page_ids: BTreeMap<_, _> = site
        .nodes
        .keys()
        .filter(|id| id.kind == GraphNodeKindV1::Page)
        .map(|id| (id.key.clone(), id.clone()))
        .collect();
    for page in pages.values() {
        resolve_authored_knowledge(&mut site, page, true)?;
        let id = page_ids.get(&page.key).ok_or(Failure::ReceiptInvalid)?;
        if let Some(parent) = page.parent_key.as_ref().and_then(|key| page_ids.get(key)) {
            site.relate(id, parent, GraphRelationV1::RelatedTo)?;
        }
        for target in &page.planned_targets {
            let target = page_ids.get(target).ok_or(Failure::ReceiptInvalid)?;
            site.relate_evidence(
                id,
                target,
                GraphRelationV1::LinksTo,
                GraphEvidenceV1::Candidate,
            )?;
        }
        if let Some(publication) = &page.published {
            let source = GraphNodeIdV1 {
                kind: GraphNodeKindV1::PageRevision,
                key: page.key.clone(),
                revision: publication.revision_id.clone(),
            };
            let origin = GraphOriginV1 {
                owner: "publication_runtime".into(),
                artifact_key: format!("publishing-{}", publication.delivery_key),
                revision: publication.verification_key.clone(),
                content_hash: publication.html_sha256.clone(),
            };
            for target in &publication.targets {
                let observed = pages
                    .get(&target.page_node_key)
                    .and_then(|page| page.published.as_ref())
                    .ok_or(Failure::ReceiptInvalid)?;
                if observed.revision_id != target.revision_id
                    || observed.delivery_key != publication.delivery_key
                    || observed.verification_key != publication.verification_key
                    || observed.candidate_hash != publication.candidate_hash
                {
                    return Err(Failure::ReceiptInvalid);
                }
                let target = GraphNodeIdV1 {
                    kind: GraphNodeKindV1::PageRevision,
                    key: target.page_node_key.clone(),
                    revision: target.revision_id.clone(),
                };
                site.relate_origin(
                    &source,
                    &target,
                    GraphRelationV1::LinksTo,
                    GraphEvidenceV1::Confirmed,
                    origin.clone(),
                )?;
            }
        }
    }
    if dependency_v2 {
        stage4::add_dependencies(&mut site, &pages, &page_ids)?;
    }
    site.seal(GraphSourceScope::Site(scope), GraphCorpusV1::SiteRevision)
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
    prepare_graph_snapshot(
        pool,
        GraphSourceScope::Topic(&request.scope),
        GraphCorpusV1::TopicKnowledgeHistory {
            topic_key: request.scope.topic_key.clone(),
        },
        run,
        dispatch_key,
        false,
    )
    .await
}

pub async fn prepare_page_inventory(
    pool: &PgPool,
    request: &PreparePageInventoryV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<GraphSnapshotV1, Failure> {
    request.validate(run.tenant_id)?;
    prepare_graph_snapshot(
        pool,
        GraphSourceScope::Topic(&request.scope),
        GraphCorpusV1::TopicPageInventory {
            topic_key: request.scope.topic_key.clone(),
        },
        run,
        dispatch_key,
        false,
    )
    .await
}

pub async fn prepare_topic_graph(
    pool: &PgPool,
    request: &PreparePageInventoryV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<GraphSnapshotV1, Failure> {
    request.validate(run.tenant_id)?;
    prepare_graph_snapshot(
        pool,
        GraphSourceScope::Topic(&request.scope),
        GraphCorpusV1::TopicGraph {
            topic_key: request.scope.topic_key.clone(),
        },
        run,
        dispatch_key,
        false,
    )
    .await
}

pub async fn prepare_site_graph(
    pool: &PgPool,
    request: &PrepareSiteGraphV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
) -> Result<GraphSnapshotV1, Failure> {
    request.validate(run.tenant_id)?;
    prepare_graph_snapshot(
        pool,
        GraphSourceScope::Site(&request.scope),
        GraphCorpusV1::SiteRevision,
        run,
        dispatch_key,
        false,
    )
    .await
}

async fn prepare_graph_snapshot(
    pool: &PgPool,
    scope: GraphSourceScope<'_>,
    corpus: GraphCorpusV1,
    run: KnowledgeSchemaRun<'_>,
    dispatch_key: &str,
    dependency_v2: bool,
) -> Result<GraphSnapshotV1, Failure> {
    let context = scope.context()?;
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
        validate_snapshot(&snapshot, scope, &corpus, &saved, run.tenant_id)?;
        tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
        return transport(snapshot, saved.len(), run.tenant_id);
    }
    let snapshot = match &corpus {
        GraphCorpusV1::TopicKnowledgeHistory { .. } => {
            let GraphSourceScope::Topic(scope) = scope else {
                return Err(Failure::InvalidInput);
            };
            let mut builder = HistoryGraph::new(context.clone());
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
                let record = verified_graph_record(scope, state, run.tenant_id)?;
                builder.push(record)?;
            }
            drop(rows);
            builder.finish(scope, corpus.clone())?
        }
        GraphCorpusV1::TopicPageInventory { .. } => {
            let GraphSourceScope::Topic(scope) = scope else {
                return Err(Failure::InvalidInput);
            };
            let mut rows = sqlx::query_scalar::<_, Json<InventoryPage>>(
                "SELECT * FROM pipeline.prepare_page_inventory_graph_v1($1,$2,$3,$4,$5)",
            )
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch(&mut *tx);
            let mut pages = Vec::new();
            let mut bytes = 0_usize;
            while let Some(Json(page)) = rows.try_next().await.map_err(db_error)? {
                bytes = bytes.saturating_add(
                    serde_json::to_vec(&page)
                        .map_err(|_| Failure::WireInvalid)?
                        .len(),
                );
                if bytes > GRAPH_RECEIPT_BYTES {
                    return Err(Failure::ResultTooLarge);
                }
                pages.push(page);
            }
            drop(rows);
            inventory_snapshot(context.clone(), scope, pages)?
        }
        GraphCorpusV1::TopicGraph { .. } => {
            let GraphSourceScope::Topic(scope) = scope else {
                return Err(Failure::InvalidInput);
            };
            let mut builder = HistoryGraph::new(context.clone());
            let mut rows = sqlx::query_scalar::<_, Json<TopicGraphRow>>(
                "SELECT * FROM pipeline.prepare_topic_graph_v1($1,$2,$3,$4,$5)",
            )
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch(&mut *tx);
            let mut pages = Vec::new();
            let mut bytes = 0_usize;
            while let Some(Json(row)) = rows.try_next().await.map_err(db_error)? {
                match row {
                    TopicGraphRow::Knowledge(state) => {
                        builder.push(verified_graph_record(scope, *state, run.tenant_id)?)?;
                    }
                    TopicGraphRow::Page(page) => {
                        bytes = bytes.saturating_add(
                            serde_json::to_vec(&page)
                                .map_err(|_| Failure::WireInvalid)?
                                .len(),
                        );
                        if bytes > GRAPH_RECEIPT_BYTES {
                            return Err(Failure::ResultTooLarge);
                        }
                        pages.push(*page);
                    }
                }
            }
            drop(rows);
            finish_topic_graph(builder, scope, pages)?
        }
        GraphCorpusV1::SiteRevision => {
            let GraphSourceScope::Site(scope) = scope else {
                return Err(Failure::InvalidInput);
            };
            let mut rows = sqlx::query_scalar::<_, Json<SiteGraphRow>>(
                "SELECT * FROM pipeline.prepare_site_graph_v1($1,$2,$3,$4,$5)",
            )
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch(&mut *tx);
            let mut topics = BTreeMap::<String, SiteTopic>::new();
            let mut bytes = 0_usize;
            while let Some(Json(row)) = rows.try_next().await.map_err(db_error)? {
                let topic_scope = KnowledgeScopeV1 {
                    tenant_id: scope.tenant_id.clone(),
                    site_key: scope.site_key.clone(),
                    topic_key: row.topic_key.clone(),
                };
                if !topic_scope.valid_for(run.tenant_id) {
                    return Err(Failure::ReceiptInvalid);
                }
                let topic_context = GraphSourceScope::Topic(&topic_scope).context()?;
                let topic = topics.entry(row.topic_key).or_insert_with(|| SiteTopic {
                    scope: topic_scope,
                    builder: HistoryGraph::new(topic_context),
                    pages: Vec::new(),
                });
                match row.row {
                    Some(TopicGraphRow::Knowledge(state)) => {
                        let before = topic.builder.bytes;
                        topic.builder.push(verified_graph_record(
                            &topic.scope,
                            *state,
                            run.tenant_id,
                        )?)?;
                        bytes = bytes.saturating_add(topic.builder.bytes - before);
                    }
                    Some(TopicGraphRow::Page(page)) => {
                        bytes = bytes.saturating_add(
                            serde_json::to_vec(&page)
                                .map_err(|_| Failure::WireInvalid)?
                                .len(),
                        );
                        topic.pages.push(*page);
                    }
                    None => bytes = bytes.saturating_add(topic.scope.topic_key.len() + 64),
                }
                if bytes > GRAPH_RECEIPT_BYTES {
                    return Err(Failure::ResultTooLarge);
                }
            }
            drop(rows);
            assemble_site_graph(scope, topics, dependency_v2)?
        }
    };
    let bytes = serde_json::to_vec(&snapshot).map_err(|_| Failure::WireInvalid)?;
    validate_snapshot(&snapshot, scope, &corpus, &bytes, run.tenant_id)?;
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
    transport(snapshot, bytes.len(), run.tenant_id)
}

fn transport(
    snapshot: GraphSnapshotV1,
    bytes: usize,
    tenant: &str,
) -> Result<GraphSnapshotV1, Failure> {
    if bytes <= GRAPH_INLINE_BYTES {
        Ok(snapshot)
    } else {
        snapshot.stored_reference(tenant).map_err(graph_error)
    }
}

fn validate_snapshot(
    snapshot: &GraphSnapshotV1,
    scope: GraphSourceScope<'_>,
    corpus: &GraphCorpusV1,
    bytes: &[u8],
    tenant: &str,
) -> Result<(), Failure> {
    snapshot.validate(tenant).map_err(graph_error)?;
    if bytes.len() > GRAPH_RECEIPT_BYTES {
        return Err(Failure::ResultTooLarge);
    }
    if snapshot.projection.scope != scope.site()
        || snapshot.projection.source.artifact_key != scope.context()?
        || &snapshot.projection.corpus != corpus
        || snapshot.coverage != GraphCoverageV1::WholeRevision
        || snapshot.projection.revision
            != scope.revision(corpus, &snapshot.projection.content_hash)?
        || serde_json::to_vec(snapshot).map_err(|_| Failure::WireInvalid)? != bytes
    {
        return Err(Failure::ReceiptInvalid);
    }
    Ok(())
}

#[cfg(test)]
mod inventory_tests {
    use super::*;

    #[test]
    fn claim_nodes_are_distinct_even_for_digest_shaped_legacy_keys() {
        let mut keys = BTreeSet::new();
        for language in ["de", "fr"] {
            let ed = Edition {
                market: Some("ch".into()),
                language: Some(language.into()),
            };
            let key = claim_node_key("limit", Some(&ed)).unwrap();
            assert!(keys.insert(key.clone()));
            assert_eq!(claim_node_key("limit", Some(&ed)).unwrap(), key);
            let legacy = digest(&("limit", &ed)).unwrap();
            assert_eq!(claim_node_key(&legacy, None).unwrap(), legacy);
            assert!(keys.insert(legacy));
        }
    }

    #[test]
    fn policy_nodes_preserve_legacy_keys_and_split_local_revision_numbers() {
        let source = PolicySourceV1::Authored {
            key: "guide".into(),
        };
        let edition = |m: &str, l: &str| Edition {
            market: Some(m.into()),
            language: Some(l.into()),
        };
        let mut keys = BTreeSet::new();
        let legacy = policy_node_key(&source, None).unwrap();
        assert_eq!(legacy, digest(&source).unwrap());
        keys.insert(legacy);
        for ed in [
            edition("ch", "de"),
            edition("de", "de"),
            edition("ch", "fr"),
        ] {
            let key = policy_node_key(&source, Some(&ed)).unwrap();
            assert!(keys.insert(key.clone()));
            assert_eq!(policy_node_key(&source, Some(&ed)).unwrap(), key);
        }
    }

    fn page(key: &str) -> InventoryPage {
        InventoryPage {
            key: key.into(),
            scope_signature: "travel-pl".into(),
            canonical_path: format!("/{key}/"),
            locale: "pl".into(),
            lifecycle_state: "published".into(),
            parent_key: None,
            cluster_key: Some("travel-query".into()),
            blueprint_key: Some("guide".into()),
            cms_status: Some("published".into()),
            current_revision_id: Some(format!("{key}-r1")),
            current_revision: Some(InventoryRevision {
                revision_id: format!("{key}-r1"),
                revision_status: "published".into(),
                freshness_class: "fresh".into(),
                body_sha256: "a".repeat(64),
                truth_snapshot_ref: None,
                support_refs: Vec::new(),
                support_evidence: Vec::new(),
                confirmed_knowledge: Vec::new(),
                authored_knowledge: Vec::new(),
                section_template_bindings: Vec::new(),
            }),
            published: None,
            planned_targets: Vec::new(),
            market: None,
            current_blocks: Vec::new(),
            published_blocks: Vec::new(),
        }
    }

    fn publication(page: &InventoryPage, targets: Vec<PublishedTarget>) -> PublishedPage {
        let revision = page.current_revision.clone().unwrap();
        PublishedPage {
            page_key: page.key.clone(),
            revision_id: revision.revision_id.clone(),
            revision,
            delivery_key: "a".repeat(64),
            verification_key: "b".repeat(64),
            candidate_hash: "c".repeat(64),
            html_sha256: "d".repeat(64),
            observed_path: None,
            targets,
            inline_style_hashes: Vec::new(),
            media_files: Vec::new(),
        }
    }

    #[test]
    fn inventory_preserves_verified_revision_links_separately_from_plans() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut source = page("source");
        source.planned_targets.push("target".into());
        source.published = Some(publication(
            &source,
            vec![PublishedTarget {
                page_node_key: "target".into(),
                revision_id: "target-r1".into(),
            }],
        ));
        let mut target = page("target");
        target.published = Some(publication(&target, Vec::new()));
        let graph = inventory_snapshot(
            "topic|travel|visa".into(),
            &scope,
            vec![source.clone(), target.clone()],
        )
        .unwrap();
        let confirmed = graph
            .edges
            .iter()
            .find(|edge| {
                edge.relation == GraphRelationV1::LinksTo
                    && edge.evidence == GraphEvidenceV1::Confirmed
            })
            .unwrap();
        assert_eq!(confirmed.from.kind, GraphNodeKindV1::PageRevision);
        assert_eq!(confirmed.to.revision, "target-r1");
        assert_eq!(confirmed.origin.owner, "publication_runtime");
        assert_eq!(confirmed.origin.revision, "b".repeat(64));
        assert_eq!(confirmed.origin.content_hash, "d".repeat(64));
        assert!(graph.edges.iter().any(|edge| {
            edge.relation == GraphRelationV1::LinksTo && edge.evidence == GraphEvidenceV1::Candidate
        }));
        source.published.as_mut().unwrap().targets[0].revision_id = "stale".into();
        assert!(
            inventory_snapshot("topic|travel|visa".into(), &scope, vec![source, target]).is_err()
        );
    }

    #[test]
    fn inventory_retains_public_links_when_editorial_revisions_change() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut source = page("source");
        source.published = Some(publication(
            &source,
            vec![PublishedTarget {
                page_node_key: "target".into(),
                revision_id: "target-r1".into(),
            }],
        ));
        let mut target = page("target");
        target.published = Some(publication(&target, Vec::new()));
        for page in [&mut source, &mut target] {
            let revision = format!("{}-r2", page.key);
            page.current_revision_id = Some(revision.clone());
            page.current_revision = Some(InventoryRevision {
                revision_id: revision,
                revision_status: "draft".into(),
                freshness_class: "fresh".into(),
                body_sha256: "e".repeat(64),
                truth_snapshot_ref: None,
                support_refs: Vec::new(),
                support_evidence: Vec::new(),
                confirmed_knowledge: Vec::new(),
                authored_knowledge: Vec::new(),
                section_template_bindings: Vec::new(),
            });
            page.cms_status = Some("draft".into());
        }
        let graph = inventory_snapshot(
            "topic|travel|visa".into(),
            &scope,
            vec![source.clone(), target.clone()],
        )
        .unwrap();
        assert_eq!(
            graph
                .nodes
                .iter()
                .filter(|node| node.id.kind == GraphNodeKindV1::PageRevision)
                .count(),
            4
        );
        let links: Vec<_> = graph
            .edges
            .iter()
            .filter(|edge| {
                edge.relation == GraphRelationV1::LinksTo
                    && edge.evidence == GraphEvidenceV1::Confirmed
            })
            .collect();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].from.revision, "source-r1");
        assert_eq!(links[0].to.revision, "target-r1");
        target.published.as_mut().unwrap().delivery_key = "f".repeat(64);
        assert!(
            inventory_snapshot("topic|travel|visa".into(), &scope, vec![source, target]).is_err()
        );
    }

    #[test]
    fn independently_observed_support_confirms_only_the_exact_page_revision() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut builder = HistoryGraph::new("topic|travel|visa".into());
        let target = builder
            .add_node(
                GraphNodeKindV1::Knowledge,
                "claim".into(),
                "1".into(),
                "verified_knowledge",
                "a".repeat(64),
            )
            .unwrap();
        let support_ref = EditorialKnowledgeReferenceV1::support_ref_for_dispatch(&"b".repeat(64));
        builder
            .editorial_references
            .insert(support_ref.clone(), target.clone());
        let mut proven = page("proven");
        let mut candidate = page("candidate");
        for page in [&mut proven, &mut candidate] {
            let revision = page.current_revision.as_mut().unwrap();
            revision.truth_snapshot_ref = Some("shared-snapshot".into());
            revision.support_refs = vec![support_ref.clone()];
        }
        proven
            .current_revision
            .as_mut()
            .unwrap()
            .confirmed_knowledge
            .push(InventoryKnowledgeProof {
                support_ref,
                grant_id: "generation-grant".into(),
                dispatch_key: "c".repeat(64),
                result_sha256: "d".repeat(64),
                provenance_hash: "e".repeat(64),
            });
        let graph = finish_topic_graph(builder, &scope, vec![proven, candidate]).unwrap();
        let impact = projection_contracts::graph::analyze_impact(
            &graph,
            &projection_contracts::graph::GraphImpactQueryV1 { changed: target },
            "tenant",
        )
        .unwrap();
        assert!(impact
            .confirmed_in_snapshot
            .iter()
            .any(|path| path.affected.key == "proven"));
        assert!(!impact
            .confirmed_in_snapshot
            .iter()
            .any(|path| path.affected.key == "candidate"));
        assert!(impact
            .possible_in_snapshot
            .iter()
            .any(|path| path.affected.key == "candidate"));
        assert!(graph.edges.iter().any(|edge| {
            edge.from.key == "proven"
                && edge.evidence == GraphEvidenceV1::Confirmed
                && edge.origin.owner == "editorial_provider"
                && edge.origin.content_hash == "d".repeat(64)
        }));
    }

    #[test]
    fn exact_editorial_locator_resolves_only_to_its_original_knowledge_receipt() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut builder = HistoryGraph::new("topic|travel|visa".into());
        let original = builder
            .add_node(
                GraphNodeKindV1::Knowledge,
                "claim".into(),
                "1".into(),
                "verified_knowledge",
                "a".repeat(64),
            )
            .unwrap();
        let replacement = builder
            .add_node(
                GraphNodeKindV1::Knowledge,
                "claim".into(),
                "2".into(),
                "verified_knowledge",
                "b".repeat(64),
            )
            .unwrap();
        let original_ref = EditorialKnowledgeReferenceV1::support_ref_for_dispatch(&"c".repeat(64));
        builder
            .editorial_references
            .insert(original_ref.clone(), original.clone());
        builder.editorial_references.insert(
            EditorialKnowledgeReferenceV1::support_ref_for_dispatch(&"d".repeat(64)),
            replacement.clone(),
        );
        let mut page = page("source");
        let revision = page.current_revision.as_mut().unwrap();
        revision.truth_snapshot_ref = Some("snapshot".into());
        revision.support_refs = vec![
            original_ref,
            EditorialKnowledgeReferenceV1::support_ref_for_dispatch(&"f".repeat(64)),
            "claim".into(),
        ];
        let graph = finish_topic_graph(builder, &scope, vec![page]).unwrap();
        let resolved: Vec<_> = graph
            .edges
            .iter()
            .filter(|edge| {
                edge.from.kind == GraphNodeKindV1::EditorialSupportReference
                    && edge.to.kind == GraphNodeKindV1::Knowledge
            })
            .collect();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].to, original);
        assert_ne!(resolved[0].to, replacement);
        assert_eq!(resolved[0].evidence, GraphEvidenceV1::Candidate);
        let impact = projection_contracts::graph::analyze_impact(
            &graph,
            &projection_contracts::graph::GraphImpactQueryV1 { changed: original },
            "tenant",
        )
        .unwrap();
        assert!(impact
            .possible_in_snapshot
            .iter()
            .any(|path| path.affected.kind == GraphNodeKindV1::PageRevision));
        assert!(!impact
            .confirmed_in_snapshot
            .iter()
            .any(|path| path.affected.kind == GraphNodeKindV1::PageRevision));
    }

    #[test]
    fn inventory_distinguishes_two_exact_support_payloads_for_the_same_reference() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut first = page("first");
        let mut second = page("second");
        for (page, hash) in [(&mut first, "a".repeat(64)), (&mut second, "b".repeat(64))] {
            let revision = page.current_revision.as_mut().unwrap();
            revision.truth_snapshot_ref = Some("snapshot".into());
            revision.support_refs = vec!["rule".into()];
            revision.support_evidence.push(InventorySupportEvidence {
                support_ref: "rule".into(),
                content_hash: hash,
            });
        }
        let graph = inventory_snapshot(
            "topic|travel|visa".into(),
            &scope,
            vec![first.clone(), second.clone()],
        )
        .unwrap();
        assert_eq!(
            graph
                .nodes
                .iter()
                .filter(|node| node.id.kind == GraphNodeKindV1::EditorialSupportEvidence)
                .count(),
            2
        );
        assert!(graph.edges.iter().any(|edge| {
            edge.from.key == "first"
                && edge.to.kind == GraphNodeKindV1::EditorialSupportEvidence
                && edge.to.revision == "a".repeat(64)
        }));
        assert!(!graph
            .nodes
            .iter()
            .any(|node| node.id.kind == GraphNodeKindV1::Knowledge));
        first
            .current_revision
            .as_mut()
            .unwrap()
            .support_refs
            .clear();
        assert!(
            inventory_snapshot("topic|travel|visa".into(), &scope, vec![first, second]).is_err()
        );
    }

    #[test]
    fn inventory_retains_exact_editorial_reference_dependencies_without_inventing_facts() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut first = page("first");
        let mut second = page("second");
        for (page, snapshot) in [(&mut first, "snapshot-1"), (&mut second, "snapshot-2")] {
            let revision = page.current_revision.as_mut().unwrap();
            revision.truth_snapshot_ref = Some(snapshot.into());
            revision.support_refs = vec!["support-1".into()];
        }
        let graph = inventory_snapshot(
            "topic|travel|visa".into(),
            &scope,
            vec![first.clone(), second.clone()],
        )
        .unwrap();
        let refs: Vec<_> = graph
            .nodes
            .iter()
            .filter(|node| node.id.kind == GraphNodeKindV1::EditorialSupportReference)
            .collect();
        assert_eq!(refs.len(), 2);
        assert_ne!(refs[0].id.revision, refs[1].id.revision);
        assert_eq!(
            graph
                .edges
                .iter()
                .filter(|edge| {
                    edge.from.kind == GraphNodeKindV1::PageRevision
                        && edge.to.kind == GraphNodeKindV1::EditorialSupportReference
                        && edge.relation == GraphRelationV1::DependsOn
                        && edge.evidence == GraphEvidenceV1::Confirmed
                })
                .count(),
            2
        );
        assert!(!graph.nodes.iter().any(|node| {
            matches!(
                node.id.kind,
                GraphNodeKindV1::Knowledge | GraphNodeKindV1::SourceFragment
            )
        }));
        first.current_revision.as_mut().unwrap().truth_snapshot_ref = None;
        assert!(
            inventory_snapshot("topic|travel|visa".into(), &scope, vec![first, second]).is_err()
        );
    }

    #[test]
    fn inventory_keeps_exact_template_versions_across_public_and_editorial_revisions() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut source = page("source");
        source
            .current_revision
            .as_mut()
            .unwrap()
            .section_template_bindings
            .push(InventoryTemplateBinding {
                template_key: "overview".into(),
                template_version: 1,
                content_hash: "a".repeat(64),
            });
        source.published = Some(publication(&source, Vec::new()));
        source.current_revision_id = Some("source-r2".into());
        let revision = source.current_revision.as_mut().unwrap();
        revision.revision_id = "source-r2".into();
        revision.section_template_bindings[0].template_version = 2;
        revision.section_template_bindings[0].content_hash = "b".repeat(64);
        let graph = inventory_snapshot("topic|travel|visa".into(), &scope, vec![source]).unwrap();
        let edges: Vec<_> = graph
            .edges
            .iter()
            .filter(|edge| {
                edge.relation == GraphRelationV1::UsesTemplate
                    && edge.evidence == GraphEvidenceV1::Confirmed
            })
            .collect();
        assert_eq!(edges.len(), 2);
        assert!(edges.iter().any(|edge| {
            edge.from.revision == "source-r1" && edge.to.revision == format!("1:{}", "a".repeat(64))
        }));
        assert!(edges.iter().any(|edge| {
            edge.from.revision == "source-r2" && edge.to.revision == format!("2:{}", "b".repeat(64))
        }));
    }

    #[test]
    fn inventory_projects_only_public_style_and_media_evidence() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut source = page("source");
        let mut published = publication(&source, Vec::new());
        published.inline_style_hashes.push("a".repeat(64));
        published.media_files.push(PublishedMediaFile {
            relative_path: "assets/photo.svg".into(),
            content_hash: "b".repeat(64),
        });
        source.published = Some(published);
        let graph =
            inventory_snapshot("topic|travel|visa".into(), &scope, vec![source.clone()]).unwrap();
        assert!(graph.edges.iter().any(|edge| {
            edge.from.revision == "source-r1"
                && edge.to.kind == GraphNodeKindV1::Design
                && edge.to.revision == "a".repeat(64)
                && edge.evidence == GraphEvidenceV1::Confirmed
        }));
        assert!(graph.edges.iter().any(|edge| {
            edge.from.revision == "source-r1"
                && edge.to.kind == GraphNodeKindV1::Media
                && edge.to.revision == "b".repeat(64)
                && edge.relation == GraphRelationV1::UsesMedia
                && edge.evidence == GraphEvidenceV1::Confirmed
        }));
        source.published.as_mut().unwrap().media_files[0].content_hash = "invalid".into();
        assert!(inventory_snapshot("topic|travel|visa".into(), &scope, vec![source]).is_err());
    }

    #[test]
    fn authored_evidence_binds_only_the_saved_receipt_in_topic_and_site_impact() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "workshop".into(),
            topic_key: "materials".into(),
        };
        let build = |site: bool, hash: &str| {
            let context = "topic|workshop|materials";
            let mut builder = HistoryGraph::new(context.into());
            for (revision, receipt) in [("1", "a"), ("2", "b")] {
                builder.add_node(
                    GraphNodeKindV1::Knowledge,
                    "wood".into(),
                    revision.into(),
                    "verified_knowledge",
                    receipt.repeat(64),
                )?;
            }
            let mut item = page("alder");
            let revision = item.current_revision.as_mut().unwrap();
            revision.authored_knowledge = serde_json::from_value(serde_json::json!([{
                "kind":"knowledge","context_key":context,"claim_key":"wood",
                "revision":1,"receipt_hash":hash.repeat(64)
            }]))
            .unwrap();
            if !site {
                return finish_topic_graph(builder, &scope, vec![item]);
            }
            let mut catalog = scope.clone();
            catalog.topic_key = "catalog".into();
            let topics = BTreeMap::from([
                (
                    "materials".into(),
                    SiteTopic {
                        scope: scope.clone(),
                        builder,
                        pages: vec![],
                    },
                ),
                (
                    "catalog".into(),
                    SiteTopic {
                        scope: catalog,
                        builder: HistoryGraph::new("topic|workshop|catalog".into()),
                        pages: vec![item],
                    },
                ),
            ]);
            assemble_site_graph(
                &SiteGraphScopeV1 {
                    tenant_id: scope.tenant_id.clone(),
                    site_key: scope.site_key.clone(),
                },
                topics,
                false,
            )
        };
        for site in [false, true] {
            assert!(matches!(build(site, "b"), Err(Failure::ReceiptInvalid)));
            let graph = build(site, "a").unwrap();
            let facts: Vec<_> = graph
                .nodes
                .iter()
                .filter(|n| n.id.kind == GraphNodeKindV1::Knowledge)
                .collect();
            assert_eq!(facts.len(), 2);
            for fact in facts {
                let impact = projection_contracts::graph::analyze_impact(
                    &graph,
                    &projection_contracts::graph::GraphImpactQueryV1 {
                        changed: fact.id.clone(),
                    },
                    "tenant",
                )
                .unwrap();
                assert_eq!(
                    impact
                        .confirmed_in_snapshot
                        .iter()
                        .any(|path| path.affected.kind == GraphNodeKindV1::PageRevision
                            && path.affected.key == "alder"
                            && path.affected.revision == "alder-r1"),
                    fact.id.revision == "1"
                );
            }
        }
    }

    #[test]
    fn stored_site_graph_keeps_both_dependents_among_513_pages() {
        let scope = SiteGraphScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "workshop".into(),
        };
        let topic = |key: &str, pages| SiteTopic {
            scope: KnowledgeScopeV1 {
                tenant_id: scope.tenant_id.clone(),
                site_key: scope.site_key.clone(),
                topic_key: key.into(),
            },
            builder: HistoryGraph::new(format!("topic|workshop|{key}")),
            pages,
        };
        let mut materials = topic("materials", vec![]);
        materials
            .builder
            .add_node(
                GraphNodeKindV1::Knowledge,
                "wood".into(),
                "1".into(),
                "verified_knowledge",
                "a".repeat(64),
            )
            .unwrap();
        let dependent = |key: &str| {
            let mut item = page(key);
            item.current_revision.as_mut().unwrap().authored_knowledge =
                serde_json::from_value(serde_json::json!([{
                    "kind":"knowledge","context_key":"topic|workshop|materials",
                    "claim_key":"wood","revision":1,"receipt_hash":"a".repeat(64)
                }]))
                .unwrap();
            item
        };
        let mut catalog = vec![dependent("alder")];
        catalog.extend((0..511).map(|i| page(&format!("model-{i}"))));
        let snapshot = assemble_site_graph(
            &scope,
            BTreeMap::from([
                ("materials".into(), materials),
                ("catalog".into(), topic("catalog", catalog)),
                (
                    "guides".into(),
                    topic("guides", vec![dependent("wood-guide")]),
                ),
            ]),
            false,
        )
        .unwrap();
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        validate_snapshot(
            &snapshot,
            GraphSourceScope::Site(&scope),
            &GraphCorpusV1::SiteRevision,
            &bytes,
            "tenant",
        )
        .unwrap();
        assert!(bytes.len() > GRAPH_INLINE_BYTES);
        let reference = transport(snapshot, bytes.len(), "tenant").unwrap();
        assert!(reference.nodes.is_empty() && reference.edges.is_empty());
        assert!(serde_json::to_vec(&reference).unwrap().len() <= GRAPH_INLINE_BYTES);
        let full = reference
            .resolve_receipt(serde_json::from_slice(&bytes).unwrap(), "tenant")
            .unwrap();
        assert_eq!(
            full.nodes
                .iter()
                .filter(|n| n.id.kind == GraphNodeKindV1::PageRevision)
                .count(),
            513
        );
        let fact = full
            .nodes
            .iter()
            .find(|n| n.id.kind == GraphNodeKindV1::Knowledge)
            .unwrap();
        let impact = projection_contracts::graph::analyze_impact(
            &full,
            &projection_contracts::graph::GraphImpactQueryV1 {
                changed: fact.id.clone(),
            },
            "tenant",
        )
        .unwrap();
        let mut revisions: Vec<_> = impact
            .confirmed_in_snapshot
            .iter()
            .filter(|p| p.affected.kind == GraphNodeKindV1::PageRevision)
            .map(|p| p.affected.revision.as_str())
            .collect();
        revisions.sort_unstable();
        assert_eq!(revisions, ["alder-r1", "wood-guide-r1"]);
    }

    #[test]
    fn site_impact_follows_exact_references_across_topics_without_certifying_manual_use() {
        let scope = SiteGraphScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "workshop".into(),
        };
        let build = |duplicate: bool| {
            let mut topics = BTreeMap::new();
            for key in ["ergonomics", "materials"] {
                let mut builder = HistoryGraph::new(format!("topic|workshop|{key}"));
                let claim = builder
                    .add_node(
                        GraphNodeKindV1::Knowledge,
                        "height".into(),
                        "1".into(),
                        "verified_knowledge",
                        digest(&key).unwrap(),
                    )
                    .unwrap();
                let reference =
                    EditorialKnowledgeReferenceV1::support_ref_for_dispatch(&"c".repeat(64));
                let mut item = page(key);
                if key == "materials" || duplicate {
                    builder
                        .editorial_references
                        .insert(reference.clone(), claim);
                }
                if key == "ergonomics" {
                    let revision = item.current_revision.as_mut().unwrap();
                    revision.truth_snapshot_ref = Some("desk".into());
                    revision.support_refs = vec![reference, "height".into()];
                }
                topics.insert(
                    key.to_owned(),
                    SiteTopic {
                        scope: KnowledgeScopeV1 {
                            tenant_id: scope.tenant_id.clone(),
                            site_key: scope.site_key.clone(),
                            topic_key: key.into(),
                        },
                        builder,
                        pages: vec![item],
                    },
                );
            }
            assemble_site_graph(&scope, topics, false)
        };
        let graph = build(false).unwrap();
        for node in graph
            .nodes
            .iter()
            .filter(|n| n.id.kind == GraphNodeKindV1::Knowledge)
        {
            let impact = projection_contracts::graph::analyze_impact(
                &graph,
                &projection_contracts::graph::GraphImpactQueryV1 {
                    changed: node.id.clone(),
                },
                "tenant",
            )
            .unwrap();
            let affected = |path: &projection_contracts::graph::GraphImpactPathV1| {
                path.affected.kind == GraphNodeKindV1::PageRevision
                    && path.affected.key == "ergonomics"
            };
            assert!(!impact.confirmed_in_snapshot.iter().any(affected));
            assert_eq!(
                impact.possible_in_snapshot.iter().any(affected),
                node.origin
                    .artifact_key
                    .starts_with("topic|workshop|materials|")
            );
        }
        assert!(matches!(build(true), Err(Failure::ReceiptInvalid)));
    }

    #[test]
    fn site_graph_preserves_cross_topic_links_and_shared_resources() {
        let scope = SiteGraphScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
        };
        let build = |target_delivery: &str| {
            let mut source = page("source");
            let mut target = page("target");
            let mut published = publication(
                &source,
                vec![PublishedTarget {
                    page_node_key: "target".into(),
                    revision_id: "target-r1".into(),
                }],
            );
            published.inline_style_hashes.push("a".repeat(64));
            source.published = Some(published);
            source.planned_targets.push("target".into());
            target.parent_key = Some("source".into());
            let mut published = publication(&target, Vec::new());
            published.inline_style_hashes.push("a".repeat(64));
            published.delivery_key = target_delivery.into();
            target.published = Some(published);
            let topics = [("visa", source), ("documents", target)]
                .into_iter()
                .map(|(key, page)| {
                    let topic = KnowledgeScopeV1 {
                        tenant_id: scope.tenant_id.clone(),
                        site_key: scope.site_key.clone(),
                        topic_key: key.into(),
                    };
                    let mut builder = HistoryGraph::new(format!("topic|travel|{key}"));
                    builder
                        .add_node(
                            GraphNodeKindV1::Knowledge,
                            "same-local-claim".into(),
                            "1".into(),
                            "verified_knowledge",
                            digest(&key).unwrap(),
                        )
                        .unwrap();
                    (
                        key.into(),
                        SiteTopic {
                            scope: topic,
                            builder,
                            pages: vec![page],
                        },
                    )
                })
                .collect();
            assemble_site_graph(&scope, topics, false)
        };
        let graph = build(&"a".repeat(64)).unwrap();
        assert_eq!(graph, build(&"a".repeat(64)).unwrap());
        assert_eq!(graph.projection.corpus, GraphCorpusV1::SiteRevision);
        assert_eq!(
            graph
                .nodes
                .iter()
                .filter(|node| node.id.kind == GraphNodeKindV1::Knowledge)
                .count(),
            2
        );
        assert_eq!(
            graph
                .nodes
                .iter()
                .filter(|node| node.id.kind == GraphNodeKindV1::Design)
                .count(),
            1
        );
        assert_eq!(
            graph
                .edges
                .iter()
                .filter(|edge| edge.to.kind == GraphNodeKindV1::Design)
                .count(),
            2
        );
        assert!(graph.edges.iter().any(|edge| {
            edge.from.key == "source"
                && edge.to.key == "target"
                && edge.relation == GraphRelationV1::LinksTo
                && edge.evidence == GraphEvidenceV1::Confirmed
                && edge.from.revision == "source-r1"
                && edge.to.revision == "target-r1"
        }));
        assert!(graph.edges.iter().any(|edge| {
            edge.from.key == "target"
                && edge.to.key == "source"
                && edge.relation == GraphRelationV1::RelatedTo
        }));
        assert!(build(&"f".repeat(64)).is_err());
    }

    #[test]
    fn inventory_preserves_cms_identity_and_never_promotes_planned_links() {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "travel".into(),
            topic_key: "visa".into(),
        };
        let mut source = page("source");
        source.planned_targets.push("target".into());
        let target = page("target");
        let graph = inventory_snapshot(
            "topic|travel|visa".into(),
            &scope,
            vec![source.clone(), target.clone()],
        )
        .unwrap();
        assert_eq!(
            graph.projection.corpus,
            GraphCorpusV1::TopicPageInventory {
                topic_key: "visa".into(),
            }
        );
        assert_eq!(
            graph
                .nodes
                .iter()
                .filter(|node| node.id.kind == GraphNodeKindV1::PageRevision)
                .count(),
            2
        );
        assert!(graph.edges.iter().any(|edge| {
            edge.relation == GraphRelationV1::LinksTo && edge.evidence == GraphEvidenceV1::Candidate
        }));
        assert!(!graph.edges.iter().any(|edge| {
            edge.relation == GraphRelationV1::LinksTo && edge.evidence == GraphEvidenceV1::Confirmed
        }));
        assert_eq!(
            graph,
            inventory_snapshot("topic|travel|visa".into(), &scope, vec![target, source]).unwrap()
        );
    }
}
