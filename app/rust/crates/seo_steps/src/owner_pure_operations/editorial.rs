//! Conditional editorial decisions, redaction and assessments; not publication authority.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt;

use editorial_core::owner_pure_operations::{
    canonical_editorial_role, pure_contract, EditorialContractEvidenceV1,
    EditorialPageAdmissibilityIssueV1, EditorialPageAdmissibilityOutputV1,
    EditorialPageAdmissibilityStatusV1, EditorialQualityPolicyV1,
};
use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// ED-05: bounded, deterministic text redaction. This is not a PII
/// completeness certificate, anonymization guarantee or publication approval.
/// It uses the existing owner algorithm, independent of site/topic/Truth.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPiiInputV1 {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPiiOutputV1 {
    pub text: String,
    pub changed: bool,
    pub coverage: EditorialPiiCoverageV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPiiCoverageV1 {
    EmailPhoneAndLabeledPassportPatterns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPiiFailureV1 {
    InputTooLarge,
    OutputTooLarge,
}

impl operation_protocol::OwnerFailureSchema for EditorialPiiFailureV1 {
    const SCHEMA_ID: &'static str = "editorial.pii_redaction_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl fmt::Display for EditorialPiiFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge => write!(f, "editorial redaction input exceeds byte limit"),
            Self::OutputTooLarge => write!(f, "editorial redaction output exceeds byte limit"),
        }
    }
}

impl Error for EditorialPiiFailureV1 {}

pub const MAX_EDITORIAL_PII_TEXT_BYTES: usize = 64 * 1024;

pub struct RedactEditorialPii;

impl Operation for RedactEditorialPii {
    type Input = EditorialPiiInputV1;
    type Output = EditorialPiiOutputV1;
    type Failure = EditorialPiiFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.pii.redact",
            "editorial.content_for_redaction",
            "editorial.redacted_content",
        )
    }
}

impl OwnerPureOperation for RedactEditorialPii {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        if input.text.len() > MAX_EDITORIAL_PII_TEXT_BYTES {
            return Err(EditorialPiiFailureV1::InputTooLarge);
        }
        let text = crate::pii_redaction_prepass_step::sanitize_text(&input.text);
        if text.len() > MAX_EDITORIAL_PII_TEXT_BYTES {
            return Err(EditorialPiiFailureV1::OutputTooLarge);
        }
        Ok(EditorialPiiOutputV1 {
            changed: text != input.text,
            text,
            coverage: EditorialPiiCoverageV1::EmailPhoneAndLabeledPassportPatterns,
        })
    }
}

/// ED-04a: assess a caller-supplied draft against an explicit brief.
/// The existing domain rule checks content blocks and reference consistency.
/// Neither the input labels nor this assessment confer verified evidence.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialContractInputV1 {
    pub required_roles: Vec<String>,
    pub content: seo_domain::content_contract::operations::ContentContractInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialContractStatusV1 {
    StructurallyConsistent,
    NeedsRevision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialContractAssessmentV1 {
    pub status: EditorialContractStatusV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub missing_required_roles: Vec<String>,
    pub violations: Vec<seo_domain::content_contract::operations::ContentContractViolation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialContractFailureV1 {
    InvalidBrief,
    InvalidBlockRole,
    InputLimitExceeded,
}

impl operation_protocol::OwnerFailureSchema for EditorialContractFailureV1 {
    const SCHEMA_ID: &'static str = "editorial.contract_assessment_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl fmt::Display for EditorialContractFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBrief => write!(f, "required content roles must be explicit and unique"),
            Self::InvalidBlockRole => {
                write!(f, "content block role must be nonempty and canonical")
            }
            Self::InputLimitExceeded => write!(f, "content assessment exceeds bounded input"),
        }
    }
}

impl Error for EditorialContractFailureV1 {}

pub struct AssessEditorialContentContract;

