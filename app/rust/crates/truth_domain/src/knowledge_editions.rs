//! Versioned knowledge inputs. Market and language are optional revision
//! metadata, not fact applicability or tenant/topic authority.
use crate::authored_source::*;
use crate::knowledge_candidate_store::*;
use crate::knowledge_entities::*;
use crate::knowledge_model::{key_valid, EntityRefV1, KnowledgeScopeV1};
use crate::knowledge_review::{WindowReport, WindowReview};
use crate::knowledge_schema_store::*;
use crate::operations::FactSourceV1;
use crate::research_questions::*;
use crate::source_catalog::{ReadSourceCatalog, SourceSnapshotSummaryV1};
use crate::source_policy::*;
use crate::verified_knowledge_read::SearchVerifiedKnowledge;
use operation_protocol::{ArtifactSchema, Operation, OperationContract, OperationRef};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
type Failure = KnowledgeSchemaFailureV1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edition {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}
impl Edition {
    pub(crate) fn validate(&self) -> Result<(), Failure> {
        if (self.market.is_none() && self.language.is_none())
            || [&self.market, &self.language]
                .into_iter()
                .flatten()
                .any(|value| !key_valid(value))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    content = "material",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Material {
    Text(AuthoredSourceImportV1),
    Pdf(SuppliedPdfImportV1),
    Office(SuppliedOfficeImportV1),
}
impl Material {
    fn validate(&self, tenant: &str) -> Result<(), Failure> {
        match self {
            Self::Text(t) => t.validate_authored_input(tenant),
            Self::Pdf(d) => d.validate(tenant),
            Self::Office(d) => d.validate(tenant),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReviewSubject {
    Candidate { claim_key: String, revision: u64 },
    Fragment { source: FactSourceV1 },
    QuestionOnly,
}
impl ReviewSubject {
    fn validate(&self) -> Result<(), Failure> {
        let ok = match self {
            Self::Candidate {
                claim_key,
                revision,
            } => key_valid(claim_key) && (1..=i64::MAX as u64).contains(revision),
            Self::Fragment { source } => {
                [&source.source_key, &source.snapshot_ref, &source.section_id]
                    .into_iter()
                    .all(|v| {
                        !v.trim().is_empty() && v.len() <= 512 && !v.chars().any(char::is_control)
                    })
            }
            Self::QuestionOnly => true,
        };
        if !ok {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRef {
    pub scope: KnowledgeScopeV1,
    pub snapshot_id: uuid::Uuid,
    pub count: u64,
    pub sha256: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub scope: KnowledgeScopeV1,
    pub edition: Option<Edition>,
    pub snapshot: Option<SnapshotRef>,
    pub offset: u64,
    pub limit: u16,
}
impl Window {
    fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if let Some(e) = &self.edition {
            e.validate()?
        }
        if !(1..=16).contains(&self.limit) {
            return Err(Failure::InvalidInput);
        }
        if let Some(r) = &self.snapshot {
            if self.scope != r.scope
                || r.snapshot_id.is_nil()
                || r.sha256.len() != 64
                || !r.sha256.bytes().all(|c| c.is_ascii_hexdigit())
                || r.expires_at == 0
                || self.offset > r.count
                || r.count > i64::MAX as u64
            {
                return Err(Failure::InvalidInput);
            }
        } else if self.offset != 0 {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceEvidenceQuery {
    pub window: Window,
    pub source_key: Option<String>,
    pub snapshot_ref: Option<String>,
}
impl SourceEvidenceQuery {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        self.window.validate(t)?;
        if self.snapshot_ref.is_some() && self.source_key.is_none()
            || [&self.source_key, &self.snapshot_ref]
                .into_iter()
                .flatten()
                .any(|v| v.trim().is_empty() || v.len() > 4096 || v.chars().any(char::is_control))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScopedKnowledgeQuery {
    /// Optional whole-edition report. Never combines history or a claim filter
    /// with a claim of complete coverage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<WindowReview>,
    pub window: Window,
    pub claim_key: Option<String>,
    pub subject: Option<EntityRefV1>,
    pub predicate_key: Option<String>,
    pub as_of_utc_seconds: Option<u64>,
    pub include_history: bool,
}
impl ScopedKnowledgeQuery {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        self.window.validate(t)?;
        if let Some(review) = &self.review {
            if self.window.edition.is_none()
                || self.window.offset != 0
                || self.window.limit != 1
                || self.include_history
                || self.claim_key.is_some()
                || self.subject.is_some()
                || self.predicate_key.is_some()
                || self.as_of_utc_seconds.is_some()
                || !key_valid(&review.schema_key)
                || !(1..=i64::MAX as u64).contains(&review.schema_revision)
                || (review.pair_offset != 0 && self.window.snapshot.is_none())
                || review.policy.as_ref().is_some_and(|p| {
                    p.claim_key.as_ref().is_some_and(|key| !key_valid(key))
                        || p.requirements.len() > crate::knowledge_operations::MAX_COMPARABLE_CLAIMS
                })
            {
                return Err(Failure::InvalidInput);
            }
        }
        if self
            .as_of_utc_seconds
            .is_some_and(|s| s == 0 || s > 253402300799)
            || [&self.claim_key, &self.predicate_key]
                .into_iter()
                .flatten()
                .any(|v| !key_valid(v))
            || self
                .subject
                .as_ref()
                .is_some_and(|s| !key_valid(&s.entity_key) || !key_valid(&s.entity_type))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewTaskQuery {
    pub window: Window,
    pub question_key: Option<String>,
    pub open_only: bool,
    pub include_history: bool,
}
impl ReviewTaskQuery {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        self.window.validate(t)?;
        if self.open_only && self.include_history
            || self.question_key.as_ref().is_some_and(|k| !key_valid(k))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimRecord {
    pub edition: Option<Edition>,
    pub receipt: VerifiedKnowledgeReceiptV1,
    pub candidate: Option<KnowledgeCandidateCommitV1>,
    pub decision: Option<CandidateExpertDecisionV1>,
    pub source_changed: bool,
    pub policy_changed: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewRecord {
    pub edition: Option<Edition>,
    pub question: RecordedResearchQuestionV1,
    pub subject: Option<ReviewSubject>,
    pub decision: Option<CandidateExpertDecisionV1>,
    pub superseded: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRecord {
    pub edition: Option<Edition>,
    pub source: SourceSnapshotSummaryV1,
}
fn version(mut contract: OperationContract, reference: OperationRef) -> OperationContract {
    contract.inputs.insert(
        "input".into(),
        ArtifactSchema {
            id: format!("{}.request", reference.id.as_str()).as_str().into(),
            revision: 2,
        },
    );
    contract.reference = reference;
    contract
}
fn read(mut contract: OperationContract, reference: OperationRef) -> OperationContract {
    contract.outputs.insert(
        "output".into(),
        ArtifactSchema {
            id: format!("{}.page", reference.id.as_str()).as_str().into(),
            revision: 2,
        },
    );
    version(contract, reference)
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportMaterialRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Edition>,
    pub request: Material,
}
impl ImportMaterialRequest {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        if let Some(edition) = &self.edition {
            edition.validate()?;
        }
        self.request.validate(t)
    }
}
pub struct ImportMaterial;
impl Operation for ImportMaterial {
    type Input = ImportMaterialRequest;
    type Output = AuthoredSourceReceiptV1;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        version(
            ImportAuthoredSource::contract(),
            OperationRef {
                id: "evidence.authored_source.import".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveSchemaRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Edition>,
    pub request: KnowledgeSchemaCommitRequestV1,
}
impl SaveSchemaRequest {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        if let Some(edition) = &self.edition {
            edition.validate()?;
        }
        self.request.validate(t)
    }
}
pub struct SaveSchema;
impl Operation for SaveSchema {
    type Input = SaveSchemaRequest;
    type Output = KnowledgeSchemaCommitReceiptV1;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        version(
            CommitKnowledgeSchema::contract(),
            OperationRef {
                id: "knowledge.schema.commit".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveDictionaryRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Edition>,
    pub request: EntityDictionaryCommitRequestV1,
}
impl SaveDictionaryRequest {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        if let Some(edition) = &self.edition {
            edition.validate()?;
        }
        self.request.validate(t)
    }
}
pub struct SaveDictionary;
impl Operation for SaveDictionary {
    type Input = SaveDictionaryRequest;
    type Output = EntityDictionaryCommitResultV1;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        version(
            CommitEntityDictionary::contract(),
            OperationRef {
                id: "knowledge.entities.commit".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavePolicyRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Edition>,
    pub request: SourcePolicyCommitV1,
}
impl SavePolicyRequest {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        if let Some(edition) = &self.edition {
            edition.validate()?;
        }
        self.request.validate(t)
    }
}
pub struct SavePolicy;
impl Operation for SavePolicy {
    type Input = SavePolicyRequest;
    type Output = SourcePolicyReceiptV1;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        version(
            CommitSourcePolicy::contract(),
            OperationRef {
                id: "evidence.source_policy.commit".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveCandidateRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Edition>,
    pub request: KnowledgeCandidateCommitV1,
}
impl SaveCandidateRequest {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        if let Some(edition) = &self.edition {
            edition.validate()?;
        }
        self.request.validate(t)
    }
}
pub struct SaveCandidate;
impl Operation for SaveCandidate {
    type Input = SaveCandidateRequest;
    type Output = KnowledgeCandidateCommitResultV1;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        version(
            CommitKnowledgeCandidate::contract(),
            OperationRef {
                id: "knowledge.candidate.commit".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveExpertDecisionRequest {
    pub edition: Edition,
    pub request: CandidateExpertDecisionV1,
}
impl SaveExpertDecisionRequest {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        self.edition.validate()?;
        self.request.validate(t)
    }
}
pub struct SaveExpertDecision;
impl Operation for SaveExpertDecision {
    type Input = SaveExpertDecisionRequest;
    type Output = RecordedCandidateExpertDecisionV1;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        version(
            RecordCandidateExpertDecision::contract(),
            OperationRef {
                id: "knowledge.expert_decision.record".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveQuestionRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Edition>,
    pub request: ResearchQuestionCommitV1,
    pub subject: ReviewSubject,
}
impl SaveQuestionRequest {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        if let Some(edition) = &self.edition {
            edition.validate()?;
        }
        self.subject.validate()?;
        self.request.validate(t)
    }
}
pub struct SaveQuestion;
impl Operation for SaveQuestion {
    type Input = SaveQuestionRequest;
    type Output = ResearchQuestionCommitResultV1;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        version(
            CommitResearchQuestion::contract(),
            OperationRef {
                id: "knowledge.research_question.commit".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveVerifiedRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<Edition>,
    pub request: VerifiedKnowledgeCommitV1,
}
impl SaveVerifiedRequest {
    pub fn validate(&self, t: &str) -> Result<(), Failure> {
        if let Some(edition) = &self.edition {
            edition.validate()?;
        }
        self.request.validate(t)
    }
}
pub struct SaveVerified;
impl Operation for SaveVerified {
    type Input = SaveVerifiedRequest;
    type Output = VerifiedKnowledgeCommitResultV1;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        version(
            CommitVerifiedKnowledge::contract(),
            OperationRef {
                id: "knowledge.verified.commit".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceEvidencePage {
    pub snapshot: SnapshotRef,
    pub expired: bool,
    pub next_offset: Option<u64>,
    pub rows: Vec<EvidenceRecord>,
}
pub struct BrowseEvidence;
impl Operation for BrowseEvidence {
    type Input = SourceEvidenceQuery;
    type Output = SourceEvidencePage;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        read(
            ReadSourceCatalog::contract(),
            OperationRef {
                id: "evidence.sources.read".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimEvidencePage {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<WindowReport>,
    pub snapshot: SnapshotRef,
    pub expired: bool,
    pub next_offset: Option<u64>,
    pub rows: Vec<ClaimRecord>,
}
pub struct BrowseKnowledge;
impl Operation for BrowseKnowledge {
    type Input = ScopedKnowledgeQuery;
    type Output = ClaimEvidencePage;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        read(
            SearchVerifiedKnowledge::contract(),
            OperationRef {
                id: "knowledge.verified.search".into(),
                revision: 2,
            },
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewStatePage {
    pub snapshot: SnapshotRef,
    pub expired: bool,
    pub next_offset: Option<u64>,
    pub rows: Vec<ReviewRecord>,
}
pub struct BrowseQuestions;
impl Operation for BrowseQuestions {
    type Input = ReviewTaskQuery;
    type Output = ReviewStatePage;
    type Failure = KnowledgeSchemaFailureV1;
    fn contract() -> OperationContract {
        read(
            QueryResearchQuestions::contract(),
            OperationRef {
                id: "knowledge.research_questions.query".into(),
                revision: 2,
            },
        )
    }
}
