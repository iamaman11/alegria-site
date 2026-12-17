//! Site-wide revision-bound graph artifacts, independent of Neo4j and PostgreSQL.
//! A structurally valid snapshot is not an authoritative attestation. The
//! projection owner must check its manifest against the authoritative revision.
pub mod stage4;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use operation_protocol::{owner_content_hash, Operation, OperationContract, DAG_MAX_RESULT_BYTES};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphFailureV1 {
    #[error("graph.invalid_scope")]
    InvalidScope,
    #[error("graph.invalid_identity")]
    InvalidIdentity,
    #[error("graph.invalid_snapshot")]
    InvalidSnapshot,
    #[error("graph.invalid_query")]
    InvalidQuery,
    #[error("graph.result_too_large")]
    ResultTooLarge,
    #[error("graph.projection_unavailable")]
    ProjectionUnavailable,
    #[error("graph.projection_stale")]
    ProjectionStale,
    #[error("graph.projection_incomplete")]
    ProjectionIncomplete,
    #[error("graph.admission_denied")]
    AdmissionDenied,
    #[error("graph.history_unverified")]
    HistoryUnverified,
    #[error("graph.wire_invalid")]
    WireInvalid,
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for GraphFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidScope => "graph.invalid_scope",
            Self::InvalidIdentity => "graph.invalid_identity",
            Self::InvalidSnapshot => "graph.invalid_snapshot",
            Self::InvalidQuery => "graph.invalid_query",
            Self::ResultTooLarge => "graph.result_too_large",
            Self::ProjectionUnavailable => "graph.projection_unavailable",
            Self::ProjectionStale => "graph.projection_stale",
            Self::ProjectionIncomplete => "graph.projection_incomplete",
            Self::AdmissionDenied => "graph.admission_denied",
            Self::HistoryUnverified => "graph.history_unverified",
            Self::WireInvalid => "graph.wire_invalid",
        }
    }
}

impl operation_protocol::OwnerFailureSchema for GraphFailureV1 {
    const SCHEMA_ID: &'static str = "graph.failure";
    const SCHEMA_REVISION: u32 = 1;
}

fn valid_key(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn scope_key_valid(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn digest_valid(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteGraphScopeV1 {
    pub tenant_id: String,
    pub site_key: String,
}

impl SiteGraphScopeV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        if self.tenant_id != tenant
            || !valid_key(&self.tenant_id, 128)
            || !scope_key_valid(&self.site_key)
        {
            return Err(GraphFailureV1::InvalidScope);
        }
        Ok(())
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum GraphNodeKindV1 {
    Topic,
    Entity,
    Concept,
    Source,
    SourceRevision,
    Knowledge,
    SourceFragment,
    SourcePolicyRevision,
    KnowledgeRevocation,
    ExpertDecision,
    KnowledgeCandidate,
    /// Saved CMS reference identities, not verified knowledge or source bytes.
    EditorialSnapshotReference,
    EditorialSupportReference,
    /// Exact saved support payload, distinct from the verified knowledge ledger.
    EditorialSupportEvidence,
    Query,
    QueryGroup,
    Page,
    PageRevision,
    Template,
    Design,
    Media,
    Locale,
    Route,
    Block,
    DependencySchema,
    Market,
    Lifecycle,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNodeIdV1 {
    pub kind: GraphNodeKindV1,
    pub key: String,
    /// Exact revision identity, not a mutable "latest" alias.
    pub revision: String,
}

impl GraphNodeKindV1 {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Topic => "topic",
            Self::Entity => "entity",
            Self::Concept => "concept",
            Self::Source => "source",
            Self::SourceRevision => "source_revision",
            Self::Knowledge => "knowledge",
            Self::SourceFragment => "source_fragment",
            Self::SourcePolicyRevision => "source_policy_revision",
            Self::KnowledgeRevocation => "knowledge_revocation",
            Self::ExpertDecision => "expert_decision",
            Self::KnowledgeCandidate => "knowledge_candidate",
            Self::EditorialSnapshotReference => "editorial_snapshot_reference",
            Self::EditorialSupportReference => "editorial_support_reference",
            Self::EditorialSupportEvidence => "editorial_support_evidence",
            Self::Query => "query",
            Self::QueryGroup => "query_group",
            Self::Page => "page",
            Self::PageRevision => "page_revision",
            Self::Template => "template",
            Self::Design => "design",
            Self::Media => "media",
            Self::Locale => "locale",
            Self::Route => "route",
            Self::Block => "block",
            Self::DependencySchema => "dependency_schema",
            Self::Market => "market",
            Self::Lifecycle => "lifecycle",
        }
    }

    pub fn from_wire(value: &str) -> Result<Self, GraphFailureV1> {
        match value {
            "topic" => Ok(Self::Topic),
            "entity" => Ok(Self::Entity),
            "concept" => Ok(Self::Concept),
            "source" => Ok(Self::Source),
            "source_revision" => Ok(Self::SourceRevision),
            "knowledge" => Ok(Self::Knowledge),
            "source_fragment" => Ok(Self::SourceFragment),
            "source_policy_revision" => Ok(Self::SourcePolicyRevision),
            "knowledge_revocation" => Ok(Self::KnowledgeRevocation),
            "expert_decision" => Ok(Self::ExpertDecision),
            "knowledge_candidate" => Ok(Self::KnowledgeCandidate),
            "editorial_snapshot_reference" => Ok(Self::EditorialSnapshotReference),
            "editorial_support_reference" => Ok(Self::EditorialSupportReference),
            "editorial_support_evidence" => Ok(Self::EditorialSupportEvidence),
            "query" => Ok(Self::Query),
            "query_group" => Ok(Self::QueryGroup),
            "page" => Ok(Self::Page),
            "page_revision" => Ok(Self::PageRevision),
            "template" => Ok(Self::Template),
            "design" => Ok(Self::Design),
            "media" => Ok(Self::Media),
            "locale" => Ok(Self::Locale),
            "route" => Ok(Self::Route),
            "block" => Ok(Self::Block),
            "dependency_schema" => Ok(Self::DependencySchema),
            "market" => Ok(Self::Market),
            "lifecycle" => Ok(Self::Lifecycle),
            _ => Err(GraphFailureV1::InvalidSnapshot),
        }
    }
}

impl GraphNodeIdV1 {
    pub fn valid(&self) -> bool {
        valid_key(&self.key, 256) && valid_key(&self.revision, 128)
    }
}

/// A typed locator to the authoritative owner's exact business artifact.
/// Content hashes are BLAKE3, using the existing owner protocol.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphOriginV1 {
    pub owner: String,
    pub artifact_key: String,
    pub revision: String,
    pub content_hash: String,
}

impl GraphOriginV1 {
    pub fn valid(&self) -> bool {
        valid_key(&self.owner, 128)
            && valid_key(&self.artifact_key, 256)
            && valid_key(&self.revision, 128)
            && digest_valid(&self.content_hash)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNodeV1 {
    pub id: GraphNodeIdV1,
    pub origin: GraphOriginV1,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum GraphRelationV1 {
    /// Dependency directions are always dependent -> dependency.
    DependsOn,
    DerivedFrom,
    Cites,
    UsesMedia,
    UsesTemplate,
    TranslationOf,
    /// These are relationships, not dependency/approval evidence.
    LinksTo,
    About,
    RelatedTo,
    Revokes,
    Supersedes,
    HasRoute,
    InLocale,
    ReferencesRoute,
    PlannedLink,
    AuthoredLink,
    InMarket,
    HasLifecycle,
}

impl GraphRelationV1 {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DependsOn => "depends_on",
            Self::DerivedFrom => "derived_from",
            Self::Cites => "cites",
            Self::UsesMedia => "uses_media",
            Self::UsesTemplate => "uses_template",
            Self::TranslationOf => "translation_of",
            Self::LinksTo => "links_to",
            Self::About => "about",
            Self::RelatedTo => "related_to",
            Self::Revokes => "revokes",
            Self::Supersedes => "supersedes",
            Self::HasRoute => "has_route",
            Self::InLocale => "in_locale",
            Self::ReferencesRoute => "references_route",
            Self::PlannedLink => "planned_link",
            Self::AuthoredLink => "authored_link",
            Self::InMarket => "in_market",
            Self::HasLifecycle => "has_lifecycle",
        }
    }

    pub fn from_wire(value: &str) -> Result<Self, GraphFailureV1> {
        match value {
            "depends_on" => Ok(Self::DependsOn),
            "derived_from" => Ok(Self::DerivedFrom),
            "cites" => Ok(Self::Cites),
            "uses_media" => Ok(Self::UsesMedia),
            "uses_template" => Ok(Self::UsesTemplate),
            "translation_of" => Ok(Self::TranslationOf),
            "links_to" => Ok(Self::LinksTo),
            "about" => Ok(Self::About),
            "related_to" => Ok(Self::RelatedTo),
            "revokes" => Ok(Self::Revokes),
            "supersedes" => Ok(Self::Supersedes),
            "has_route" => Ok(Self::HasRoute),
            "in_locale" => Ok(Self::InLocale),
            "references_route" => Ok(Self::ReferencesRoute),
            "planned_link" => Ok(Self::PlannedLink),
            "authored_link" => Ok(Self::AuthoredLink),
            "in_market" => Ok(Self::InMarket),
            "has_lifecycle" => Ok(Self::HasLifecycle),
            _ => Err(GraphFailureV1::InvalidSnapshot),
        }
    }
}

impl GraphRelationV1 {
    pub fn is_dependency(self) -> bool {
        matches!(
            self,
            Self::DependsOn
                | Self::DerivedFrom
                | Self::Cites
                | Self::UsesMedia
                | Self::UsesTemplate
                | Self::TranslationOf
        )
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum GraphEvidenceV1 {
    Confirmed,
    Candidate,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphEdgeV1 {
    pub from: GraphNodeIdV1,
    pub to: GraphNodeIdV1,
    pub relation: GraphRelationV1,
    pub evidence: GraphEvidenceV1,
    pub origin: GraphOriginV1,
}

impl GraphEvidenceV1 {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Candidate => "candidate",
        }
    }

    pub fn from_wire(value: &str) -> Result<Self, GraphFailureV1> {
        match value {
            "confirmed" => Ok(Self::Confirmed),
            "candidate" => Ok(Self::Candidate),
            _ => Err(GraphFailureV1::InvalidSnapshot),
        }
    }
}

/// A revision can cover a precisely named subset of a site's durable
/// artifacts. WholeRevision describes this corpus, never implicit site access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphCorpusV1 {
    SiteRevision,
    TopicKnowledgeHistory { topic_key: String },
    TopicPageInventory { topic_key: String },
    TopicGraph { topic_key: String },
}

impl GraphCorpusV1 {
    pub fn physical_key(&self) -> String {
        match self {
            Self::SiteRevision => "site_revision".into(),
            Self::TopicKnowledgeHistory { topic_key } => {
                format!("topic_knowledge_history|{topic_key}")
            }
            Self::TopicPageInventory { topic_key } => format!("topic_page_inventory|{topic_key}"),
            Self::TopicGraph { topic_key } => format!("topic_graph|{topic_key}"),
        }
    }

    fn validate(&self) -> Result<(), GraphFailureV1> {
        if let Self::TopicKnowledgeHistory { topic_key }
        | Self::TopicPageInventory { topic_key }
        | Self::TopicGraph { topic_key } = self
        {
            if !scope_key_valid(topic_key) {
                return Err(GraphFailureV1::InvalidScope);
            }
        }
        Ok(())
    }
}

/// Exact projection manifest. Scope totals describe the immutable revision,
/// not an imposed upper bound on the site or underlying provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionV1 {
    pub scope: SiteGraphScopeV1,
    pub corpus: GraphCorpusV1,
    pub revision: String,
    pub source: GraphOriginV1,
    pub node_count: u64,
    pub edge_count: u64,
    pub content_hash: String,
}

impl GraphRevisionV1 {
    /// Scope and revision only: changed contents cannot create a second
    /// physical version with the same business revision.
    pub fn physical_key(&self) -> Result<String, GraphFailureV1> {
        self.validate(&self.scope.tenant_id)?;
        hash(&(
            "site_graph_revision_v1",
            &self.scope,
            &self.corpus,
            &self.revision,
        ))
    }

    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.scope.validate(tenant)?;
        self.corpus.validate()?;
        if !valid_key(&self.revision, 128)
            || !self.source.valid()
            || !digest_valid(&self.content_hash)
        {
            return Err(GraphFailureV1::InvalidIdentity);
        }
        Ok(())
    }
}

