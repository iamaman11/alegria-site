//! Independent Knowledge operations: retrieval is an external effect,
//! canonical enrichment is a pure decision. Neither grants Truth authority.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef,
    OwnerPureOperation, PortId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::canonical_mapping::{
    resolve_vector_candidates, CanonicalMappingOutput, CanonicalVectorCandidate, MappingResult,
    MatchingStage,
};

// A single invocation may issue at most this many provider queries; the
// existing retrieval policy searches five candidates and reranks up to three.
pub const MAX_CANONICAL_QUERY_TEXTS: usize = 32;
pub const MAX_CANONICAL_CANDIDATES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateQueryV1 {
    pub texts: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CandidateRankingV1 {
    Dense,
    Reranked,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateHitV1 {
    pub canonical_key: String,
    pub score: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateGroupV1 {
    pub text: String,
    pub ranking: CandidateRankingV1,
    pub candidates: Vec<CandidateHitV1>,
}

/// Provider identity is diagnostic metadata, not a claim that external input
/// has been authenticated. The actual owner receipt must pin this payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateMatchesV1 {
    pub collection: String,
    pub embedding_model: String,
    pub groups: Vec<CandidateGroupV1>,
}

/// The Rust evaluator assembles these two values only after their separate
/// artifact ports have been checked. This is not a wrapper artifact schema.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CanonicalEnrichmentInputV1 {
    pub mentions: CanonicalMappingOutput,
    pub matches: CandidateMatchesV1,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CanonicalEnrichedMappingV1 {
    pub mappings: Vec<MappingResult>,
}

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

impl fmt::Display for KnowledgeFailureV1 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = match self {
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
        };
        formatter.write_str(code)
    }
}

impl std::error::Error for KnowledgeFailureV1 {}

fn artifact(id: &str) -> ArtifactSchema {
    ArtifactSchema {
        id: id.into(),
        revision: 1,
    }
}