impl Operation for AssessEditorialContentContract {
    type Input = EditorialContractInputV1;
    type Output = EditorialContractAssessmentV1;
    type Failure = EditorialContractFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.content_contract.validate",
            "editorial.content_contract_assessment_input",
            "editorial.contract_assessment",
        )
    }
}

impl OwnerPureOperation for AssessEditorialContentContract {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::content_contract::operations::ValidateContentContract;

        let content = &input.content;
        if input.required_roles.len() > 64
            || content.blocks.len() > 128
            || content.claims.len() > 256
            || content.traceability.len() > 256
            || content.links.len() > 256
        {
            return Err(EditorialContractFailureV1::InputLimitExceeded);
        }
        let mut required = BTreeSet::new();
        if input.required_roles.is_empty()
            || input
                .required_roles
                .iter()
                .any(|role| !canonical_editorial_role(role) || !required.insert(role.as_str()))
        {
            return Err(EditorialContractFailureV1::InvalidBrief);
        }
        if content
            .blocks
            .iter()
            .any(|block| !canonical_editorial_role(&block.role))
        {
            return Err(EditorialContractFailureV1::InvalidBlockRole);
        }
        // The brief, rather than a flag provided by the draft author, owns
        // mandatory roles. Never let a required block be relabeled optional.
        let mut normalized = content.clone();
        let mut present_required = BTreeSet::new();
        for block in &mut normalized.blocks {
            if required.contains(block.role.as_str()) {
                block.required = true;
                present_required.insert(block.role.clone());
            }
        }
        let missing_required_roles = required
            .into_iter()
            .filter(|role| !present_required.contains(*role))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let assessed = ValidateContentContract::evaluate(&normalized);
        let status = if assessed.valid && missing_required_roles.is_empty() {
            EditorialContractStatusV1::StructurallyConsistent
        } else {
            EditorialContractStatusV1::NeedsRevision
        };
        Ok(EditorialContractAssessmentV1 {
            status,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            missing_required_roles,
            violations: assessed.violations,
        })
    }
}

/// ED-04b: independent conditional QA, using the existing full domain
/// policy. The policy's historical role/locale semantics remain explicit;
/// caller supplied evidence never establishes authenticity or publish rights.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialQualityInputV1 {
    pub policy: EditorialQualityPolicyV1,
    pub draft: seo_domain::draft_quality::operations::DraftQualityInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialQualityStatusV1 {
    ConditionallyConsistent,
    NeedsRevision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialQualityAssessmentV1 {
    pub policy: EditorialQualityPolicyV1,
    pub status: EditorialQualityStatusV1,
    pub evidence_basis: EditorialContractEvidenceV1,
    pub supported_claims: u32,
    pub unsupported_claims: u32,
    pub diagnostics: Vec<seo_domain::draft_quality::operations::DraftQualityDiagnostic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialQualityFailureV1 {
    InvalidBrief,
    InputLimitExceeded,
}

impl operation_protocol::OwnerFailureSchema for EditorialQualityFailureV1 {
    const SCHEMA_ID: &'static str = "editorial.quality_assessment_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl fmt::Display for EditorialQualityFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBrief => {
                write!(f, "quality check needs explicit locale and required roles")
            }
            Self::InputLimitExceeded => write!(f, "draft quality input exceeds collection limits"),
        }
    }
}

impl Error for EditorialQualityFailureV1 {}

pub struct AssessEditorialDraftQuality;

impl Operation for AssessEditorialDraftQuality {
    type Input = EditorialQualityInputV1;
    type Output = EditorialQualityAssessmentV1;
    type Failure = EditorialQualityFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.draft_quality.validate",
            "editorial.quality_assessment_input",
            "editorial.quality_assessment",
        )
    }
}

impl OwnerPureOperation for AssessEditorialDraftQuality {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::draft_quality::operations::ValidateDraftQuality;