/// Explicit coverage, never silently interpret a bounded neighborhood as a
/// complete site. The owner establishes closure after reading the provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphCoverageV1 {
    WholeRevision,
    /// The projection identifies an immutable PostgreSQL producer receipt.
    /// No graph body travels in this artifact. Only materialize can resolve it.
    StoredRevision,
    BoundedNeighborhood {
        selection: GraphNeighborhoodSelectionV1,
        /// Some eligible neighbors are beyond the requested hop limit.
        depth_boundary: bool,
        /// At least one eligible node or edge did not fit the result budget.
        budget_boundary: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphSnapshotV1 {
    pub projection: GraphRevisionV1,
    pub coverage: GraphCoverageV1,
    /// Canonical increasing node IDs and edge identities.
    pub nodes: Vec<GraphNodeV1>,
    pub edges: Vec<GraphEdgeV1>,
    pub snapshot_hash: String,
}

/// Budget for one transported graph artifact, not for the stored site.
pub const GRAPH_ARTIFACT_BYTES: usize = DAG_MAX_RESULT_BYTES / 4;
/// Separate storage budget. Raw snapshots never use this budget on Temporal.
pub const GRAPH_RECEIPT_BYTES: usize = 768 * 1024 * 1024;
/// Parent receipts include two copies of each byte array as JSON integers.
pub const GRAPH_INLINE_BYTES: usize = DAG_MAX_RESULT_BYTES / 16;

fn wire_len<T: Serialize>(value: &T) -> Result<usize, GraphFailureV1> {
    let bytes = serde_json::to_vec(value).map_err(|_| GraphFailureV1::InvalidSnapshot)?;
    Ok(bytes.len())
}

impl GraphNodeV1 {
    pub fn wire_len(&self) -> Result<usize, GraphFailureV1> {
        wire_len(self)
    }
}

impl GraphEdgeV1 {
    pub fn wire_len(&self) -> Result<usize, GraphFailureV1> {
        wire_len(self)
    }
}

fn hash<T: Serialize>(value: &T) -> Result<String, GraphFailureV1> {
    let bytes = serde_json::to_vec(value).map_err(|_| GraphFailureV1::InvalidSnapshot)?;
    // Bound a transported artifact, not the physical graph or algorithm.
    if bytes.len() > GRAPH_ARTIFACT_BYTES {
        return Err(GraphFailureV1::ResultTooLarge);
    }
    Ok(owner_content_hash(&bytes))
}

/// Stream the exact existing canonical JSON tuple without retaining the
/// whole revision. A single previous identity enforces canonical ordering.
pub struct GraphBodyDigestV1 {
    hasher: blake3::Hasher,
    nodes: u64,
    edges: u64,
    previous_node: Option<GraphNodeIdV1>,
    previous_edge: Option<GraphEdgeV1>,
    in_edges: bool,
}

impl Default for GraphBodyDigestV1 {
    fn default() -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"[[");
        Self {
            hasher,
            nodes: 0,
            edges: 0,
            previous_node: None,
            previous_edge: None,
            in_edges: false,
        }
    }
}

impl GraphBodyDigestV1 {
    pub fn push_node(&mut self, node: &GraphNodeV1) -> Result<(), GraphFailureV1> {
        if self.in_edges
            || !node.id.valid()
            || !node.origin.valid()
            || self.previous_node.as_ref().is_some_and(|id| id >= &node.id)
        {
            return Err(GraphFailureV1::InvalidSnapshot);
        }
        let bytes = serde_json::to_vec(node).map_err(|_| GraphFailureV1::InvalidSnapshot)?;
        if self.nodes != 0 {
            self.hasher.update(b",");
        }
        self.hasher.update(&bytes);
        self.nodes += 1;
        self.previous_node = Some(node.id.clone());
        Ok(())
    }

    fn begin_edges(&mut self) {
        if !self.in_edges {
            self.hasher.update(b"],[");
            self.in_edges = true;
        }
    }

    pub fn push_edge(&mut self, edge: &GraphEdgeV1) -> Result<(), GraphFailureV1> {
        if !edge.from.valid()
            || !edge.to.valid()
            || edge.from == edge.to
            || !edge.origin.valid()
            || self.previous_edge.as_ref().is_some_and(|last| last >= edge)
        {
            return Err(GraphFailureV1::InvalidSnapshot);
        }
        let bytes = serde_json::to_vec(edge).map_err(|_| GraphFailureV1::InvalidSnapshot)?;
        self.begin_edges();
        if self.edges != 0 {
            self.hasher.update(b",");
        }
        self.hasher.update(&bytes);
        self.edges += 1;
        self.previous_edge = Some(edge.clone());
        Ok(())
    }

    pub fn finish(mut self) -> (String, u64, u64) {
        self.begin_edges();
        self.hasher.update(b"]]");
        (
            self.hasher.finalize().to_hex().to_string(),
            self.nodes,
            self.edges,
        )
    }
}

impl GraphSnapshotV1 {
    pub fn body_hash(
        nodes: &[GraphNodeV1],
        edges: &[GraphEdgeV1],
    ) -> Result<String, GraphFailureV1> {
        let mut digest = GraphBodyDigestV1::default();
        for node in nodes {
            digest.push_node(node)?;
        }
        for edge in edges {
            digest.push_edge(edge)?;
        }
        Ok(digest.finish().0)
    }

    fn digest(&self) -> Result<String, GraphFailureV1> {
        let body = (&self.projection, &self.coverage, &self.nodes, &self.edges);
        if self.coverage != GraphCoverageV1::WholeRevision {
            return hash(&body);
        }
        let mut hasher = blake3::Hasher::new();
        serde_json::to_writer(&mut hasher, &body).map_err(|_| GraphFailureV1::InvalidSnapshot)?;
        Ok(hasher.finalize().to_hex().to_string())
    }

    /// Call only after persisting and validating the complete immutable receipt.
    pub fn stored_reference(&self, tenant: &str) -> Result<Self, GraphFailureV1> {
        if self.coverage != GraphCoverageV1::WholeRevision {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        Self {
            projection: self.projection.clone(),
            coverage: GraphCoverageV1::StoredRevision,
            nodes: Vec::new(),
            edges: Vec::new(),
            snapshot_hash: String::new(),
        }
        .seal(tenant)
    }

    /// Validate a typed receipt decoded at the existing owner wire boundary.
    pub fn resolve_receipt(&self, full: Self, tenant: &str) -> Result<Self, GraphFailureV1> {
        self.validate(tenant)?;
        if self.coverage != GraphCoverageV1::StoredRevision {
            return Err(GraphFailureV1::InvalidSnapshot);
        }
        if full.coverage != GraphCoverageV1::WholeRevision || full.projection != self.projection {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        full.validate(tenant)?;
        Ok(full)
    }

    pub fn seal(mut self, tenant: &str) -> Result<Self, GraphFailureV1> {
        self.snapshot_hash = self.digest()?;
        self.validate(tenant)?;
        Ok(self)
    }

    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        use GraphFailureV1 as Failure;
        self.projection.validate(tenant)?;
        if self.coverage == GraphCoverageV1::StoredRevision
            && !(self.nodes.is_empty() && self.edges.is_empty())
        {
            return Err(Failure::InvalidSnapshot);
        }
        if self.nodes.len() as u64 > self.projection.node_count
            || self.edges.len() as u64 > self.projection.edge_count
            || self.nodes.windows(2).any(|p| p[0].id >= p[1].id)
            || self.edges.windows(2).any(|p| p[0] >= p[1])
            || self
                .nodes
                .iter()
                .any(|n| !n.id.valid() || !n.origin.valid())
        {
            return Err(Failure::InvalidSnapshot);
        }
        let nodes: BTreeSet<_> = self.nodes.iter().map(|n| &n.id).collect();
        if self.edges.iter().any(|e| {
            e.from == e.to
                || !nodes.contains(&e.from)
                || !nodes.contains(&e.to)
                || !e.origin.valid()
        }) {
            return Err(Failure::InvalidSnapshot);
        }
        if self.coverage == GraphCoverageV1::WholeRevision
            && (self.nodes.len() as u64 != self.projection.node_count
                || self.edges.len() as u64 != self.projection.edge_count
                || Self::body_hash(&self.nodes, &self.edges)? != self.projection.content_hash)
        {
            return Err(Failure::ProjectionIncomplete);
        }
        if let GraphCoverageV1::BoundedNeighborhood { selection, .. } = &self.coverage {
            selection.validate()?;
            if !nodes.contains(&selection.root)
                || self.nodes.len() > usize::from(selection.max_nodes)
                || self.edges.len() > usize::from(selection.max_edges)
                || self
                    .edges
                    .iter()
                    .any(|e| !selection.relations.contains(&e.relation))
            {
                return Err(Failure::InvalidSnapshot);
            }
        }
        if self.digest()? != self.snapshot_hash {
            return Err(Failure::InvalidSnapshot);
        }
        Ok(())
    }
}

/// G02: an explicitly addressed graph revision and bounded exploration.
/// A caller never supplies Neo4j IDs, labels, Cypher or a physical graph name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphDirectionV1 {
    Incoming,
    Outgoing,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNeighborhoodQueryV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphNeighborhoodSelectionV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNeighborhoodSelectionV1 {
    pub root: GraphNodeIdV1,
    pub direction: GraphDirectionV1,
    pub relations: BTreeSet<GraphRelationV1>,
    pub max_hops: u8,
    pub max_nodes: u16,
    pub max_edges: u16,
}

impl GraphNeighborhoodQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.projection.validate(tenant)?;
        self.selection.validate()
    }
}