fn contract(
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

pub struct SearchCanonicalVectorCandidates;

impl Operation for SearchCanonicalVectorCandidates {
    type Input = CandidateQueryV1;
    type Output = CandidateMatchesV1;
    type Failure = KnowledgeFailureV1;

    fn contract() -> OperationContract {
        contract(
            "knowledge.vector_candidates.search",
            "knowledge_vector",
            &[("query", "knowledge.candidate_query")],
            ("matches", "knowledge.candidate_matches"),
            Some("knowledge.vector_candidates.search"),
        )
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
    pub fn validate(&self) -> Result<crate::identity::ValidatedSeoScope, KnowledgeFailureV1> {
        if !valid_identity(&self.tenant_id) || !valid_identity(&self.context_key) {
            return Err(KnowledgeFailureV1::InvalidScope);
        }
        let scope = crate::identity::derive_scope(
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

pub struct EnrichCanonicalMappings;

impl Operation for EnrichCanonicalMappings {
    type Input = CanonicalEnrichmentInputV1;
    type Output = CanonicalEnrichedMappingV1;
    type Failure = KnowledgeFailureV1;

    fn contract() -> OperationContract {
        contract(
            "knowledge.canonical_enrich",
            "semantic_extraction",
            &[
                ("mentions", "semantic.canonical_mapping_output"),
                ("matches", "knowledge.candidate_matches"),
            ],
            ("mapping", "knowledge.enriched_mapping"),
            None,
        )
    }
}

fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0')
}

fn valid_identity(value: &str) -> bool {
    valid_text(value) && value == value.trim() && !value.chars().any(char::is_control)
}

fn valid_canonical_key(value: &str) -> bool {
    valid_identity(value) && !value.starts_with("candidate:")
}

impl CandidateQueryV1 {
    pub fn validate(&self) -> Result<(), KnowledgeFailureV1> {
        let mut texts = BTreeSet::new();
        if self.texts.is_empty()
            || self.texts.len() > MAX_CANONICAL_QUERY_TEXTS
            || self
                .texts
                .iter()
                .any(|text| !valid_text(text) || !texts.insert(text.as_str()))
        {
            return Err(KnowledgeFailureV1::InvalidQuery);
        }
        Ok(())
    }
}

impl CandidateMatchesV1 {
    pub fn validate(&self) -> Result<(), KnowledgeFailureV1> {
        if !valid_identity(&self.collection)
            || !valid_identity(&self.embedding_model)
            || self.groups.len() > MAX_CANONICAL_QUERY_TEXTS
        {
            return Err(KnowledgeFailureV1::InvalidMatches);
        }
        let mut texts = BTreeSet::new();
        for group in &self.groups {
            let mut keys = BTreeSet::new();
            if !valid_text(&group.text)
                || !texts.insert(group.text.as_str())
                || group.candidates.len() > MAX_CANONICAL_CANDIDATES
                || group.candidates.iter().any(|hit| {
                    !valid_canonical_key(&hit.canonical_key)
                        || !(0.0..=1.0).contains(&hit.score)
                        || !keys.insert(hit.canonical_key.as_str())
                })
                || group
                    .candidates
                    .windows(2)
                    .any(|pair| pair[0].score < pair[1].score)
            {
                return Err(KnowledgeFailureV1::InvalidMatches);
            }
        }
        Ok(())
    }

    pub fn validate_for(&self, query: &CandidateQueryV1) -> Result<(), KnowledgeFailureV1> {
        query.validate()?;
        self.validate()?;
        if self
            .groups
            .iter()
            .map(|group| &group.text)
            .ne(query.texts.iter())
        {
            return Err(KnowledgeFailureV1::InvalidMatches);
        }
        Ok(())
    }
}

/// Validate the exact output shape of the symbolic stage, not a previously
/// enriched result supplied as a new candidate. Non-vector aliases are never
/// overridden. This does not certify external semantic provenance.
pub fn unresolved_texts(
    mentions: &CanonicalMappingOutput,
) -> Result<BTreeSet<&str>, KnowledgeFailureV1> {
    let mut unresolved = BTreeSet::new();
    for mapping in &mentions.mappings {
        if !valid_text(&mapping.raw_text)
            || !(0.0..=1.0).contains(&mapping.confidence)
            || mapping.qdrant_score.is_some()
        {
            return Err(KnowledgeFailureV1::InvalidMentions);
        }
        let expected = match mapping.matching_stage {
            MatchingStage::TypedEntity => ("typed_entity", "typed_entity"),
            MatchingStage::ExactAlias => ("alias", "exact_alias"),
            MatchingStage::NormalizedAlias => ("alias", "normalized_alias"),
            MatchingStage::LexiconToken => ("lexicon_token", "lexicon_token"),
            MatchingStage::VectorQdrant => {
                if mapping.mapping_type != "vector_required"
                    || mapping.match_method != "vector_qdrant_required"
                    || !mapping.needs_hitl
                    || mapping.confidence != 0.0
                {
                    return Err(KnowledgeFailureV1::InvalidMentions);
                }
                unresolved.insert(mapping.raw_text.as_str());
                continue;
            }
        };
        if mapping.mapping_type != expected.0
            || mapping.match_method != expected.1
            || mapping.needs_hitl
            || !mapping
                .canonical_key
                .as_deref()
                .is_some_and(valid_canonical_key)
        {
            return Err(KnowledgeFailureV1::InvalidMentions);
        }
    }
    Ok(unresolved)
}

impl OwnerPureOperation for EnrichCanonicalMappings {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        input.matches.validate()?;
        let expected = unresolved_texts(&input.mentions)?;
        let groups: BTreeMap<_, _> = input
            .matches
            .groups
            .iter()
            .map(|group| (group.text.as_str(), group))
            .collect();
        if expected.iter().any(|text| !groups.contains_key(text)) {
            return Err(KnowledgeFailureV1::MissingMatches);
        }
        if groups.keys().any(|text| !expected.contains(text)) {
            return Err(KnowledgeFailureV1::ForeignMatches);
        }
        let mappings = input
            .mentions
            .mappings
            .iter()
            .map(|mapping| {
                let Some(group) = groups.get(mapping.raw_text.as_str()) else {
                    return mapping.clone();
                };
                let candidates = group
                    .candidates
                    .iter()
                    .map(|hit| CanonicalVectorCandidate {
                        canonical_key: Some(hit.canonical_key.clone()),
                        score: hit.score,
                    })
                    .collect::<Vec<_>>();
                resolve_vector_candidates(mapping, &candidates)
            })
            .collect();
        Ok(CanonicalEnrichedMappingV1 { mappings })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical_mapping::{map_mentions, MentionForMapping};

    fn input() -> CanonicalEnrichmentInputV1 {
        let mentions = ["паспорт", "unknown credential", "unknown credential"]
            .into_iter()
            .map(|raw_text| MentionForMapping {
                raw_text: raw_text.into(),
                entity_type: "concept".into(),
            })
            .collect::<Vec<_>>();
        CanonicalEnrichmentInputV1 {
            mentions: map_mentions(&mentions),
            matches: CandidateMatchesV1 {
                collection: "kb_canonical_4".into(),
                embedding_model: "voyage-4-large".into(),
                groups: vec![CandidateGroupV1 {
                    text: "unknown credential".into(),
                    ranking: CandidateRankingV1::Reranked,
                    candidates: vec![
                        CandidateHitV1 {
                            canonical_key: "credential".into(),
                            score: 0.94,
                        },
                        CandidateHitV1 {
                            canonical_key: "other".into(),
                            score: 0.80,
                        },
                    ],
                }],
            },
        }
    }

    #[test]
    fn exact_independent_ports_and_existing_decision_policy() {
        let search = SearchCanonicalVectorCandidates::contract();
        let enrich = EnrichCanonicalMappings::contract();
        assert_eq!(
            search.outputs[&"matches".into()],
            enrich.inputs[&"matches".into()]
        );
        assert_eq!(enrich.inputs.len(), 2);
        assert!(enrich.effects.is_empty());
        assert_eq!(search.idempotency, IdempotencyPolicy::AtMostOnce);
        let value = input();
        let result = EnrichCanonicalMappings::evaluate(&value).unwrap();
        assert_eq!(result.mappings.len(), 3);
        assert_eq!(
            result.mappings[0].canonical_key.as_deref(),
            Some("passport")
        );
        for mapping in &result.mappings[1..] {
            assert_eq!(mapping.canonical_key.as_deref(), Some("credential"));
            assert!(!mapping.needs_hitl);
        }
    }

    #[test]
    fn empty_hits_are_a_real_unresolved_result_not_missing_coverage() {
        let mut value = input();
        value.matches.groups[0].candidates.clear();
        let result = EnrichCanonicalMappings::evaluate(&value).unwrap();
        assert!(result.mappings[1].needs_hitl);
        assert!(result.mappings[1].canonical_key.is_none());
        value.matches.groups.clear();
        assert_eq!(
            EnrichCanonicalMappings::evaluate(&value).unwrap_err(),
            KnowledgeFailureV1::MissingMatches
        );
    }

    #[test]
    fn foreign_duplicate_unordered_and_nonfinite_results_are_rejected() {
        let mut value = input();
        let mut extra = value.matches.groups[0].clone();
        extra.text = "different text".into();
        value.matches.groups.push(extra);
        assert_eq!(
            EnrichCanonicalMappings::evaluate(&value).unwrap_err(),
            KnowledgeFailureV1::ForeignMatches
        );
        let mut value = input();
        value.matches.groups[0].candidates.reverse();
        assert_eq!(
            EnrichCanonicalMappings::evaluate(&value).unwrap_err(),
            KnowledgeFailureV1::InvalidMatches
        );
        let mut value = input();
        value.matches.groups[0].candidates[1].score = f32::NAN;
        assert!(EnrichCanonicalMappings::evaluate(&value).is_err());
        let mut value = input();
        value.matches.groups[0].candidates[1].canonical_key = "credential".into();
        assert!(EnrichCanonicalMappings::evaluate(&value).is_err());
    }

    #[test]
    fn query_and_returned_groups_are_exact() {
        let value = input();
        let mut query = CandidateQueryV1 {
            texts: vec!["unknown credential".into()],
        };
        assert!(value.matches.validate_for(&query).is_ok());
        query.texts[0].push(' ');
        assert!(value.matches.validate_for(&query).is_err());
        query.texts.push(query.texts[0].clone());
        assert_eq!(query.validate(), Err(KnowledgeFailureV1::InvalidQuery));
    }

    #[test]
    fn verified_support_scope_is_canonical_and_has_a_read_effect_only() {
        let mut scope = VerifiedSupportScopeV1 {
            tenant_id: "tenant-1".into(),
            context_key: "es:tourist:by".into(),
            market: "alegria".into(),
            locale: "ru-RU".into(),
            country_code: "ES".into(),
            visa_type: "tourist".into(),
            applicant_profile: "standard".into(),
        };
        let canonical = scope.validate().unwrap();
        assert_eq!(canonical.applicant_profile, "standard");
        let operation = LoadVerifiedRules::contract();
        assert_eq!(operation.inputs.len(), 1);
        assert!(operation.invalidates.is_empty());
        assert_eq!(
            operation.effects,
            BTreeSet::from([EffectId::from("postgres.verified_support.read")])
        );
        scope.applicant_profile = " Standard ".into();
        assert!(scope.validate().is_err());
        assert!(SupportResolutionReasonV1::from_code("unknown_reason").is_err());
    }

    #[test]
    fn previously_enriched_mapping_is_not_symbolic_input() {
        let mut value = input();
        value.mentions.mappings[1].qdrant_score = Some(0.94);
        assert_eq!(
            EnrichCanonicalMappings::evaluate(&value).unwrap_err(),
            KnowledgeFailureV1::InvalidMentions
        );
    }
}