        let draft = &input.draft;
        if draft.expected_required_sections.len() > 64
            || draft.sections.len() > 128
            || draft.blocks.len() > 128
            || draft.claims.len() > 256
            || draft.traceability.len() > 256
            || draft.verified_support.len() > 256
            || draft.supported_fragments.len() > 256
        {
            return Err(EditorialQualityFailureV1::InputLimitExceeded);
        }
        let mut roles = BTreeSet::new();
        if draft.locale.trim().is_empty()
            || draft.locale.trim() != draft.locale
            || draft.expected_required_sections.is_empty()
            || draft
                .expected_required_sections
                .iter()
                .any(|role| !canonical_editorial_role(role) || !roles.insert(role.as_str()))
        {
            return Err(EditorialQualityFailureV1::InvalidBrief);
        }
        let result = ValidateDraftQuality::evaluate(draft);
        Ok(EditorialQualityAssessmentV1 {
            policy: input.policy,
            status: if result.policy_passed {
                EditorialQualityStatusV1::ConditionallyConsistent
            } else {
                EditorialQualityStatusV1::NeedsRevision
            },
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            supported_claims: result.supported_claims,
            unsupported_claims: result.unsupported_claims,
            diagnostics: result.diagnostics,
        })
    }
}

/// ED-05: conditional page readiness with independent, caller-supplied
/// facts and assessments. The existing page policy remains the authority
/// for its historical roles. This check is not a CMS or release admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPageLifecycleV1 {
    Planned,
    Active,
    Published,
    Blocked,
    Stale,
    Deprecated,
    NeedsRebuild,
}

impl EditorialPageLifecycleV1 {
    fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Active => "active",
            Self::Published => "published",
            Self::Blocked => "blocked",
            Self::Stale => "stale",
            Self::Deprecated => "deprecated",
            Self::NeedsRebuild => "needs_rebuild",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPageGapV1 {
    pub page_node_key: String,
    pub status: String,
    pub reason_code: String,
    pub missing_topic: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditorialPageAdmissibilityInputV1 {
    pub page_node_key: String,
    pub revision_id: String,
    pub lifecycle: EditorialPageLifecycleV1,
    pub canonical_slug: String,
    pub canonical_url_path: String,
    pub required_roles: Vec<String>,
    pub support: Vec<seo_domain::draft_quality::operations::VerifiedSupportInput>,
    pub gaps: Vec<EditorialPageGapV1>,
    pub contract_assessment: EditorialContractAssessmentV1,
    pub quality_assessment: EditorialQualityAssessmentV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EditorialPageAdmissibilityFailureV1 {
    InvalidPage,
    InvalidBrief,
    InconsistentAssessment,
    InputLimitExceeded,
}

impl operation_protocol::OwnerFailureSchema for EditorialPageAdmissibilityFailureV1 {
    const SCHEMA_ID: &'static str = "editorial.page_admissibility_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl fmt::Display for EditorialPageAdmissibilityFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPage => write!(f, "invalid page identity or canonical path"),
            Self::InvalidBrief => write!(f, "required roles must be explicit and unique"),
            Self::InconsistentAssessment => write!(f, "inconsistent supplied assessment"),
            Self::InputLimitExceeded => write!(f, "page assessment exceeds collection limits"),
        }
    }
}

impl Error for EditorialPageAdmissibilityFailureV1 {}

pub struct AssessEditorialPageAdmissibility;

impl Operation for AssessEditorialPageAdmissibility {
    type Input = EditorialPageAdmissibilityInputV1;
    type Output = EditorialPageAdmissibilityOutputV1;
    type Failure = EditorialPageAdmissibilityFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "editorial.page_admissibility.check",
            "editorial.page_admissibility_input",
            "editorial.admissibility",
        )
    }
}

impl OwnerPureOperation for AssessEditorialPageAdmissibility {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        use seo_domain::editorial::VerifiedSupport;
        use seo_domain::page_readiness::{
            page_admissibility, ContentGap, PageAdmissibility, PageNode,
        };

