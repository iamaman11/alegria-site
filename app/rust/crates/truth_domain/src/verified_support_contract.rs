//! Shared typed Knowledge read contract. No SEO runtime or provider transport.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef, PortId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeFailureV1 {
    InvalidQuery,
    InvalidMatches,
    InvalidMentions,
    MissingMatches,
    ForeignMatches,
    ProviderUnavailable,
    WireInvalid,
    ResultTooLarge,
    InvalidScope,
    InvalidSupport,
    ReadDenied,
    DatabaseUnavailable,
}

impl operation_protocol::OwnerFailureSchema for KnowledgeFailureV1 {
    const SCHEMA_ID: &'static str = "knowledge.failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for KnowledgeFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidQuery => "knowledge.invalid_query",
            Self::InvalidMatches => "knowledge.invalid_matches",
            Self::InvalidMentions => "knowledge.invalid_mentions",
            Self::MissingMatches => "knowledge.missing_matches",
            Self::ForeignMatches => "knowledge.foreign_matches",
            Self::ProviderUnavailable => "knowledge.provider_unavailable",
            Self::WireInvalid => "knowledge.wire_invalid",
            Self::ResultTooLarge => "knowledge.result_too_large",
            Self::InvalidScope => "knowledge.invalid_scope",
            Self::InvalidSupport => "knowledge.invalid_support",
            Self::ReadDenied => "knowledge.read_denied",
            Self::DatabaseUnavailable => "knowledge.database_unavailable",
        }
    }
}

impl fmt::Display for KnowledgeFailureV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
        formatter.write_str(self.public_code())
    }
}

impl std::error::Error for KnowledgeFailureV1 {}

fn artifact(id: &str) -> ArtifactSchema {
    ArtifactSchema {
        id: id.into(),
        revision: 1,
    }
}

pub fn contract(
    id: &str,
    owner: &str,
    inputs: &[(&str, &str)],
    output: (&str, &str),
    effect: Option<&str>,
) -> OperationContract {
    OperationContract {
        reference: OperationRef {
            id: id.into(),
            revision: 1,
        },
        owner: owner.into(),
        inputs: inputs
            .iter()
            .map(|(port, schema)| (PortId::from(*port), artifact(schema)))
            .collect(),
        outputs: BTreeMap::from([(PortId::from(output.0), artifact(output.1))]),
        invalidates: BTreeSet::new(),
        effects: effect.into_iter().map(EffectId::from).collect(),
        idempotency: if effect.is_some() {
            IdempotencyPolicy::AtMostOnce
        } else {
            IdempotencyPolicy::Pure
        },
    }
}

/// Read scope is independent of a prior extraction or planning operation.
/// The PostgreSQL owner must bind the context and tenant to its own login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedSupportScopeV1 {
    pub tenant_id: String,
    pub context_key: String,
    pub market: String,
    pub locale: String,
    pub country_code: String,
    pub visa_type: String,
    pub applicant_profile: String,
}

impl VerifiedSupportScopeV1 {
    pub fn validate(&self) -> Result<crate::site_scope::ValidatedSeoScope, KnowledgeFailureV1> {
        if !valid_identity(&self.tenant_id) || !valid_identity(&self.context_key) {
            return Err(KnowledgeFailureV1::InvalidScope);
        }
        let scope = crate::site_scope::derive_scope(
            &self.market,
            &self.locale,
            &self.country_code,
            &self.visa_type,
            &self.applicant_profile,
        )
        .map_err(|_| KnowledgeFailureV1::InvalidScope)?;
        if scope.market != self.market
            || scope.locale != self.locale
            || scope.country_code != self.country_code
            || scope.visa_type != self.visa_type
            || scope.applicant_profile != self.applicant_profile
        {
            return Err(KnowledgeFailureV1::InvalidScope);
        }
        Ok(scope)
    }
}