impl GraphNeighborhoodSelectionV1 {
    pub fn validate(&self) -> Result<(), GraphFailureV1> {
        if !self.root.valid()
            || self.relations.is_empty()
            || !(1..=16).contains(&self.max_hops)
            || self.max_nodes == 0
            || self.max_edges == 0
        {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

/// Exact bounded extraction from an already verified full revision. This
/// is also the deterministic oracle for the native provider's traversal.
/// A partial input cannot establish that the requested neighborhood is
/// complete. No graph-engine or provider call is made here.
pub fn select_neighborhood(
    full: &GraphSnapshotV1,
    request: &GraphNeighborhoodQueryV1,
    tenant: &str,
) -> Result<GraphSnapshotV1, GraphFailureV1> {
    use GraphDirectionV1::{Both, Incoming, Outgoing};
    use GraphFailureV1 as Failure;
    request.validate(tenant)?;
    full.validate(tenant)?;
    if full.projection != request.projection || full.coverage != GraphCoverageV1::WholeRevision {
        return Err(Failure::ProjectionIncomplete);
    }
    let selection = &request.selection;
    let nodes: BTreeMap<_, _> = full.nodes.iter().map(|n| (&n.id, n)).collect();
    if !nodes.contains_key(&selection.root) {
        return Err(Failure::InvalidQuery);
    }
    let mut adjacency = BTreeMap::<&GraphNodeIdV1, Vec<(usize, &GraphNodeIdV1)>>::new();
    for (ordinal, edge) in full.edges.iter().enumerate() {
        if selection.relations.contains(&edge.relation) {
            if matches!(selection.direction, Outgoing | Both) {
                adjacency
                    .entry(&edge.from)
                    .or_default()
                    .push((ordinal, &edge.to));
            }
            if matches!(selection.direction, Incoming | Both) {
                adjacency
                    .entry(&edge.to)
                    .or_default()
                    .push((ordinal, &edge.from));
            }
        }
    }
    let mut included = BTreeMap::from([(&selection.root, 0_u8)]);
    let mut queue = VecDeque::from([&selection.root]);
    let mut selected_edges = BTreeSet::new();
    let mut depth_boundary = false;
    let mut budget_boundary = false;
    while let Some(node) = queue.pop_front() {
        let depth = included[node];
        if let Some(edges) = adjacency.get(node) {
            for &(ordinal, neighbor) in edges {
                if selected_edges.contains(&ordinal) {
                    continue;
                }
                let known = included.contains_key(neighbor);
                if depth == selection.max_hops && !known {
                    depth_boundary = true;
                    continue;
                }
                if selected_edges.len() == usize::from(selection.max_edges)
                    || (!known && included.len() == usize::from(selection.max_nodes))
                {
                    budget_boundary = true;
                    continue;
                }
                if !known {
                    included.insert(neighbor, depth + 1);
                    queue.push_back(neighbor);
                }
                selected_edges.insert(ordinal);
            }
        }
    }
    let selected_nodes = included.keys().map(|id| nodes[*id].clone()).collect();
    let edges = selected_edges
        .into_iter()
        .map(|ordinal| full.edges[ordinal].clone())
        .collect();
    GraphSnapshotV1 {
        projection: full.projection.clone(),
        coverage: GraphCoverageV1::BoundedNeighborhood {
            selection: selection.clone(),
            depth_boundary,
            budget_boundary,
        },
        nodes: selected_nodes,
        edges,
        snapshot_hash: String::new(),
    }
    .seal(tenant)
}

/// Compare two explicitly selected complete snapshots, not the clock.
/// An identical historical pair alone is not proof of present-day freshness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionPairV1 {
    pub baseline: GraphRevisionV1,
    pub observed: GraphRevisionV1,
}

impl GraphRevisionPairV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.baseline.validate(tenant)?;
        self.observed.validate(tenant)?;
        if self.baseline.scope != self.observed.scope
            || self.baseline.corpus != self.observed.corpus
        {
            return Err(GraphFailureV1::InvalidScope);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphNodeChangeV1 {
    pub before: GraphNodeV1,
    pub after: GraphNodeV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionComparisonV1 {
    pub revisions: GraphRevisionPairV1,
    pub identical: bool,
    pub added_nodes: Vec<GraphNodeV1>,
    pub removed_nodes: Vec<GraphNodeV1>,
    pub changed_nodes: Vec<GraphNodeChangeV1>,
    pub added_edges: Vec<GraphEdgeV1>,
    pub removed_edges: Vec<GraphEdgeV1>,
    /// Review recommendations, not an instruction to publish or delete.
    pub page_reviews: Vec<GraphPageReviewV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphComparisonSideV1 {
    Baseline,
    Observed,
}

/// Identifies the exact originating entry in this comparison's delta arrays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphReviewCauseV1 {
    AddedNode { index: usize },
    RemovedNode { index: usize },
    ChangedNode { index: usize },
    AddedEdge { index: usize },
    RemovedEdge { index: usize },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphPageReviewV1 {
    pub side: GraphComparisonSideV1,
    pub page: GraphNodeIdV1,
    pub changed: GraphNodeIdV1,
    pub cause: GraphReviewCauseV1,
    pub evidence: GraphEvidenceV1,
    /// Exact dependency edges, ordered from the change toward the page.
    /// Empty only when the page itself is a change root.
    pub path: Vec<GraphEdgeV1>,
}

#[derive(Clone)]
struct ReviewSeed {
    root: GraphNodeIdV1,
    cause: GraphReviewCauseV1,
    evidence: GraphEvidenceV1,
}

fn is_page(id: &GraphNodeIdV1) -> bool {
    matches!(
        id.kind,
        GraphNodeKindV1::Page | GraphNodeKindV1::PageRevision
    )
}

fn review_seeds(delta: &GraphRevisionComparisonV1, side: GraphComparisonSideV1) -> Vec<ReviewSeed> {
    use GraphComparisonSideV1::{Baseline, Observed};
    use GraphReviewCauseV1::{AddedEdge, AddedNode, ChangedNode, RemovedEdge, RemovedNode};
    let mut seeds = Vec::new();
    let (nodes, edges) = match side {
        Baseline => (&delta.removed_nodes, &delta.removed_edges),
        Observed => (&delta.added_nodes, &delta.added_edges),
    };
    for (index, node) in nodes.iter().enumerate() {
        seeds.push(ReviewSeed {
            root: node.id.clone(),
            cause: match side {
                Baseline => RemovedNode { index },
                Observed => AddedNode { index },
            },
            evidence: GraphEvidenceV1::Confirmed,
        });
    }
    for (index, change) in delta.changed_nodes.iter().enumerate() {
        seeds.push(ReviewSeed {
            root: change.before.id.clone(),
            cause: ChangedNode { index },
            evidence: GraphEvidenceV1::Confirmed,
        });
    }
    for (index, edge) in edges.iter().enumerate() {
        if edge.relation.is_dependency() || is_page(&edge.from) {
            seeds.push(ReviewSeed {
                root: edge.from.clone(),
                cause: match side {
                    Baseline => RemovedEdge { index },
                    Observed => AddedEdge { index },
                },
                evidence: edge.evidence,
            });
        }
    }
    // A revocation/replacement points to the exact affected historical
    // version. Its dependents must be considered even if the old node was
    // retained unchanged in both graphs.
    for (index, edge) in delta.added_edges.iter().enumerate() {
        if matches!(
            edge.relation,
            GraphRelationV1::Revokes | GraphRelationV1::Supersedes
        ) {
            seeds.push(ReviewSeed {
                root: edge.to.clone(),
                cause: AddedEdge { index },
                evidence: edge.evidence,
            });
        }
    }
    seeds
}

/// Deterministic multi-source traversal. Store one predecessor per node
/// rather than enumerating all dependency paths or revisiting every root.
fn review_traces(
    snapshot: &GraphSnapshotV1,
    seeds: &[ReviewSeed],
    confirmed_only: bool,
) -> BTreeMap<GraphNodeIdV1, (usize, Option<usize>)> {
    let mut incoming = BTreeMap::<&GraphNodeIdV1, Vec<(usize, &GraphNodeIdV1)>>::new();
    for (ordinal, edge) in snapshot.edges.iter().enumerate() {
        if edge.relation.is_dependency()
            && (!confirmed_only || edge.evidence == GraphEvidenceV1::Confirmed)
        {
            incoming
                .entry(&edge.to)
                .or_default()
                .push((ordinal, &edge.from));
        }
    }
    let mut seen = BTreeMap::new();
    let mut queue = VecDeque::new();
    for (index, seed) in seeds.iter().enumerate() {
        if (confirmed_only && seed.evidence != GraphEvidenceV1::Confirmed)
            || snapshot
                .nodes
                .binary_search_by(|node| node.id.cmp(&seed.root))
                .is_err()
        {
            continue;
        }
        if let std::collections::btree_map::Entry::Vacant(entry) = seen.entry(seed.root.clone()) {
            entry.insert((index, None));
            queue.push_back(seed.root.clone());
        }
    }
    while let Some(node) = queue.pop_front() {
        let seed_index = seen[&node].0;
        if let Some(edges) = incoming.get(&node) {
            for &(ordinal, dependent) in edges {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    seen.entry(dependent.clone())
                {
                    entry.insert((seed_index, Some(ordinal)));
                    queue.push_back(dependent.clone());
                }
            }
        }
    }
    seen
}

fn page_reviews(
    baseline: &GraphSnapshotV1,
    observed: &GraphSnapshotV1,
    delta: &GraphRevisionComparisonV1,
) -> Result<Vec<GraphPageReviewV1>, GraphFailureV1> {
    let mut reviews = Vec::new();
    let mut bytes = wire_len(delta)?;
    for (side, snapshot) in [
        (GraphComparisonSideV1::Baseline, baseline),
        (GraphComparisonSideV1::Observed, observed),
    ] {
        let seeds = review_seeds(delta, side);
        let confirmed = review_traces(snapshot, &seeds, true);
        let all = review_traces(snapshot, &seeds, false);
        for node in snapshot.nodes.iter().filter(|node| is_page(&node.id)) {
            let (traces, evidence) = if confirmed.contains_key(&node.id) {
                (&confirmed, GraphEvidenceV1::Confirmed)
            } else if all.contains_key(&node.id) {
                (&all, GraphEvidenceV1::Candidate)
            } else {
                continue;
            };
            let seed = &seeds[traces[&node.id].0];
            let mut cursor = &node.id;
            let mut path = Vec::new();
            while let Some(ordinal) = traces[cursor].1 {
                let edge = &snapshot.edges[ordinal];
                path.push(edge.clone());
                cursor = &edge.to;
            }
            path.reverse();
            let review = GraphPageReviewV1 {
                side,
                page: node.id.clone(),
                changed: seed.root.clone(),
                cause: seed.cause,
                evidence,
                path,
            };
            bytes = bytes.saturating_add(wire_len(&review)?);
            if bytes > GRAPH_ARTIFACT_BYTES {
                return Err(GraphFailureV1::ResultTooLarge);
            }
            reviews.push(review);
        }
    }
    Ok(reviews)
}

pub fn compare_graph_revisions(
    baseline: &GraphSnapshotV1,
    observed: &GraphSnapshotV1,
    tenant: &str,
) -> Result<GraphRevisionComparisonV1, GraphFailureV1> {
    let revisions = GraphRevisionPairV1 {
        baseline: baseline.projection.clone(),
        observed: observed.projection.clone(),
    };
    revisions.validate(tenant)?;
    baseline.validate(tenant)?;
    observed.validate(tenant)?;
    if baseline.coverage != GraphCoverageV1::WholeRevision
        || observed.coverage != GraphCoverageV1::WholeRevision
    {
        return Err(GraphFailureV1::ProjectionIncomplete);
    }
    let before: BTreeMap<_, _> = baseline.nodes.iter().map(|n| (&n.id, n)).collect();
    let after: BTreeMap<_, _> = observed.nodes.iter().map(|n| (&n.id, n)).collect();
    let before_edges: BTreeSet<_> = baseline.edges.iter().collect();
    let after_edges: BTreeSet<_> = observed.edges.iter().collect();
    let mut result = GraphRevisionComparisonV1 {
        identical: baseline == observed,
        revisions,
        added_nodes: observed
            .nodes
            .iter()
            .filter(|node| !before.contains_key(&node.id))
            .cloned()
            .collect(),
        removed_nodes: baseline
            .nodes
            .iter()
            .filter(|node| !after.contains_key(&node.id))
            .cloned()
            .collect(),
        changed_nodes: observed
            .nodes
            .iter()
            .filter_map(|node| {
                let previous = before.get(&node.id)?;
                (*previous != node).then(|| GraphNodeChangeV1 {
                    before: (**previous).clone(),
                    after: node.clone(),
                })
            })
            .collect(),
        added_edges: after_edges
            .difference(&before_edges)
            .map(|edge| (**edge).clone())
            .collect(),
        removed_edges: before_edges
            .difference(&after_edges)
            .map(|edge| (**edge).clone())
            .collect(),
        page_reviews: Vec::new(),
    };
    result.page_reviews = page_reviews(baseline, observed, &result)?;
    if wire_len(&result)? > GRAPH_ARTIFACT_BYTES {
        return Err(GraphFailureV1::ResultTooLarge);
    }
    Ok(result)
}

/// G06 is pure: it reports what the supplied snapshot proves and never
/// promotes candidate paths to confirmed dependencies. It cannot grant
/// publishing rights or establish freshness on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphImpactQueryV1 {
    pub changed: GraphNodeIdV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphImpactPathV1 {
    pub affected: GraphNodeIdV1,
    /// Ordered edge indices in the exact snapshot, from the change outward.
    pub edge_ordinals: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphImpactV1 {
    pub projection: GraphRevisionV1,
    pub snapshot_hash: String,
    pub changed: GraphNodeIdV1,
    pub coverage: GraphCoverageV1,
    pub confirmed_in_snapshot: Vec<GraphImpactPathV1>,
    pub possible_in_snapshot: Vec<GraphImpactPathV1>,
}

pub fn analyze_impact(
    snapshot: &GraphSnapshotV1,
    query: &GraphImpactQueryV1,
    tenant: &str,
) -> Result<GraphImpactV1, GraphFailureV1> {
    snapshot.validate(tenant)?;
    if !snapshot.nodes.iter().any(|n| n.id == query.changed) {
        return Err(GraphFailureV1::InvalidQuery);
    }
    let confirmed = dependency_paths(snapshot, &query.changed, true);
    let all = dependency_paths(snapshot, &query.changed, false);
    let possible = all
        .into_iter()
        .filter(|(id, _)| !confirmed.contains_key(id))
        .map(|(affected, edge_ordinals)| GraphImpactPathV1 {
            affected,
            edge_ordinals,
        })
        .collect();
    let result = GraphImpactV1 {
        projection: snapshot.projection.clone(),
        snapshot_hash: snapshot.snapshot_hash.clone(),
        changed: query.changed.clone(),
        coverage: snapshot.coverage.clone(),
        confirmed_in_snapshot: confirmed
            .into_iter()
            .map(|(affected, edge_ordinals)| GraphImpactPathV1 {
                affected,
                edge_ordinals,
            })
            .collect(),
        possible_in_snapshot: possible,
    };
    hash(&result)?;
    Ok(result)
}

fn dependency_paths(
    snapshot: &GraphSnapshotV1,
    changed: &GraphNodeIdV1,
    confirmed_only: bool,
) -> BTreeMap<GraphNodeIdV1, Vec<usize>> {
    let mut incoming = BTreeMap::<&GraphNodeIdV1, Vec<(usize, &GraphNodeIdV1)>>::new();
    for (ordinal, edge) in snapshot.edges.iter().enumerate() {
        if edge.relation.is_dependency()
            && (!confirmed_only || edge.evidence == GraphEvidenceV1::Confirmed)
        {
            incoming
                .entry(&edge.to)
                .or_default()
                .push((ordinal, &edge.from));
        }
    }
    let mut seen = BTreeMap::from([(changed.clone(), Vec::<usize>::new())]);
    let mut queue = VecDeque::from([changed.clone()]);
    while let Some(node) = queue.pop_front() {
        if let Some(edges) = incoming.get(&node) {
            for &(ordinal, dependent) in edges {
                if !seen.contains_key(dependent) {
                    let mut path = seen[&node].clone();
                    path.push(ordinal);
                    seen.insert(dependent.clone(), path);
                    queue.push_back(dependent.clone());
                }
            }
        }
    }
    seen.remove(changed);
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_graph_diagnostics_round_trip() {
        use operation_protocol::owner_failure_diagnostic::{
            OwnerFailureDiagnosticV1, PublicOwnerFailure,
        };
        for failure in [
            GraphFailureV1::InvalidScope,
            GraphFailureV1::InvalidIdentity,
            GraphFailureV1::InvalidSnapshot,
            GraphFailureV1::InvalidQuery,
            GraphFailureV1::ResultTooLarge,
            GraphFailureV1::ProjectionUnavailable,
            GraphFailureV1::ProjectionStale,
            GraphFailureV1::ProjectionIncomplete,
            GraphFailureV1::AdmissionDenied,
            GraphFailureV1::HistoryUnverified,
            GraphFailureV1::WireInvalid,
        ] {
            let diagnostic =
                OwnerFailureDiagnosticV1::from_temporal_message(&failure.temporal_message())
                    .unwrap();
            assert_eq!(diagnostic.code, failure.to_string());
            assert_eq!(diagnostic.item_index, None);
        }
    }

    fn node(kind: GraphNodeKindV1, key: &str) -> GraphNodeV1 {
        GraphNodeV1 {
            id: GraphNodeIdV1 {
                kind,
                key: key.into(),
                revision: "r1".into(),
            },
            origin: GraphOriginV1 {
                owner: "postgres_store".into(),
                artifact_key: key.into(),
                revision: "r1".into(),
                content_hash: "a".repeat(64),
            },
        }
    }

    fn edge(
        from: &GraphNodeV1,
        to: &GraphNodeV1,
        relation: GraphRelationV1,
        evidence: GraphEvidenceV1,
    ) -> GraphEdgeV1 {
        GraphEdgeV1 {
            from: from.id.clone(),
            to: to.id.clone(),
            relation,
            evidence,
            origin: from.origin.clone(),
        }
    }

    #[test]
    fn stored_graph_requires_exact_complete_receipt_and_tenant() {
        let (full, _) = fixture();
        let mut handle = full.stored_reference("tenant").unwrap();
        assert_eq!(
            handle.resolve_receipt(full.clone(), "tenant").unwrap(),
            full
        );
        assert!(handle.resolve_receipt(full.clone(), "other").is_err());
        assert!(handle.resolve_receipt(handle.clone(), "tenant").is_err());
        let mut changed = full.clone();
        changed.edges.pop();
        assert!(handle.resolve_receipt(changed, "tenant").is_err());
        handle.nodes.push(full.nodes[0].clone());
        assert!(handle.seal("tenant").is_err());
    }

    #[test]
    fn pagerank_allows_large_catalog_with_topic_but_remains_bounded() {
        let mut query = GraphPageRankQueryV1 {
            projection: fixture().0.projection,
            selection: GraphPageRankSelectionV1 {
                relations: BTreeSet::from([GraphRelationV1::About]),
                include_candidates: false,
                top_k: 20,
                damping_millis: 850,
                max_iterations: 20,
            },
        };
        query.projection.node_count = 100_001;
        query.projection.edge_count = 199_999;
        query.validate("tenant").unwrap();
        query.projection.edge_count = GRAPH_PAGERANK_MAX_EDGES + 1;
        assert_eq!(
            query.validate("tenant"),
            Err(GraphFailureV1::ResultTooLarge)
        );
        query.projection.edge_count = 1;
        query.projection.node_count = GRAPH_PAGERANK_MAX_NODES + 1;
        assert_eq!(
            query.validate("tenant"),
            Err(GraphFailureV1::ResultTooLarge)
        );
    }

    fn fixture() -> (GraphSnapshotV1, GraphImpactQueryV1) {
        use GraphEvidenceV1::{Candidate, Confirmed};
        use GraphNodeKindV1::{Knowledge, PageRevision, SourceRevision};
        use GraphRelationV1::{Cites, DependsOn, RelatedTo};
        let source = node(SourceRevision, "visa-rule");
        let fact = node(Knowledge, "entry-rule");
        let page = node(PageRevision, "visa-guide");
        let translation = node(PageRevision, "guide-pl");
        let related = node(PageRevision, "other-page");
        let inferred = node(PageRevision, "unconfirmed");
        let mut edges = vec![
            edge(&fact, &source, Cites, Confirmed),
            edge(&page, &fact, DependsOn, Confirmed),
            edge(&translation, &page, DependsOn, Confirmed),
            edge(&fact, &translation, DependsOn, Confirmed),
            edge(&inferred, &source, DependsOn, Candidate),
            edge(&related, &source, RelatedTo, Confirmed),
        ];
        edges.sort();
        let query = GraphImpactQueryV1 {
            changed: source.id.clone(),
        };
        let mut nodes = vec![source, fact, page, translation, related, inferred];
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let snapshot = GraphSnapshotV1 {
            projection: GraphRevisionV1 {
                scope: SiteGraphScopeV1 {
                    tenant_id: "tenant".into(),
                    site_key: "travel".into(),
                },
                corpus: GraphCorpusV1::SiteRevision,
                revision: "r1".into(),
                source: nodes[0].origin.clone(),
                node_count: nodes.len() as u64,
                edge_count: edges.len() as u64,
                content_hash: GraphSnapshotV1::body_hash(&nodes, &edges).unwrap(),
            },
            coverage: GraphCoverageV1::WholeRevision,
            nodes,
            edges,
            snapshot_hash: String::new(),
        }
        .seal("tenant")
        .unwrap();
        (snapshot, query)
    }

    #[test]
    fn revision_comparison_preserves_exact_changes_and_rejects_foreign_corpus() {
        let (baseline, _) = fixture();
        let same = compare_graph_revisions(&baseline, &baseline, "tenant").unwrap();
        assert!(same.identical);
        assert!(same.added_nodes.is_empty() && same.removed_edges.is_empty());
        assert!(same.page_reviews.is_empty());

        let mut observed = baseline.clone();
        observed.edges.pop();
        observed.nodes[0].origin.content_hash = "b".repeat(64);
        observed.projection.revision = "r2".into();
        observed.projection.edge_count = observed.edges.len() as u64;
        observed.projection.content_hash =
            GraphSnapshotV1::body_hash(&observed.nodes, &observed.edges).unwrap();
        let observed = observed.seal("tenant").unwrap();
        let delta = compare_graph_revisions(&baseline, &observed, "tenant").unwrap();
        assert!(!delta.identical);
        assert_eq!(delta.changed_nodes.len(), 1);
        assert_eq!(delta.removed_edges.len(), 1);
        assert!(delta.added_nodes.is_empty() && delta.removed_nodes.is_empty());
        assert_eq!(delta.removed_edges[0], *baseline.edges.last().unwrap());

        let mut foreign = observed;
        foreign.projection.scope.site_key = "another-site".into();
        let foreign = foreign.seal("tenant").unwrap();
        assert_eq!(
            compare_graph_revisions(&baseline, &foreign, "tenant"),
            Err(GraphFailureV1::InvalidScope)
        );
    }

    #[test]
    fn revision_comparison_reviews_pages_using_revoked_exact_knowledge() {
        let (mut baseline, _) = fixture();
        let fact = baseline
            .nodes
            .iter()
            .find(|node| node.id.kind == GraphNodeKindV1::Knowledge)
            .unwrap()
            .clone();
        let inferred = baseline
            .nodes
            .iter()
            .find(|node| node.id.key == "unconfirmed")
            .unwrap()
            .clone();
        baseline.edges.push(edge(
            &inferred,
            &fact,
            GraphRelationV1::DependsOn,
            GraphEvidenceV1::Candidate,
        ));
        baseline.edges.sort();
        baseline.projection.edge_count = baseline.edges.len() as u64;
        baseline.projection.content_hash =
            GraphSnapshotV1::body_hash(&baseline.nodes, &baseline.edges).unwrap();
        let baseline = baseline.seal("tenant").unwrap();

        let mut observed = baseline.clone();
        let revoked = node(GraphNodeKindV1::KnowledgeRevocation, "entry-rule-revoked");
        observed.edges.push(edge(
            &revoked,
            &fact,
            GraphRelationV1::Revokes,
            GraphEvidenceV1::Confirmed,
        ));
        observed.nodes.push(revoked);
        observed.nodes.sort_by(|a, b| a.id.cmp(&b.id));
        observed.edges.sort();
        observed.projection.revision = "r2".into();
        observed.projection.node_count = observed.nodes.len() as u64;
        observed.projection.edge_count = observed.edges.len() as u64;
        observed.projection.content_hash =
            GraphSnapshotV1::body_hash(&observed.nodes, &observed.edges).unwrap();
        let observed = observed.seal("tenant").unwrap();

        let delta = compare_graph_revisions(&baseline, &observed, "tenant").unwrap();
        assert_eq!(delta.added_edges.len(), 1);
        assert_eq!(delta.added_nodes.len(), 1);
        for side in [
            GraphComparisonSideV1::Baseline,
            GraphComparisonSideV1::Observed,
        ] {
            let reviews: Vec<_> = delta
                .page_reviews
                .iter()
                .filter(|review| review.side == side)
                .collect();
            let guide = reviews
                .iter()
                .find(|review| review.page.key == "visa-guide")
                .unwrap();
            assert_eq!(guide.evidence, GraphEvidenceV1::Confirmed);
            assert_eq!(guide.changed, fact.id);
            assert_eq!(guide.cause, GraphReviewCauseV1::AddedEdge { index: 0 });
            assert_eq!(guide.path.len(), 1);
            assert_eq!(guide.path[0].to, fact.id);
            assert_eq!(guide.path[0].from, guide.page);
            assert!(reviews.iter().any(|review| {
                review.page.key == "guide-pl"
                    && review.evidence == GraphEvidenceV1::Confirmed
                    && review.path.len() == 2
            }));
            assert!(reviews.iter().any(|review| {
                review.page.key == "unconfirmed" && review.evidence == GraphEvidenceV1::Candidate
            }));
            assert!(!reviews.iter().any(|review| review.page.key == "other-page"));
        }
        assert_eq!(
            delta,
            compare_graph_revisions(&baseline, &observed, "tenant").unwrap()
        );
    }

    #[test]
    fn revision_impact_preserves_paths_and_declares_truncation() {
        let (full, query) = fixture();
        let selection = GraphImpactSelectionV1 {
            changed: query.changed,
            max_hops: 16,
            max_nodes: 100,
            max_edges: 100,
        };
        let request = GraphRevisionImpactQueryV1 {
            projection: full.projection.clone(),
            selection: selection.clone(),
        };
        let snapshot = select_neighborhood(&full, &request.neighborhood(), "tenant").unwrap();
        let result =
            GraphRevisionImpactResultV1::from_snapshot(snapshot, selection, "tenant").unwrap();
        assert!(result.complete_for_dependencies);
        assert_eq!(result.analysis.confirmed_in_snapshot.len(), 3);
        assert_eq!(result.analysis.possible_in_snapshot.len(), 1);
        assert!(result.validate("tenant").is_ok());
        let mut forged = result.clone();
        forged.analysis.confirmed_in_snapshot.clear();
        assert!(forged.validate("tenant").is_err());
        let mut bounded = request;
        bounded.selection.max_hops = 1;
        let snapshot = select_neighborhood(&full, &bounded.neighborhood(), "tenant").unwrap();
        let result =
            GraphRevisionImpactResultV1::from_snapshot(snapshot, bounded.selection, "tenant")
                .unwrap();
        assert!(!result.complete_for_dependencies);
    }

    #[test]
    fn link_candidates_require_complete_site_and_confirmed_shared_evidence() {
        let (mut full, _) = fixture();
        let source = node(GraphNodeKindV1::PageRevision, "link-source");
        let target = node(GraphNodeKindV1::PageRevision, "link-target");
        let linked = node(GraphNodeKindV1::PageRevision, "already-linked");
        let uncertain = node(GraphNodeKindV1::PageRevision, "candidate-only");
        let topic = node(GraphNodeKindV1::Topic, "shared-topic");
        for page in [&source, &target, &linked] {
            full.edges.push(edge(
                page,
                &topic,
                GraphRelationV1::About,
                GraphEvidenceV1::Confirmed,
            ));
        }
        full.edges.push(edge(
            &uncertain,
            &topic,
            GraphRelationV1::About,
            GraphEvidenceV1::Candidate,
        ));
        full.edges.push(edge(
            &source,
            &linked,
            GraphRelationV1::LinksTo,
            GraphEvidenceV1::Confirmed,
        ));
        let selection = GraphLinkCandidateSelectionV1 {
            source: source.id.clone(),
            eligible_targets: [target.id.clone(), linked.id.clone(), uncertain.id.clone()].into(),
            max_candidates: 10,
        };
        let expected_target = target.id.clone();
        let expected_topic = topic.id.clone();
        full.nodes
            .extend([source, target, linked, uncertain, topic]);
        full.nodes.sort_by(|a, b| a.id.cmp(&b.id));
        full.edges.sort();
        full.projection.node_count = full.nodes.len() as u64;
        full.projection.edge_count = full.edges.len() as u64;
        full.projection.content_hash =
            GraphSnapshotV1::body_hash(&full.nodes, &full.edges).unwrap();
        let full = full.seal("tenant").unwrap();
        let result = discover_link_candidates(&full, &selection, "tenant").unwrap();
        assert_eq!(result.snapshot_hash, full.snapshot_hash);
        assert_eq!(result.matching_targets, 1);
        assert!(!result.link_absence_verified);
        assert_eq!(result.candidates[0].target, expected_target);
        assert_eq!(result.candidates[0].shared_neighbors, vec![expected_topic]);
        assert!(discover_link_candidates(&full, &selection, "foreign").is_err());

        let mut inventory = full.clone();
        inventory.projection.corpus = GraphCorpusV1::TopicPageInventory {
            topic_key: "visa".into(),
        };
        let page_source = node(GraphNodeKindV1::Page, &selection.source.key);
        let page_target = node(GraphNodeKindV1::Page, &result.candidates[0].target.key);
        inventory.edges.push(edge(
            &page_source,
            &page_target,
            GraphRelationV1::LinksTo,
            GraphEvidenceV1::Candidate,
        ));
        inventory.nodes.extend([page_source, page_target]);
        inventory.nodes.sort_by(|a, b| a.id.cmp(&b.id));
        inventory.edges.sort();
        inventory.projection.node_count = inventory.nodes.len() as u64;
        inventory.projection.edge_count = inventory.edges.len() as u64;
        inventory.projection.content_hash =
            GraphSnapshotV1::body_hash(&inventory.nodes, &inventory.edges).unwrap();
        let inventory = inventory.seal("tenant").unwrap();
        let candidates = discover_link_candidates(&inventory, &selection, "tenant").unwrap();
        assert!(candidates.candidates.is_empty());
        assert!(!candidates.link_absence_verified);

        let request = GraphNeighborhoodQueryV1 {
            projection: full.projection.clone(),
            selection: GraphNeighborhoodSelectionV1 {
                root: selection.source.clone(),
                direction: GraphDirectionV1::Outgoing,
                relations: [GraphRelationV1::About].into(),
                max_hops: 1,
                max_nodes: 10,
                max_edges: 10,
            },
        };
        let partial = select_neighborhood(&full, &request, "tenant").unwrap();
        assert!(discover_link_candidates(&partial, &selection, "tenant").is_err());
    }

    #[test]
    fn streaming_body_digest_preserves_canonical_identity() {
        let (snapshot, _) = fixture();
        for (nodes, edges) in [
            (snapshot.nodes.as_slice(), snapshot.edges.as_slice()),
            (snapshot.nodes.as_slice(), &[][..]),
            (&[][..], &[][..]),
        ] {
            let original = owner_content_hash(&serde_json::to_vec(&(nodes, edges)).unwrap());
            let mut digest = GraphBodyDigestV1::default();
            for node in nodes {
                digest.push_node(node).unwrap();
            }
            for edge in edges {
                digest.push_edge(edge).unwrap();
            }
            assert_eq!(
                digest.finish(),
                (original, nodes.len() as u64, edges.len() as u64)
            );
        }
        let mut digest = GraphBodyDigestV1::default();
        digest.push_node(&snapshot.nodes[0]).unwrap();
        assert!(digest.push_node(&snapshot.nodes[0]).is_err());
    }

    #[test]
    fn impact_separates_confirmed_and_candidate_paths_even_with_cycles() {
        let (snapshot, query) = fixture();
        let result = analyze_impact(&snapshot, &query, "tenant").unwrap();
        assert_eq!(result.confirmed_in_snapshot.len(), 3);
        assert_eq!(result.possible_in_snapshot.len(), 1);
        assert_eq!(result.possible_in_snapshot[0].affected.key, "unconfirmed");
        let translation = result
            .confirmed_in_snapshot
            .iter()
            .find(|path| path.affected.key == "guide-pl")
            .unwrap();
        assert_eq!(translation.edge_ordinals.len(), 3);
        assert!(translation
            .edge_ordinals
            .iter()
            .all(|&ordinal| { snapshot.edges[ordinal].evidence == GraphEvidenceV1::Confirmed }));
        assert!(analyze_impact(&snapshot, &query, "foreign").is_err());
    }

    #[test]
    fn snapshot_rejects_tamper_missing_nodes_and_false_whole_revision() {
        let (mut snapshot, query) = fixture();
        snapshot.edges.pop();
        assert!(snapshot.validate("tenant").is_err());
        assert_eq!(
            snapshot.clone().seal("tenant"),
            Err(GraphFailureV1::ProjectionIncomplete)
        );
        let original = fixture().0;
        let request = GraphNeighborhoodQueryV1 {
            projection: original.projection.clone(),
            selection: GraphNeighborhoodSelectionV1 {
                root: query.changed.clone(),
                direction: GraphDirectionV1::Incoming,
                relations: BTreeSet::from([GraphRelationV1::Cites, GraphRelationV1::DependsOn]),
                max_hops: 1,
                max_nodes: 10,
                max_edges: 10,
            },
        };
        let partial = select_neighborhood(&original, &request, "tenant").unwrap();
        assert!(matches!(
            partial.coverage,
            GraphCoverageV1::BoundedNeighborhood {
                depth_boundary: true,
                budget_boundary: false,
                ..
            }
        ));
        assert_eq!(partial.nodes.len(), 3);
        assert_eq!(partial.edges.len(), 2);
        let impact = analyze_impact(&partial, &query, "tenant").unwrap();
        assert_eq!(impact.confirmed_in_snapshot.len(), 1);
        assert_eq!(impact.possible_in_snapshot.len(), 1);
        assert_eq!(impact.coverage, partial.coverage);
        assert!(select_neighborhood(&partial, &request, "tenant").is_err());
    }

    #[test]
    fn bounded_traversal_reports_budget_and_keeps_canonical_identity() {
        let (snapshot, query) = fixture();
        let request = GraphNeighborhoodQueryV1 {
            projection: snapshot.projection.clone(),
            selection: GraphNeighborhoodSelectionV1 {
                root: query.changed,
                direction: GraphDirectionV1::Incoming,
                relations: BTreeSet::from([GraphRelationV1::Cites, GraphRelationV1::DependsOn]),
                max_hops: 8,
                max_nodes: 2,
                max_edges: 1,
            },
        };
        let result = select_neighborhood(&snapshot, &request, "tenant").unwrap();
        assert_eq!(result.nodes.len(), 2);
        assert_eq!(result.edges.len(), 1);
        assert!(matches!(
            result.coverage,
            GraphCoverageV1::BoundedNeighborhood {
                budget_boundary: true,
                ..
            }
        ));
        assert_eq!(
            result,
            select_neighborhood(&snapshot, &request, "tenant").unwrap()
        );
    }
}

/// G03: directed, unweighted PageRank on an exact immutable graph revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphPageRankSelectionV1 {
    pub relations: BTreeSet<GraphRelationV1>,
    pub include_candidates: bool,
    pub top_k: u16,
    /// Integer thousandths avoid ambiguous floating-point configuration.
    pub damping_millis: u16,
    pub max_iterations: u16,
}

/// Per-execution safety ceilings. Directed PageRank uses a linear projection
/// and retains only top_k scores. Pairwise/community operations have their
/// own lower ceiling. All algorithms must also pass the GDS memory estimate.
pub const GRAPH_PAGERANK_MAX_NODES: u64 = 256_000;
pub const GRAPH_PAGERANK_MAX_EDGES: u64 = 1_000_000;
pub const GRAPH_ANALYTICS_MAX_NODES: u64 = 10_000;
pub const GRAPH_ANALYTICS_MAX_EDGES: u64 = 100_000;
pub const GRAPH_ANALYTICS_MEMORY_BYTES: u64 = 64 * 1024 * 1024;

impl GraphPageRankSelectionV1 {
    pub fn validate(&self) -> Result<(), GraphFailureV1> {
        if self.relations.is_empty()
            || !(1..=100).contains(&self.top_k)
            || !(1..=999).contains(&self.damping_millis)
            || !(1..=100).contains(&self.max_iterations)
        {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }

    pub fn includes(&self, edge: &GraphEdgeV1) -> bool {
        self.relations.contains(&edge.relation)
            && (self.include_candidates || edge.evidence == GraphEvidenceV1::Confirmed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphPageRankQueryV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphPageRankSelectionV1,
}

impl GraphPageRankQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.projection.validate(tenant)?;
        self.selection.validate()?;
        if self.projection.node_count > GRAPH_PAGERANK_MAX_NODES
            || self.projection.edge_count > GRAPH_PAGERANK_MAX_EDGES
        {
            return Err(GraphFailureV1::ResultTooLarge);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphPageRankNodeV1 {
    pub node: GraphNodeIdV1,
    /// Native unnormalized GDS score, not a probability or Google ranking.
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphPageRankResultV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphPageRankSelectionV1,
    pub gds_version: String,
    pub scored_nodes: u64,
    pub selected_edges: u64,
    /// GDS algorithm estimate; excludes the in-memory projection itself.
    pub estimated_algorithm_bytes_max: u64,
    pub top: Vec<GraphPageRankNodeV1>,
}

impl GraphPageRankResultV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        GraphPageRankQueryV1 {
            projection: self.projection.clone(),
            selection: self.selection.clone(),
        }
        .validate(tenant)?;
        let mut unique = BTreeSet::new();
        if self.gds_version.is_empty()
            || self.scored_nodes != self.projection.node_count
            || self.selected_edges > self.projection.edge_count
            || self.estimated_algorithm_bytes_max > GRAPH_ANALYTICS_MEMORY_BYTES
            || self.top.len() as u64 != self.scored_nodes.min(u64::from(self.selection.top_k))
            || self.top.iter().any(|row| {
                !row.node.valid()
                    || !row.score.is_finite()
                    || row.score < 0.0
                    || !unique.insert(&row.node)
            })
            || self.top.windows(2).any(|p| {
                p[0].score < p[1].score || (p[0].score == p[1].score && p[0].node >= p[1].node)
            })
        {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        Ok(())
    }
}

/// G04: structural partition of a selected undirected revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphCommunityAlgorithmV1 {
    Wcc,
    Louvain,
    Leiden { random_seed: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphCommunitySelectionV1 {
    pub algorithm: GraphCommunityAlgorithmV1,
    pub relations: BTreeSet<GraphRelationV1>,
    pub include_candidates: bool,
}

impl GraphCommunitySelectionV1 {
    pub fn validate(&self) -> Result<(), GraphFailureV1> {
        if self.relations.is_empty() {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphCommunityQueryV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphCommunitySelectionV1,
}

impl GraphCommunityQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.projection.validate(tenant)?;
        self.selection.validate()?;
        if self.projection.node_count > GRAPH_ANALYTICS_MAX_NODES
            || self.projection.edge_count > GRAPH_ANALYTICS_MAX_EDGES
        {
            return Err(GraphFailureV1::ResultTooLarge);
        }
        Ok(())
    }
}

/// The complete partition, ordered by canonical business identities.
/// Native GDS numeric community IDs are deliberately not exposed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphCommunityResultV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphCommunitySelectionV1,
    pub gds_version: String,
    pub selected_edges: u64,
    pub estimated_algorithm_bytes_max: u64,
    pub groups: Vec<Vec<GraphNodeIdV1>>,
}

impl GraphCommunityResultV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        GraphCommunityQueryV1 {
            projection: self.projection.clone(),
            selection: self.selection.clone(),
        }
        .validate(tenant)?;
        let mut unique = BTreeSet::new();
        if self.gds_version.is_empty()
            || self.selected_edges > self.projection.edge_count
            || self.estimated_algorithm_bytes_max > GRAPH_ANALYTICS_MEMORY_BYTES
            || self.groups.windows(2).any(|p| p[0] >= p[1])
            || self.groups.iter().any(|group| {
                group.is_empty()
                    || group.windows(2).any(|p| p[0] >= p[1])
                    || group
                        .iter()
                        .any(|node| !node.valid() || !unique.insert(node))
            })
            || unique.len() as u64 != self.projection.node_count
        {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        if wire_len(self)? > GRAPH_ARTIFACT_BYTES {
            return Err(GraphFailureV1::ResultTooLarge);
        }
        Ok(())
    }
}

/// G05: similarity of outgoing neighbor sets, not of document text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GraphSimilarityMetricV1 {
    Jaccard,
    Overlap,
    Cosine,
}

impl GraphSimilarityMetricV1 {
    pub fn as_gds(self) -> &'static str {
        match self {
            Self::Jaccard => "JACCARD",
            Self::Overlap => "OVERLAP",
            Self::Cosine => "COSINE",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphSimilaritySelectionV1 {
    pub metric: GraphSimilarityMetricV1,
    pub relations: BTreeSet<GraphRelationV1>,
    pub include_candidates: bool,
    pub minimum_degree: u16,
    /// Positive score threshold in thousandths.
    pub cutoff_millis: u16,
    /// Native directed top-K per source, then global top-N.
    pub top_k: u16,
    pub top_n: u16,
}

impl GraphSimilaritySelectionV1 {
    pub fn validate(&self) -> Result<(), GraphFailureV1> {
        if self.relations.is_empty()
            || self.minimum_degree == 0
            || !(1..=1000).contains(&self.cutoff_millis)
            || !(1..=100).contains(&self.top_k)
            || !(1..=1000).contains(&self.top_n)
        {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphSimilarityQueryV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphSimilaritySelectionV1,
}

impl GraphSimilarityQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.projection.validate(tenant)?;
        self.selection.validate()?;
        if self.projection.node_count > GRAPH_ANALYTICS_MAX_NODES
            || self.projection.edge_count > GRAPH_ANALYTICS_MAX_EDGES
        {
            return Err(GraphFailureV1::ResultTooLarge);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphSimilarityPairV1 {
    pub source: GraphNodeIdV1,
    pub target: GraphNodeIdV1,
    pub score: f64,
}

/// A bounded native ranking, not an exhaustive similarity matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphSimilarityResultV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphSimilaritySelectionV1,
    pub gds_version: String,
    pub selected_edges: u64,
    pub estimated_algorithm_bytes_max: u64,
    pub pairs: Vec<GraphSimilarityPairV1>,
}

impl GraphSimilarityResultV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        GraphSimilarityQueryV1 {
            projection: self.projection.clone(),
            selection: self.selection.clone(),
        }
        .validate(tenant)?;
        let mut unique = BTreeSet::new();
        let mut per_source = BTreeMap::<_, usize>::new();
        let cutoff = f64::from(self.selection.cutoff_millis) / 1000.0;
        if self.gds_version.is_empty()
            || self.selected_edges > self.projection.edge_count
            || self.estimated_algorithm_bytes_max > GRAPH_ANALYTICS_MEMORY_BYTES
            || self.pairs.len() > usize::from(self.selection.top_n)
            || self.pairs.iter().any(|pair| {
                let count = per_source.entry(&pair.source).or_default();
                *count += 1;
                !pair.source.valid()
                    || !pair.target.valid()
                    || pair.source == pair.target
                    || !pair.score.is_finite()
                    || !(cutoff..=1.0).contains(&pair.score)
                    || !unique.insert((&pair.source, &pair.target))
                    || *count > usize::from(self.selection.top_k)
            })
            || self.pairs.windows(2).any(|p| {
                p[0].score < p[1].score
                    || (p[0].score == p[1].score
                        && (&p[0].source, &p[0].target) >= (&p[1].source, &p[1].target))
            })
        {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        if wire_len(self)? > GRAPH_ARTIFACT_BYTES {
            return Err(GraphFailureV1::ResultTooLarge);
        }
        Ok(())
    }
}

/// G06: follow every incoming dependency kind, never advisory links.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphImpactSelectionV1 {
    pub changed: GraphNodeIdV1,
    pub max_hops: u8,
    pub max_nodes: u16,
    pub max_edges: u16,
}

impl GraphImpactSelectionV1 {
    pub fn neighborhood(&self) -> GraphNeighborhoodSelectionV1 {
        GraphNeighborhoodSelectionV1 {
            root: self.changed.clone(),
            direction: GraphDirectionV1::Incoming,
            relations: [
                GraphRelationV1::DependsOn,
                GraphRelationV1::DerivedFrom,
                GraphRelationV1::Cites,
                GraphRelationV1::UsesMedia,
                GraphRelationV1::UsesTemplate,
                GraphRelationV1::TranslationOf,
            ]
            .into(),
            max_hops: self.max_hops,
            max_nodes: self.max_nodes,
            max_edges: self.max_edges,
        }
    }

    pub fn validate(&self) -> Result<(), GraphFailureV1> {
        self.neighborhood().validate()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionImpactQueryV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphImpactSelectionV1,
}

impl GraphRevisionImpactQueryV1 {
    pub fn neighborhood(&self) -> GraphNeighborhoodQueryV1 {
        GraphNeighborhoodQueryV1 {
            projection: self.projection.clone(),
            selection: self.selection.neighborhood(),
        }
    }

    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.neighborhood().validate(tenant)
    }
}

/// G06 consumes the exact bounded G02 artifact, rather than issuing a new
/// traversal. Provider/History authority is established by its owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphSnapshotImpactQueryV1 {
    pub snapshot: GraphSnapshotV1,
    pub selection: GraphImpactSelectionV1,
}

/// Self-contained evidence. Ordinals in the analysis refer exclusively
/// to the included snapshot, not Neo4j IDs or a mutable graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphRevisionImpactResultV1 {
    pub selection: GraphImpactSelectionV1,
    pub snapshot: GraphSnapshotV1,
    pub analysis: GraphImpactV1,
    /// Complete incoming dependency closure of this exact corpus, not
    /// proof of current factual eligibility or of the whole site's state.
    pub complete_for_dependencies: bool,
}

impl GraphRevisionImpactResultV1 {
    pub fn from_snapshot(
        snapshot: GraphSnapshotV1,
        selection: GraphImpactSelectionV1,
        tenant: &str,
    ) -> Result<Self, GraphFailureV1> {
        selection.validate()?;
        let complete_for_dependencies = match &snapshot.coverage {
            GraphCoverageV1::BoundedNeighborhood {
                selection: actual,
                depth_boundary,
                budget_boundary,
            } if actual == &selection.neighborhood() => !depth_boundary && !budget_boundary,
            _ => return Err(GraphFailureV1::ProjectionIncomplete),
        };
        let analysis = analyze_impact(
            &snapshot,
            &GraphImpactQueryV1 {
                changed: selection.changed.clone(),
            },
            tenant,
        )?;
        let result = Self {
            selection,
            snapshot,
            analysis,
            complete_for_dependencies,
        };
        if wire_len(&result)? > GRAPH_ARTIFACT_BYTES {
            return Err(GraphFailureV1::ResultTooLarge);
        }
        Ok(result)
    }

    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        if Self::from_snapshot(self.snapshot.clone(), self.selection.clone(), tenant)? != *self {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        Ok(())
    }
}

/// Structural evidence for existing pages, not an editorial link plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphLinkCandidateSelectionV1 {
    pub source: GraphNodeIdV1,
    /// Explicit eligible page revisions selected by the caller/CMS.
    pub eligible_targets: BTreeSet<GraphNodeIdV1>,
    pub max_candidates: u16,
}

impl GraphLinkCandidateSelectionV1 {
    pub fn validate(&self) -> Result<(), GraphFailureV1> {
        if self.source.kind != GraphNodeKindV1::PageRevision
            || !self.source.valid()
            || self.eligible_targets.is_empty()
            || self.eligible_targets.len() > 256
            || !(1..=100).contains(&self.max_candidates)
            || self.eligible_targets.iter().any(|target| {
                target.kind != GraphNodeKindV1::PageRevision
                    || !target.valid()
                    || target.key == self.source.key
            })
        {
            return Err(GraphFailureV1::InvalidQuery);
        }
        let keys: BTreeSet<_> = self.eligible_targets.iter().map(|n| &n.key).collect();
        if keys.len() != self.eligible_targets.len() {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphLinkCandidateQueryV1 {
    pub projection: GraphRevisionV1,
    pub selection: GraphLinkCandidateSelectionV1,
}

impl GraphLinkCandidateQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), GraphFailureV1> {
        self.projection.validate(tenant)?;
        self.selection.validate()?;
        if !matches!(
            self.projection.corpus,
            GraphCorpusV1::SiteRevision
                | GraphCorpusV1::TopicPageInventory { .. }
                | GraphCorpusV1::TopicGraph { .. }
        ) {
            return Err(GraphFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphLinkCandidateV1 {
    pub target: GraphNodeIdV1,
    pub shared_neighbors: Vec<GraphNodeIdV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GraphLinkCandidateResultV1 {
    pub projection: GraphRevisionV1,
    pub snapshot_hash: String,
    pub selection: GraphLinkCandidateSelectionV1,
    pub matching_targets: u16,
    /// False until there is complete corroborated public-link coverage.
    /// A complete graph artifact is not necessarily a complete website crawl.
    pub link_absence_verified: bool,
    pub candidates: Vec<GraphLinkCandidateV1>,
}

/// Read the complete selected graph revision to exclude observed links.
/// Unobserved public links remain unknown. Recommendations never mutate
/// the graph or become confirmed LinksTo edges.
pub fn discover_link_candidates(
    snapshot: &GraphSnapshotV1,
    selection: &GraphLinkCandidateSelectionV1,
    tenant: &str,
) -> Result<GraphLinkCandidateResultV1, GraphFailureV1> {
    snapshot.validate(tenant)?;
    GraphLinkCandidateQueryV1 {
        projection: snapshot.projection.clone(),
        selection: selection.clone(),
    }
    .validate(tenant)?;
    if snapshot.coverage != GraphCoverageV1::WholeRevision {
        return Err(GraphFailureV1::ProjectionIncomplete);
    }
    let mut scan = GraphLinkCandidateScanV1::new(&snapshot.projection, selection, tenant)?;
    for node in &snapshot.nodes {
        scan.push_node(node)?;
    }
    for edge in &snapshot.edges {
        scan.push_edge(edge)?;
    }
    let result = scan.finish()?;
    if result.snapshot_hash != snapshot.snapshot_hash {
        return Err(GraphFailureV1::ProjectionIncomplete);
    }
    Ok(result)
}

/// Shared streaming link analysis of canonical, endpoint-verified rows.
/// The provider verifies endpoints and source authority; this accumulator
/// independently checks the complete body and retains only selected evidence.
/// Its hash is identical to a whole-revision snapshot hash without requiring
/// that the whole snapshot fit in a transported artifact.
pub struct GraphLinkCandidateScanV1 {
    projection: GraphRevisionV1,
    selection: GraphLinkCandidateSelectionV1,
    body: GraphBodyDigestV1,
    snapshot: blake3::Hasher,
    missing: BTreeSet<GraphNodeIdV1>,
    existing: BTreeSet<String>,
    neighbors: BTreeMap<GraphNodeIdV1, BTreeSet<GraphNodeIdV1>>,
    retained_bytes: usize,
}

impl GraphLinkCandidateScanV1 {
    pub fn new(
        projection: &GraphRevisionV1,
        selection: &GraphLinkCandidateSelectionV1,
        tenant: &str,
    ) -> Result<Self, GraphFailureV1> {
        GraphLinkCandidateQueryV1 {
            projection: projection.clone(),
            selection: selection.clone(),
        }
        .validate(tenant)?;
        let mut prefix = serde_json::to_vec(&(projection, GraphCoverageV1::WholeRevision))
            .map_err(|_| GraphFailureV1::InvalidSnapshot)?;
        if prefix.pop() != Some(b']') {
            return Err(GraphFailureV1::InvalidSnapshot);
        }
        let mut snapshot = blake3::Hasher::new();
        snapshot.update(&prefix);
        snapshot.update(b",[");
        let mut missing = selection.eligible_targets.clone();
        missing.insert(selection.source.clone());
        Ok(Self {
            projection: projection.clone(),
            selection: selection.clone(),
            body: GraphBodyDigestV1::default(),
            snapshot,
            missing,
            existing: BTreeSet::new(),
            neighbors: BTreeMap::new(),
            retained_bytes: 0,
        })
    }

    pub fn push_node(&mut self, node: &GraphNodeV1) -> Result<(), GraphFailureV1> {
        self.body.push_node(node)?;
        if self.body.nodes > 1 {
            self.snapshot.update(b",");
        }
        self.snapshot
            .update(&serde_json::to_vec(node).map_err(|_| GraphFailureV1::InvalidSnapshot)?);
        self.missing.remove(&node.id);
        Ok(())
    }

    pub fn push_edge(&mut self, edge: &GraphEdgeV1) -> Result<(), GraphFailureV1> {
        self.body.push_edge(edge)?;
        if self.body.edges == 1 {
            self.snapshot.update(b"],[");
        } else {
            self.snapshot.update(b",");
        }
        self.snapshot
            .update(&serde_json::to_vec(edge).map_err(|_| GraphFailureV1::InvalidSnapshot)?);
        // Planned and actual links exclude duplicates across page revisions.
        if edge.relation == GraphRelationV1::LinksTo
            && matches!(
                edge.from.kind,
                GraphNodeKindV1::Page | GraphNodeKindV1::PageRevision
            )
            && matches!(
                edge.to.kind,
                GraphNodeKindV1::Page | GraphNodeKindV1::PageRevision
            )
            && edge.from.key == self.selection.source.key
            && self
                .selection
                .eligible_targets
                .iter()
                .any(|target| target.key == edge.to.key)
        {
            self.existing.insert(edge.to.key.clone());
        }
        if edge.evidence == GraphEvidenceV1::Confirmed
            && matches!(
                edge.relation,
                GraphRelationV1::About | GraphRelationV1::Cites | GraphRelationV1::DependsOn
            )
            && matches!(
                edge.to.kind,
                GraphNodeKindV1::Topic
                    | GraphNodeKindV1::Concept
                    | GraphNodeKindV1::Entity
                    | GraphNodeKindV1::Knowledge
                    | GraphNodeKindV1::SourceRevision
                    | GraphNodeKindV1::QueryGroup
            )
            && (edge.from == self.selection.source
                || self.selection.eligible_targets.contains(&edge.from))
        {
            let neighbors = self.neighbors.entry(edge.from.clone()).or_default();
            if !neighbors.contains(&edge.to) {
                let added = wire_len(&edge.from)? + wire_len(&edge.to)?;
                self.retained_bytes = self
                    .retained_bytes
                    .checked_add(added)
                    .filter(|bytes| *bytes <= GRAPH_ARTIFACT_BYTES)
                    .ok_or(GraphFailureV1::ResultTooLarge)?;
                neighbors.insert(edge.to.clone());
            }
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<GraphLinkCandidateResultV1, GraphFailureV1> {
        if self.body.edges == 0 {
            self.snapshot.update(b"],[");
        }
        self.snapshot.update(b"]]");
        let (hash, nodes, edges) = self.body.finish();
        if hash != self.projection.content_hash
            || nodes != self.projection.node_count
            || edges != self.projection.edge_count
        {
            return Err(GraphFailureV1::ProjectionIncomplete);
        }
        if !self.missing.is_empty() {
            return Err(GraphFailureV1::InvalidQuery);
        }
        let mut candidates = Vec::new();
        if let Some(source) = self.neighbors.get(&self.selection.source) {
            for target in &self.selection.eligible_targets {
                if self.existing.contains(target.key.as_str()) {
                    continue;
                }
                if let Some(other) = self.neighbors.get(target) {
                    let shared_neighbors: Vec<_> = source.intersection(other).cloned().collect();
                    if !shared_neighbors.is_empty() {
                        candidates.push(GraphLinkCandidateV1 {
                            target: target.clone(),
                            shared_neighbors,
                        });
                    }
                }
            }
        }
        candidates.sort_by(|a, b| {
            b.shared_neighbors
                .len()
                .cmp(&a.shared_neighbors.len())
                .then_with(|| a.target.cmp(&b.target))
        });
        let matching_targets = candidates.len() as u16;
        candidates.truncate(usize::from(self.selection.max_candidates));
        let result = GraphLinkCandidateResultV1 {
            projection: self.projection,
            snapshot_hash: self.snapshot.finalize().to_hex().to_string(),
            selection: self.selection,
            matching_targets,
            link_absence_verified: false,
            candidates,
        };
        if wire_len(&result)? > GRAPH_ARTIFACT_BYTES {
            return Err(GraphFailureV1::ResultTooLarge);
        }
        Ok(result)
    }
}

/// Native graph operations, with provider-independent, exact typed ports.
/// These declarations are not yet installed owner routes.
pub struct MaterializeGraphProjection;

impl Operation for MaterializeGraphProjection {
    type Input = GraphSnapshotV1;
    type Output = GraphRevisionV1;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        graph_effect_contract(
            "graph.projection.materialize",
            "graph.snapshot",
            "graph.revision",
            "neo4j.graph.projection.materialize",
        )
    }
}

pub struct ReadGraphNeighborhood;

impl Operation for ReadGraphNeighborhood {
    type Input = GraphNeighborhoodQueryV1;
    type Output = GraphSnapshotV1;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = graph_effect_contract(
            "graph.neighborhood.read",
            "graph.revision",
            "graph.snapshot",
            "neo4j.graph.neighborhood.read",
        );
        contract.inputs = BTreeMap::from([
            (
                "projection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.revision".into(),
                    revision: 1,
                },
            ),
            (
                "selection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.neighborhood_selection".into(),
                    revision: 1,
                },
            ),
        ]);
        contract
    }
}

pub struct AnalyzeGraphPageRank;

impl Operation for AnalyzeGraphPageRank {
    type Input = GraphPageRankQueryV1;
    type Output = GraphPageRankResultV1;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = graph_effect_contract(
            "graph.pagerank.analyze",
            "graph.revision",
            "graph.pagerank_result",
            "neo4j.graph.pagerank.analyze",
        );
        contract.inputs = BTreeMap::from([
            (
                "projection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.revision".into(),
                    revision: 1,
                },
            ),
            (
                "selection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.pagerank_selection".into(),
                    revision: 1,
                },
            ),
        ]);
        contract
    }
}

pub struct AnalyzeGraphCommunities;

impl Operation for AnalyzeGraphCommunities {
    type Input = GraphCommunityQueryV1;
    type Output = GraphCommunityResultV1;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = graph_effect_contract(
            "graph.communities.analyze",
            "graph.revision",
            "graph.community_result",
            "neo4j.graph.communities.analyze",
        );
        contract.inputs = BTreeMap::from([
            (
                "projection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.revision".into(),
                    revision: 1,
                },
            ),
            (
                "selection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.community_selection".into(),
                    revision: 1,
                },
            ),
        ]);
        contract
    }
}

pub struct AnalyzeGraphSimilarity;

impl Operation for AnalyzeGraphSimilarity {
    type Input = GraphSimilarityQueryV1;
    type Output = GraphSimilarityResultV1;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = graph_effect_contract(
            "graph.similarity.analyze",
            "graph.revision",
            "graph.similarity_result",
            "neo4j.graph.similarity.analyze",
        );
        contract.inputs = BTreeMap::from([
            (
                "projection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.revision".into(),
                    revision: 1,
                },
            ),
            (
                "selection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.similarity_selection".into(),
                    revision: 1,
                },
            ),
        ]);
        contract
    }
}