        let contract = &input.contract_assessment;
        let quality = &input.quality_assessment;
        if input.required_roles.len() > 64
            || input.support.len() > 256
            || input.gaps.len() > 256
            || contract.missing_required_roles.len() > 64
            || contract.violations.len() > 256
            || quality.diagnostics.len() > 256
        {
            return Err(EditorialPageAdmissibilityFailureV1::InputLimitExceeded);
        }
        let valid_identity =
            |value: &str| !value.is_empty() && value.len() <= 256 && value.trim() == value;
        if !valid_identity(&input.page_node_key)
            || !valid_identity(&input.revision_id)
            || !valid_identity(&input.canonical_slug)
            || input.canonical_slug.contains('/')
            || !input.canonical_url_path.starts_with('/')
            || input.canonical_url_path.starts_with("//")
            || input.canonical_url_path.len() > 2048
            || input
                .canonical_url_path
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '\\'))
        {
            return Err(EditorialPageAdmissibilityFailureV1::InvalidPage);
        }
        let mut roles = BTreeSet::new();
        if input.required_roles.is_empty()
            || input
                .required_roles
                .iter()
                .any(|role| !canonical_editorial_role(role) || !roles.insert(role.as_str()))
        {
            return Err(EditorialPageAdmissibilityFailureV1::InvalidBrief);
        }
        let contract_pass = contract.status == EditorialContractStatusV1::StructurallyConsistent;
        let quality_pass = quality.status == EditorialQualityStatusV1::ConditionallyConsistent;
        if contract_pass
            != (contract.missing_required_roles.is_empty() && contract.violations.is_empty())
            || quality_pass != quality.diagnostics.is_empty()
            || (quality_pass && quality.unsupported_claims != 0)
            || contract
                .missing_required_roles
                .iter()
                .any(|role| !roles.contains(role.as_str()))
        {
            return Err(EditorialPageAdmissibilityFailureV1::InconsistentAssessment);
        }
        let support = input
            .support
            .iter()
            .map(|entry| VerifiedSupport {
                role_type: &entry.role_type,
                support_ref: &entry.support_ref,
                fragment_text: &entry.fragment_text,
                freshness_class: &entry.freshness_class,
                source_url: &entry.source_url,
            })
            .collect::<Vec<_>>();
        let gaps = input
            .gaps
            .iter()
            .map(|gap| ContentGap {
                page_node_key: &gap.page_node_key,
                status: &gap.status,
                reason_code: &gap.reason_code,
                missing_topic: &gap.missing_topic,
            })
            .collect::<Vec<_>>();
        let page = page_admissibility(
            PageNode {
                page_node_key: &input.page_node_key,
                lifecycle_state: input.lifecycle.as_str(),
                canonical_slug: &input.canonical_slug,
                canonical_url_path: &input.canonical_url_path,
            },
            &input.required_roles,
            &support,
            &gaps,
            true,
        );
        let mut issues = Vec::new();
        if !contract_pass {
            issues.push(EditorialPageAdmissibilityIssueV1::ContentContractNeedsRevision);
        }
        if !quality_pass {
            issues.push(EditorialPageAdmissibilityIssueV1::DraftQualityNeedsRevision);
        }
        let status = match page {
            PageAdmissibility::Retired => EditorialPageAdmissibilityStatusV1::Retired,
            PageAdmissibility::Blocked(detail) => {
                issues.push(EditorialPageAdmissibilityIssueV1::PagePolicyBlocked { detail });
                EditorialPageAdmissibilityStatusV1::Blocked
            }
            PageAdmissibility::Eligible if issues.is_empty() => {
                EditorialPageAdmissibilityStatusV1::ConditionallyEligible
            }
            PageAdmissibility::Eligible => EditorialPageAdmissibilityStatusV1::Blocked,
        };
        Ok(EditorialPageAdmissibilityOutputV1 {
            page_node_key: input.page_node_key.clone(),
            revision_id: input.revision_id.clone(),
            status,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            issues,
        })
    }
}
