//! Shared typed draft assembly and normalization, without runtime owners.
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

use operation_protocol::{
    ArtifactSchema, Operation, OperationContract, OperationId, OperationOwnerId, OperationRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use operation_protocol::OwnerPureOperation;

pub fn pure_contract(id: &str, input: &str, output: &str) -> OperationContract {
    OperationContract::pure_single_port(
        OperationRef {
            id: OperationId::from(id),
            revision: 1,
        },
        OperationOwnerId::from("seo_steps"),
        ArtifactSchema {
            id: input.into(),
            revision: 1,
        },
        ArtifactSchema {
            id: output.into(),
            revision: 1,
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialContractEvidenceV1 {
    CallerSupplied,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialQualityPolicyV1 {
    ExistingTypedEditorial,
}

pub fn canonical_editorial_role(role: &str) -> bool {
    !role.is_empty() && role.len() <= 80 && role.trim() == role
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPageAdmissibilityStatusV1 {
    Retired,
    Blocked,
    ConditionallyEligible,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum EditorialPageAdmissibilityIssueV1 {
    PagePolicyBlocked { detail: String },
    ContentContractNeedsRevision,
    DraftQualityNeedsRevision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPageAdmissibilityOutputV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub status: EditorialPageAdmissibilityStatusV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub issues: Vec<EditorialPageAdmissibilityIssueV1>,
}

/// ED-01: build an explicit draft plan, not a generated or accepted draft.
/// The existing domain block planner supplies the historical block policy.
/// Caller-supplied evidence must be authenticated separately before use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblySectionV1 {
    pub role: String,
    pub heading: String,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblyBriefV1 {
    pub page_node_key: String,
    pub title: String,
    pub locale: String,
    pub target_audience: String,
    pub expertise_goal: String,
    pub sections: Vec<EditorialAssemblySectionV1>,
    pub required_link_targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblyInputV1 {
    pub policy: EditorialQualityPolicyV1,
    pub brief: EditorialAssemblyBriefV1,
    pub support: Vec<editorial_domain::draft_quality::operations::VerifiedSupportInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblyBlockV1 {
    pub role: String,
    pub block_type: String,
    pub heading: String,
    pub required: bool,
    pub deterministic_only: bool,
    pub candidate_support_refs: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialAssemblyStatusV1 {
    PlanPrepared,
    MissingRequiredSupport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialAssemblyOutputV1 {
    pub policy: EditorialQualityPolicyV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub brief: EditorialAssemblyBriefV1,
    pub status: EditorialAssemblyStatusV1,
    pub blocks: Vec<EditorialAssemblyBlockV1>,
    pub missing_required_roles: Vec<String>,
    pub excluded_support_refs: Vec<String>,
    pub candidate_support: Vec<editorial_domain::draft_quality::operations::VerifiedSupportInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialAssemblyFailureV1 {
    InvalidBrief,
    InvalidSupportIdentity,
    InputLimitExceeded,
}

impl operation_protocol::OwnerFailureSchema for EditorialAssemblyFailureV1 {
    const SCHEMA_ID: &'static str = "editorial.draft_assembly_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl fmt::Display for EditorialAssemblyFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBrief => write!(f, "invalid or incomplete draft brief"),
            Self::InvalidSupportIdentity => write!(f, "empty or duplicate support identity"),
            Self::InputLimitExceeded => write!(f, "draft assembly exceeds collection limits"),
        }
    }
}

impl Error for EditorialAssemblyFailureV1 {}

pub struct AssembleEditorialDraft;

impl Operation for AssembleEditorialDraft {
    type Input = EditorialAssemblyInputV1;
    type Output = EditorialAssemblyOutputV1;
    type Failure = EditorialAssemblyFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.draft.assemble",
            "editorial.draft_assembly_input",
            "editorial.draft_assembly",
        )
    }
}

impl OwnerPureOperation for AssembleEditorialDraft {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use editorial_domain::editorial::{
            factual_role, planned_content_blocks, role_matches_section, SectionTemplate,
            VerifiedSupport,
        };

        let brief = &input.brief;
        if brief.sections.len() > 64
            || brief.required_link_targets.len() > 128
            || input.support.len() > 256
        {
            return Err(EditorialAssemblyFailureV1::InputLimitExceeded);
        }
        let nonblank = |value: &str| !value.trim().is_empty() && value.trim() == value;
        let mut roles = BTreeSet::new();
        let mut links = BTreeSet::new();
        if [
            &brief.page_node_key,
            &brief.title,
            &brief.locale,
            &brief.target_audience,
            &brief.expertise_goal,
        ]
        .iter()
        .any(|value| !nonblank(value))
            || !brief.sections.iter().any(|section| section.required)
            || brief.sections.iter().any(|section| {
                !canonical_editorial_role(&section.role)
                    || !nonblank(&section.heading)
                    || !roles.insert(section.role.as_str())
            })
            || brief
                .required_link_targets
                .iter()
                .any(|target| !nonblank(target) || !links.insert(target.as_str()))
            || (!links.is_empty() && !roles.contains("related_pages"))
            || links.contains(brief.page_node_key.as_str())
        {
            return Err(EditorialAssemblyFailureV1::InvalidBrief);
        }
        let mut refs = BTreeSet::new();
        let mut excluded_support_refs = Vec::new();
        let mut candidate_support = Vec::new();
        for entry in &input.support {
            if !nonblank(&entry.support_ref) || !refs.insert(entry.support_ref.as_str()) {
                return Err(EditorialAssemblyFailureV1::InvalidSupportIdentity);
            }
            if entry.freshness_class != "fresh"
                || !nonblank(&entry.role_type)
                || entry.fragment_text.trim().is_empty()
                || entry.source_url.trim().is_empty()
                || !brief
                    .sections
                    .iter()
                    .any(|section| role_matches_section(&entry.role_type, &section.role))
            {
                excluded_support_refs.push(entry.support_ref.clone());
            } else {
                candidate_support.push(entry.clone());
            }
        }
        let templates = brief
            .sections
            .iter()
            .map(|section| SectionTemplate {
                section_role: &section.role,
                heading: &section.heading,
                required: section.required
                    || (section.role == "related_pages" && !links.is_empty()),
            })
            .collect::<Vec<_>>();
        let support = candidate_support
            .iter()
            .map(|entry| VerifiedSupport {
                support_ref: &entry.support_ref,
                fragment_text: &entry.fragment_text,
                role_type: &entry.role_type,
                freshness_class: &entry.freshness_class,
                source_url: &entry.source_url,
            })
            .collect::<Vec<_>>();
        let blocks = planned_content_blocks(&templates, &support, !links.is_empty())
            .into_iter()
            .map(|block| {
                let candidate_support_refs = support
                    .iter()
                    .filter(|entry| role_matches_section(entry.role_type, &block.section_role))
                    .map(|entry| entry.support_ref.to_string())
                    .collect();
                EditorialAssemblyBlockV1 {
                    role: block.section_role,
                    block_type: block.block_type,
                    heading: block.heading,
                    required: block.required,
                    deterministic_only: block.deterministic_only,
                    candidate_support_refs,
                }
            })
            .collect::<Vec<_>>();
        let missing_required_roles = blocks
            .iter()
            .filter(|block| {
                block.required
                    && factual_role(&block.role)
                    && block.candidate_support_refs.is_empty()
            })
            .map(|block| block.role.clone())
            .collect::<Vec<_>>();
        let status = if missing_required_roles.is_empty() {
            EditorialAssemblyStatusV1::PlanPrepared
        } else {
            EditorialAssemblyStatusV1::MissingRequiredSupport
        };
        Ok(EditorialAssemblyOutputV1 {
            policy: input.policy,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            brief: brief.clone(),
            status,
            blocks,
            missing_required_roles,
            excluded_support_refs,
            candidate_support,
        })
    }
}

/// ED-03: canonicalize the form of an existing draft without supplying
/// missing prose or references, authenticating evidence, or changing CMS state.
/// The original source quotations and claim ledger remain byte-for-byte intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialDraftInputV1 {
    pub page_node_key: String,
    pub draft_key: String,
    pub title: String,
    pub meta_description: String,
    pub draft: editorial_domain::draft_quality::operations::DraftQualityInput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialNormalizedRevisionV1 {
    pub normalized: EditorialDraftInputV1,
    pub body_blake3: String,
    pub evidence_basis: EditorialContractEvidenceV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialNormalizationFailureV1 {
    InvalidIdentity,
    InvalidSection,
    DuplicateRole,
    InconsistentContent,
    InputLimitExceeded,
}

impl operation_protocol::OwnerFailureSchema for EditorialNormalizationFailureV1 {
    const SCHEMA_ID: &'static str = "editorial.draft_normalization_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl fmt::Display for EditorialNormalizationFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentity => write!(f, "invalid draft identity, title or locale"),
            Self::InvalidSection => write!(f, "invalid section role, heading or required roles"),
            Self::DuplicateRole => write!(f, "duplicate draft section or block role"),
            Self::InconsistentContent => write!(f, "draft body, sections and blocks disagree"),
            Self::InputLimitExceeded => write!(f, "draft exceeds collection limits"),
        }
    }
}

impl Error for EditorialNormalizationFailureV1 {}

pub struct NormalizeEditorialDraft;

impl Operation for NormalizeEditorialDraft {
    type Input = EditorialDraftInputV1;
    type Output = EditorialNormalizedRevisionV1;
    type Failure = EditorialNormalizationFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.draft.normalize",
            "editorial.draft",
            "editorial.revision",
        )
    }
}

fn canonical_editorial_newlines(value: &str) -> String {
    value.replace("\r\n", "\n").replace('\r', "\n")
}

impl OwnerPureOperation for NormalizeEditorialDraft {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use editorial_domain::editorial::block_type_for_role;

        let mut normalized = input.clone();
        let draft = &mut normalized.draft;
        if draft.sections.len() > 128
            || draft.blocks.len() > 128
            || draft.expected_required_sections.len() > 64
            || draft.claims.len() > 256
            || draft.traceability.len() > 256
            || draft.verified_support.len() > 256
            || draft.supported_fragments.len() > 256
        {
            return Err(EditorialNormalizationFailureV1::InputLimitExceeded);
        }
        let identity = |value: &str| {
            !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
        };
        if !identity(&normalized.page_node_key)
            || !identity(&normalized.draft_key)
            || !identity(&normalized.title)
            || !identity(&draft.locale)
        {
            return Err(EditorialNormalizationFailureV1::InvalidIdentity);
        }
        let mut required = BTreeSet::new();
        if draft.expected_required_sections.is_empty()
            || draft
                .expected_required_sections
                .iter()
                .any(|role| !canonical_editorial_role(role) || !required.insert(role.as_str()))
        {
            return Err(EditorialNormalizationFailureV1::InvalidSection);
        }
        let mut roles = BTreeSet::new();
        for section in &mut draft.sections {
            if !canonical_editorial_role(&section.role) || !identity(&section.heading) {
                return Err(EditorialNormalizationFailureV1::InvalidSection);
            }
            if !roles.insert(section.role.clone()) {
                return Err(EditorialNormalizationFailureV1::DuplicateRole);
            }
            section.body_markdown = canonical_editorial_newlines(&section.body_markdown);
        }
        let mut blocks_by_role = BTreeMap::new();
        for mut block in std::mem::take(&mut draft.blocks) {
            if !canonical_editorial_role(&block.role) {
                return Err(EditorialNormalizationFailureV1::InvalidSection);
            }
            block.markdown = canonical_editorial_newlines(&block.markdown);
            block.block_type = block_type_for_role(&block.role).to_owned();
            let role = block.role.clone();
            if blocks_by_role.insert(role, block).is_some() {
                return Err(EditorialNormalizationFailureV1::DuplicateRole);
            }
        }
        // Match the existing canonical typed editorial body rule. Never
        // discard arbitrary prose or fill in missing sections from evidence.
        for section in &draft.sections {
            let block = blocks_by_role
                .remove(&section.role)
                .ok_or(EditorialNormalizationFailureV1::InconsistentContent)?;
            if block.heading != section.heading
                || block.markdown != section.body_markdown
                || block.support_refs != section.support_refs
                || block.required != section.required
            {
                return Err(EditorialNormalizationFailureV1::InconsistentContent);
            }
            draft.blocks.push(block);
        }
        if !blocks_by_role.is_empty() || draft.sections.is_empty() {
            return Err(EditorialNormalizationFailureV1::InconsistentContent);
        }
        let sections_body = draft
            .sections
            .iter()
            .map(|section| format!("## {}\n\n{}\n", section.heading, section.body_markdown))
            .collect::<Vec<_>>()
            .join("\n");
        let body = format!("# {}\n\n{}", normalized.title, sections_body);
        if canonical_editorial_newlines(&draft.body_markdown) != body {
            return Err(EditorialNormalizationFailureV1::InconsistentContent);
        }
        draft.body_markdown = body;
        let body_blake3 = primitives::hash::content_hash_v1(&draft.body_markdown);
        Ok(EditorialNormalizedRevisionV1 {
            normalized,
            body_blake3,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
        })
    }
}