/// A read-only evidence projection, not a new verification or write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedSupportFactV1 {
    pub support_ref: String,
    pub role_type: String,
    pub fragment_text: String,
    pub source_label: String,
    pub source_url: String,
    pub source_tier: String,
    pub freshness_class: String,
    pub observed_at: String,
    pub valid_until: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SupportResolutionReasonV1 {
    ProfileExcluded,
    WaivedByException,
    RemovedByException,
    ProfileNotApplicable,
    UnresolvedExceptionCondition,
    UnresolvedExceptionOverride,
    UnresolvedConditionalApplicability,
    OverlappingProfileAndGlobalTruth,
}

impl SupportResolutionReasonV1 {
    pub fn from_code(code: &str) -> Result<Self, KnowledgeFailureV1> {
        match code {
            "profile_excluded" => Ok(Self::ProfileExcluded),
            "waived_by_exception" => Ok(Self::WaivedByException),
            "removed_by_exception" => Ok(Self::RemovedByException),
            "profile_not_applicable" => Ok(Self::ProfileNotApplicable),
            "unresolved_exception_condition" => Ok(Self::UnresolvedExceptionCondition),
            "unresolved_exception_override" => Ok(Self::UnresolvedExceptionOverride),
            "unresolved_conditional_applicability" => Ok(Self::UnresolvedConditionalApplicability),
            "overlapping_profile_and_global_truth" => Ok(Self::OverlappingProfileAndGlobalTruth),
            _ => Err(KnowledgeFailureV1::InvalidSupport),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedSupportDiagnosticV1 {
    pub rule_instance_id: String,
    pub reason: SupportResolutionReasonV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VerifiedSupportResultV1 {
    pub scope: VerifiedSupportScopeV1,
    pub scope_signature: String,
    pub as_of_date: String,
    pub facts: Vec<VerifiedSupportFactV1>,
    pub excluded_rules: Vec<VerifiedSupportDiagnosticV1>,
    pub unresolved_rules: Vec<VerifiedSupportDiagnosticV1>,
    pub applied_overrides: Vec<VerifiedSupportDiagnosticV1>,
}

impl VerifiedSupportResultV1 {
    pub fn validate_for(&self, scope: &VerifiedSupportScopeV1) -> Result<(), KnowledgeFailureV1> {
        let validated = scope.validate()?;
        if &self.scope != scope
            || self.scope_signature != validated.scope_signature
            || self.as_of_date.trim().is_empty()
        {
            return Err(KnowledgeFailureV1::InvalidSupport);
        }
        let mut ids = BTreeSet::new();
        if self.facts.iter().any(|fact| {
            fact.support_ref.trim().is_empty()
                || fact.role_type.trim().is_empty()
                || fact.fragment_text.trim().is_empty()
                || fact.source_url.trim().is_empty()
                || fact.freshness_class != "fresh"
                || !ids.insert(fact.support_ref.as_str())
        }) {
            return Err(KnowledgeFailureV1::InvalidSupport);
        }
        if self
            .excluded_rules
            .iter()
            .chain(&self.unresolved_rules)
            .any(|rule| ids.contains(rule.rule_instance_id.as_str()))
        {
            return Err(KnowledgeFailureV1::InvalidSupport);
        }
        Ok(())
    }
}

pub struct LoadVerifiedRules;

impl Operation for LoadVerifiedRules {
    type Input = VerifiedSupportScopeV1;
    type Output = VerifiedSupportResultV1;
    type Failure = KnowledgeFailureV1;

    fn contract() -> OperationContract {
        contract(
            "knowledge.verified_rules.load",
            "postgres_truth",
            &[("scope", "knowledge.support_scope")],
            ("support", "knowledge.verified_support"),
            Some("postgres.verified_support.read"),
        )
    }
}

fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0')
}

fn valid_identity(value: &str) -> bool {
    valid_text(value) && value == value.trim() && !value.chars().any(char::is_control)
}
