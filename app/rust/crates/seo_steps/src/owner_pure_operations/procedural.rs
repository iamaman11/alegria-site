//! Independent procedural rule extraction from caller-supplied section and mentions.

use std::convert::Infallible;

use editorial_core::owner_pure_operations::pure_contract;
use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use runtime_models::RuleRoleType;
use schemars::JsonSchema;
use seo_domain::extraction::entity_spans::EntityMention;
use serde::{Deserialize, Serialize};

use crate::procedural_extraction_step;

// EX-04: only the semantic rule decision. The section read, durable journal,
// and any authorized Truth write are separate effect owners.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProceduralRulesInputV1 {
    pub section_id: String,
    pub raw_text: String,
    pub mentions: Vec<StrictEntityMentionV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StrictEntityMentionV1 {
    pub raw_text: String,
    pub entity_type: String,
    pub has_numeric: bool,
    pub is_central: bool,
    pub confidence: f32,
}

impl From<&StrictEntityMentionV1> for EntityMention {
    fn from(mention: &StrictEntityMentionV1) -> Self {
        Self {
            raw_text: mention.raw_text.clone(),
            entity_type: mention.entity_type.clone(),
            has_numeric: mention.has_numeric,
            is_central: mention.is_central,
            confidence: mention.confidence,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProceduralRuleV1 {
    pub rule_key: String,
    pub role_type: ProceduralRoleV1,
    pub numeric_tokens: Vec<String>,
    pub confidence: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProceduralRoleV1 {
    MustProvide,
    MustPay,
    MustSatisfy,
    Allows,
    Forbids,
    Timeline,
    DocumentRequired,
    EligibilityRule,
    FeeItem,
    TimelineItem,
    WhereToApply,
    AppointmentRule,
    FormRequired,
    Step,
}

impl From<RuleRoleType> for ProceduralRoleV1 {
    fn from(role: RuleRoleType) -> Self {
        match role {
            RuleRoleType::MustProvide => Self::MustProvide,
            RuleRoleType::MustPay => Self::MustPay,
            RuleRoleType::MustSatisfy => Self::MustSatisfy,
            RuleRoleType::Allows => Self::Allows,
            RuleRoleType::Forbids => Self::Forbids,
            RuleRoleType::Timeline => Self::Timeline,
            RuleRoleType::DocumentRequired => Self::DocumentRequired,
            RuleRoleType::EligibilityRule => Self::EligibilityRule,
            RuleRoleType::FeeItem => Self::FeeItem,
            RuleRoleType::TimelineItem => Self::TimelineItem,
            RuleRoleType::WhereToApply => Self::WhereToApply,
            RuleRoleType::AppointmentRule => Self::AppointmentRule,
            RuleRoleType::FormRequired => Self::FormRequired,
            RuleRoleType::Step => Self::Step,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProceduralRulesOutputV1 {
    pub rules: Vec<ProceduralRuleV1>,
    pub review_required: Vec<procedural_extraction_step::ProceduralReviewV1>,
}

pub struct ExtractProceduralRules;

impl Operation for ExtractProceduralRules {
    type Input = ProceduralRulesInputV1;
    type Output = ProceduralRulesOutputV1;
    type Failure = Infallible;

    fn contract() -> OperationContract {
        pure_contract(
            "seo_steps.extract_procedural_rules",
            "seo_steps.procedural_rules_input",
            "seo_steps.procedural_rules_output",
        )
    }
}

impl OwnerPureOperation for ExtractProceduralRules {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        let result = procedural_extraction_step::execute(
            &procedural_extraction_step::ProceduralExtractionInput {
                section_id: input.section_id.clone(),
                raw_text: input.raw_text.clone(),
                mentions: input.mentions.iter().map(EntityMention::from).collect(),
            },
        );
        Ok(ProceduralRulesOutputV1 {
            review_required: result.review_required,
            rules: result
                .rules
                .into_iter()
                .map(|rule| ProceduralRuleV1 {
                    rule_key: rule.rule_key,
                    role_type: rule.role_type.into(),
                    numeric_tokens: rule.numeric_tokens,
                    confidence: rule.confidence,
                })
                .collect(),
        })
    }
}