pub struct AnalyzeGraphImpact;

impl Operation for AnalyzeGraphImpact {
    type Input = GraphSnapshotImpactQueryV1;
    type Output = GraphRevisionImpactResultV1;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = graph_effect_contract(
            "graph.impact.analyze",
            "graph.snapshot",
            "graph.impact_result",
            "neo4j.graph.impact.analyze",
        );
        contract.inputs = BTreeMap::from([
            (
                "snapshot".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.snapshot".into(),
                    revision: 1,
                },
            ),
            (
                "selection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.impact_selection".into(),
                    revision: 1,
                },
            ),
        ]);
        contract
    }
}

pub struct DiscoverGraphLinkCandidates;

impl Operation for DiscoverGraphLinkCandidates {
    type Input = GraphLinkCandidateQueryV1;
    type Output = GraphLinkCandidateResultV1;
    type Failure = GraphFailureV1;

    fn contract() -> OperationContract {
        let mut contract = graph_effect_contract(
            "graph.links.discover",
            "graph.revision",
            "graph.link_candidate_result",
            "neo4j.graph.links.discover",
        );
        contract.inputs = BTreeMap::from([
            (
                "projection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.revision".into(),
                    revision: 1,
                },
            ),
            (
                "selection".into(),
                operation_protocol::ArtifactSchema {
                    id: "graph.link_candidate_selection".into(),
                    revision: 1,
                },
            ),
        ]);
        contract
    }
}

fn graph_effect_contract(id: &str, input: &str, output: &str, effect: &str) -> OperationContract {
    use operation_protocol::{ArtifactSchema, IdempotencyPolicy, OperationRef};
    let mut contract = OperationContract::pure_single_port(
        OperationRef {
            id: id.into(),
            revision: 1,
        },
        "graph_neo4j".into(),
        ArtifactSchema {
            id: input.into(),
            revision: 1,
        },
        ArtifactSchema {
            id: output.into(),
            revision: 1,
        },
    );
    contract.idempotency = IdempotencyPolicy::Idempotent;
    contract.effects.insert(effect.into());
    contract
}
