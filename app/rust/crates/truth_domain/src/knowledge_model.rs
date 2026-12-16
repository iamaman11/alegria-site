//! Subject-neutral, provider-free authored knowledge contracts.
//! These types describe proposed knowledge, not source authority or a persisted
//! verification verdict. The PG owner must revalidate actual state and evidence
//! before any authoritative write.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::operations::{FactApplicabilityV1, FactSourceV1};
use crate::site_scope::TopicContextIdentity;

const MAX_KEY_BYTES: usize = 64;
const MAX_SCHEMA_ITEMS: usize = 256;
const MAX_TEXT_BYTES: usize = 16_384;
const MAX_EVIDENCE_BYTES: usize = 262_144;
const MAX_DECIMAL_SCALE: u8 = 9;

pub(crate) fn key_valid(value: &str) -> bool {
    (1..=MAX_KEY_BYTES).contains(&value.len())
        && value
            .as_bytes()
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

fn text_valid(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_bytes && !value.contains('\0')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeScopeV1 {
    pub tenant_id: String,
    pub site_key: String,
    pub topic_key: String,
}

impl KnowledgeScopeV1 {
    pub fn valid_for(&self, tenant_id: &str) -> bool {
        self.tenant_id == tenant_id
            && !self.tenant_id.is_empty()
            && self.tenant_id.len() <= 128
            && self.tenant_id.trim() == self.tenant_id
            && !self.tenant_id.chars().any(char::is_control)
            && TopicContextIdentity::new(&self.site_key, &self.topic_key).is_ok()
    }
}

/// Exact base-10 representation. Trailing zeroes are noncanonical rather than
/// introducing floating-point equality or silent rounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DecimalV1 {
    pub coefficient: i64,
    pub scale: u8,
}

impl DecimalV1 {
    pub fn is_canonical(self) -> bool {
        self.scale <= MAX_DECIMAL_SCALE && (self.scale == 0 || self.coefficient % 10 != 0)
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct CalendarDateV1 {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

impl CalendarDateV1 {
    pub fn is_valid(self) -> bool {
        if !(1..=9999).contains(&self.year) {
            return false;
        }
        let leap = self.year % 4 == 0 && (self.year % 100 != 0 || self.year % 400 == 0);
        let days = match self.month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return false,
        };
        (1..=days).contains(&self.day)
    }
}

/// A half-open calendar interval: start inclusive, end exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CalendarIntervalV1 {
    pub start: CalendarDateV1,
    pub end_exclusive: CalendarDateV1,
}

impl CalendarIntervalV1 {
    pub fn is_valid(self) -> bool {
        self.start.is_valid() && self.end_exclusive.is_valid() && self.start < self.end_exclusive
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClaimValidityV1 {
    Timeless,
    Interval { interval: CalendarIntervalV1 },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityRefV1 {
    pub entity_key: String,
    pub entity_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KnowledgeValueTypeV1 {
    Text,
    Boolean,
    Integer,
    Decimal,
    Quantity { unit_key: String },
    Date,
    DateInterval,
    Entity { entity_type: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KnowledgeValueV1 {
    Text { value: String },
    Boolean { value: bool },
    Integer { value: i64 },
    Decimal { value: DecimalV1 },
    Quantity { value: DecimalV1, unit_key: String },
    Date { value: CalendarDateV1 },
    DateInterval { value: CalendarIntervalV1 },
    Entity { value: EntityRefV1 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CardinalityV1 {
    Single,
    Multiple,
}

/// A named unit, not an instruction to guess a conversion. This revision
/// admits only the predicate's declared canonical unit; exact conversion
/// policies must be explicitly supplied before heterogeneous units compare.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnitSpecV1 {
    pub key: String,
    pub dimension_key: String,
}

/// A finite authored set of mutually exclusive values for one dimension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicabilityDimensionV1 {
    pub key: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PredicateSpecV1 {
    pub key: String,
    pub subject_type: String,
    pub value_type: KnowledgeValueTypeV1,
    pub cardinality: CardinalityV1,
    pub applicability_dimensions: Vec<String>,
    pub global_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeSchemaV1 {
    pub scope: KnowledgeScopeV1,
    pub schema_key: String,
    pub revision: u64,
    pub entity_types: Vec<String>,
    pub units: Vec<UnitSpecV1>,
    pub applicability_dimensions: Vec<ApplicabilityDimensionV1>,
    pub predicates: Vec<PredicateSpecV1>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SchemaIssueCodeV1 {
    InvalidScope,
    InvalidIdentity,
    InvalidRevision,
    CollectionLimit,
    EmptyCollection,
    DuplicateIdentity,
    UnknownEntityType,
    UnknownUnit,
    UnknownDimension,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchemaIssueV1 {
    pub code: SchemaIssueCodeV1,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchemaAssessmentV1 {
    pub issues: Vec<SchemaIssueV1>,
}

impl SchemaAssessmentV1 {
    pub fn is_valid(&self) -> bool {
        self.issues.is_empty()
    }
}

fn schema_issue(issues: &mut Vec<SchemaIssueV1>, code: SchemaIssueCodeV1, path: String) {
    issues.push(SchemaIssueV1 { code, path });
}

fn inspect_keys<'a>(
    keys: impl Iterator<Item = &'a str>,
    path: &str,
    required: bool,
    issues: &mut Vec<SchemaIssueV1>,
) -> BTreeSet<&'a str> {
    let mut seen = BTreeSet::new();
    let mut count = 0;
    for (index, key) in keys.enumerate() {
        count += 1;
        if count > MAX_SCHEMA_ITEMS {
            schema_issue(issues, SchemaIssueCodeV1::CollectionLimit, path.to_owned());
            break;
        }
        if !key_valid(key) {
            schema_issue(
                issues,
                SchemaIssueCodeV1::InvalidIdentity,
                format!("{path}[{index}]"),
            );
        }
        if !seen.insert(key) {
            schema_issue(
                issues,
                SchemaIssueCodeV1::DuplicateIdentity,
                format!("{path}[{index}]"),
            );
        }
    }
    if required && count == 0 {
        schema_issue(issues, SchemaIssueCodeV1::EmptyCollection, path.to_owned());
    }
    seen
}

/// Pure structural assessment; tenant equality is checked against an
/// explicit input, not a claim that the caller is authenticated.
pub fn assess_schema(schema: &KnowledgeSchemaV1, tenant_id: &str) -> SchemaAssessmentV1 {
    use SchemaIssueCodeV1 as Issue;

    let mut issues = Vec::new();
    if !schema.scope.valid_for(tenant_id) {
        schema_issue(&mut issues, Issue::InvalidScope, "scope".into());
    }
    if !key_valid(&schema.schema_key) {
        schema_issue(&mut issues, Issue::InvalidIdentity, "schema_key".into());
    }
    if schema.revision == 0 {
        schema_issue(&mut issues, Issue::InvalidRevision, "revision".into());
    }
    let entity_types = inspect_keys(
        schema.entity_types.iter().map(String::as_str),
        "entity_types",
        true,
        &mut issues,
    );
    let units = inspect_keys(
        schema.units.iter().map(|unit| unit.key.as_str()),
        "units",
        false,
        &mut issues,
    );
    let dimensions = inspect_keys(
        schema
            .applicability_dimensions
            .iter()
            .map(|dimension| dimension.key.as_str()),
        "applicability_dimensions",
        false,
        &mut issues,
    );
    inspect_keys(
        schema
            .predicates
            .iter()
            .map(|predicate| predicate.key.as_str()),
        "predicates",
        true,
        &mut issues,
    );
    for (index, unit) in schema.units.iter().take(MAX_SCHEMA_ITEMS).enumerate() {
        if !key_valid(&unit.dimension_key) {
            schema_issue(
                &mut issues,
                Issue::InvalidIdentity,
                format!("units[{index}].dimension_key"),
            );
        }
    }
    for (index, dimension) in schema
        .applicability_dimensions
        .iter()
        .take(MAX_SCHEMA_ITEMS)
        .enumerate()
    {
        inspect_keys(
            dimension.values.iter().map(String::as_str),
            &format!("applicability_dimensions[{index}].values"),
            true,
            &mut issues,
        );
    }
    for (index, predicate) in schema.predicates.iter().take(MAX_SCHEMA_ITEMS).enumerate() {
        let path = format!("predicates[{index}]");
        if !entity_types.contains(predicate.subject_type.as_str()) {
            schema_issue(
                &mut issues,
                Issue::UnknownEntityType,
                format!("{path}.subject_type"),
            );
        }
        match &predicate.value_type {
            KnowledgeValueTypeV1::Quantity { unit_key } if !units.contains(unit_key.as_str()) => {
                schema_issue(
                    &mut issues,
                    Issue::UnknownUnit,
                    format!("{path}.value_type"),
                );
            }
            KnowledgeValueTypeV1::Entity { entity_type }
                if !entity_types.contains(entity_type.as_str()) =>
            {
                schema_issue(
                    &mut issues,
                    Issue::UnknownEntityType,
                    format!("{path}.value_type"),
                );
            }
            _ => {}
        }
        let allowed = inspect_keys(
            predicate
                .applicability_dimensions
                .iter()
                .map(String::as_str),
            &format!("{path}.applicability_dimensions"),
            !predicate.global_allowed,
            &mut issues,
        );
        for key in allowed {
            if !dimensions.contains(key) {
                schema_issue(
                    &mut issues,
                    Issue::UnknownDimension,
                    format!("{path}.applicability_dimensions:{key}"),
                );
            }
        }
    }
    SchemaAssessmentV1 { issues }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeClaimV1 {
    pub claim_key: String,
    pub scope: KnowledgeScopeV1,
    pub schema_key: String,
    pub schema_revision: u64,
    pub subject: EntityRefV1,
    pub predicate_key: String,
    pub value: KnowledgeValueV1,
    pub applicability: FactApplicabilityV1,
    pub validity: ClaimValidityV1,
    pub evidence: ClaimEvidenceV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimEvidenceV1 {
    pub source: FactSourceV1,
    pub section_content_hash: String,
    pub quote: String,
    pub byte_start: usize,
    pub byte_end: usize,
}

/// Caller-provided bytes. An exact hash and span are necessary but do not
/// authenticate the source or establish that a quote entails a proposition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EvidenceSectionV1 {
    pub scope: KnowledgeScopeV1,
    pub source: FactSourceV1,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimIssueCodeV1 {
    InvalidSchema,
    InvalidIdentity,
    ScopeMismatch,
    SchemaRevisionMismatch,
    UnknownPredicate,
    SubjectTypeMismatch,
    ValueTypeMismatch,
    InvalidValue,
    UnitMismatch,
    InvalidApplicability,
    UnknownApplicability,
    InvalidValidity,
    UnknownValidity,
    InvalidSourceIdentity,
    EvidenceMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimAssessmentStatusV1 {
    StructurallyValid,
    NeedsReview,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimAssessmentV1 {
    pub claim_key: String,
    pub status: ClaimAssessmentStatusV1,
    pub issues: Vec<ClaimIssueCodeV1>,
}

pub(crate) fn entity_valid(entity: &EntityRefV1) -> bool {
    key_valid(&entity.entity_key) && key_valid(&entity.entity_type)
}

fn value_issue(
    value: &KnowledgeValueV1,
    expected: &KnowledgeValueTypeV1,
) -> Option<ClaimIssueCodeV1> {
    use ClaimIssueCodeV1 as Issue;
    use KnowledgeValueTypeV1 as Type;
    use KnowledgeValueV1 as Value;

    let valid = match (value, expected) {
        (Value::Text { value }, Type::Text) => text_valid(value, MAX_TEXT_BYTES),
        (Value::Boolean { .. }, Type::Boolean) | (Value::Integer { .. }, Type::Integer) => true,
        (Value::Decimal { value }, Type::Decimal) => value.is_canonical(),
        (
            Value::Quantity { value, unit_key },
            Type::Quantity {
                unit_key: expected_unit,
            },
        ) => {
            if unit_key != expected_unit {
                return Some(Issue::UnitMismatch);
            }
            value.is_canonical()
        }
        (Value::Date { value }, Type::Date) => value.is_valid(),
        (Value::DateInterval { value }, Type::DateInterval) => value.is_valid(),
        (Value::Entity { value }, Type::Entity { entity_type }) => {
            if &value.entity_type != entity_type {
                return Some(Issue::ValueTypeMismatch);
            }
            entity_valid(value)
        }
        _ => return Some(Issue::ValueTypeMismatch),
    };
    (!valid).then_some(Issue::InvalidValue)
}

pub(crate) fn applicability_issue(
    applicability: &FactApplicabilityV1,
    predicate: &PredicateSpecV1,
    schema: &KnowledgeSchemaV1,
) -> Option<ClaimIssueCodeV1> {
    use ClaimIssueCodeV1 as Issue;
    match applicability {
        FactApplicabilityV1::Unknown => Some(Issue::UnknownApplicability),
        FactApplicabilityV1::Global => {
            (!predicate.global_allowed).then_some(Issue::InvalidApplicability)
        }
        FactApplicabilityV1::Scoped { dimensions } => {
            if dimensions.is_empty()
                || dimensions.len() > MAX_SCHEMA_ITEMS
                || dimensions.iter().any(|(key, value)| {
                    !predicate.applicability_dimensions.contains(key)
                        || !schema.applicability_dimensions.iter().any(|dimension| {
                            &dimension.key == key && dimension.values.contains(value)
                        })
                })
            {
                Some(Issue::InvalidApplicability)
            } else {
                None
            }
        }
    }
}

fn source_identity_valid(source: &FactSourceV1) -> bool {
    source.reference_valid()
}

impl ClaimEvidenceV1 {
    pub fn reference_valid(&self) -> bool {
        source_identity_valid(&self.source)
            && self.section_content_hash.len() == 64
            && self
                .section_content_hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && text_valid(&self.quote, MAX_TEXT_BYTES)
            && self.byte_start < self.byte_end
            && self.byte_end <= MAX_EVIDENCE_BYTES
            && self.byte_end - self.byte_start == self.quote.len()
    }
}

/// Exact byte evidence validation shared by claims and independent fragment
/// judgments. It does not establish semantic truth or source authority.
pub fn evidence_matches_section(evidence: &ClaimEvidenceV1, section: &EvidenceSectionV1) -> bool {
    evidence.reference_valid()
        && evidence.source == section.source
        && text_valid(&section.text, MAX_EVIDENCE_BYTES)
        && section.text.get(evidence.byte_start..evidence.byte_end) == Some(evidence.quote.as_str())
        && blake3::hash(section.text.as_bytes()).to_hex().as_str() == evidence.section_content_hash
}

pub fn assess_claim(
    schema: &KnowledgeSchemaV1,
    claim: &KnowledgeClaimV1,
    section: &EvidenceSectionV1,
    tenant_id: &str,
) -> ClaimAssessmentV1 {
    use ClaimIssueCodeV1 as Issue;

    let mut issues = Vec::new();
    if !assess_schema(schema, tenant_id).is_valid() {
        issues.push(Issue::InvalidSchema);
    }
    if !key_valid(&claim.claim_key) || !entity_valid(&claim.subject) {
        issues.push(Issue::InvalidIdentity);
    }
    if claim.scope != schema.scope || section.scope != schema.scope {
        issues.push(Issue::ScopeMismatch);
    }
    if claim.schema_key != schema.schema_key || claim.schema_revision != schema.revision {
        issues.push(Issue::SchemaRevisionMismatch);
    }
    if let Some(predicate) = schema
        .predicates
        .iter()
        .take(MAX_SCHEMA_ITEMS)
        .find(|predicate| predicate.key == claim.predicate_key)
    {
        if claim.subject.entity_type != predicate.subject_type {
            issues.push(Issue::SubjectTypeMismatch);
        }
        issues.extend(value_issue(&claim.value, &predicate.value_type));
        issues.extend(applicability_issue(&claim.applicability, predicate, schema));
    } else {
        issues.push(Issue::UnknownPredicate);
    }
    match &claim.validity {
        ClaimValidityV1::Unknown => issues.push(Issue::UnknownValidity),
        ClaimValidityV1::Interval { interval } if !interval.is_valid() => {
            issues.push(Issue::InvalidValidity);
        }
        _ => {}
    }
    let evidence = &claim.evidence;
    if !source_identity_valid(&evidence.source) || !source_identity_valid(&section.source) {
        issues.push(Issue::InvalidSourceIdentity);
    }
    if !evidence_matches_section(evidence, section) {
        issues.push(Issue::EvidenceMismatch);
    }
    let status = if issues
        .iter()
        .any(|issue| !matches!(issue, Issue::UnknownApplicability | Issue::UnknownValidity))
    {
        ClaimAssessmentStatusV1::Invalid
    } else if issues.is_empty() {
        ClaimAssessmentStatusV1::StructurallyValid
    } else {
        ClaimAssessmentStatusV1::NeedsReview
    };
    ClaimAssessmentV1 {
        claim_key: claim.claim_key.clone(),
        status,
        issues,
    }
}

/// Scope comparison is conservative. Different declared values of the same
/// finite dimension are disjoint; an unspecified dimension is not a wildcard
/// proof of actual applicability. Global means explicitly global.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimComparisonV1 {
    InvalidInput,
    DifferentIdentity,
    DisjointApplicability,
    DisjointValidity,
    NeedsReview,
    SameValue,
    DifferentValuesAllowed,
    SingleValueConflict,
}

pub fn compare_claims(
    schema: &KnowledgeSchemaV1,
    left: &KnowledgeClaimV1,
    left_section: &EvidenceSectionV1,
    right: &KnowledgeClaimV1,
    right_section: &EvidenceSectionV1,
    tenant_id: &str,
) -> ClaimComparisonV1 {
    let a = assess_claim(schema, left, left_section, tenant_id);
    let b = assess_claim(schema, right, right_section, tenant_id);
    if left_section.source == right_section.source && left_section.text != right_section.text {
        return ClaimComparisonV1::InvalidInput;
    }
    compare_assessed_claims(schema, left, a.status, right, b.status)
}

pub(crate) fn compare_assessed_claims(
    schema: &KnowledgeSchemaV1,
    left: &KnowledgeClaimV1,
    left_status: ClaimAssessmentStatusV1,
    right: &KnowledgeClaimV1,
    right_status: ClaimAssessmentStatusV1,
) -> ClaimComparisonV1 {
    if left.claim_key == right.claim_key {
        return ClaimComparisonV1::InvalidInput;
    }
    compare_distinct_assessed_claims(schema, left, left_status, right, right_status)
}

/// The durable owner may compare independently identified editions whose
/// local claim keys coincide. It must prove that they are distinct before
/// calling this helper. Authored claim sets still reject duplicate keys.
pub(crate) fn compare_distinct_assessed_claims(
    schema: &KnowledgeSchemaV1,
    left: &KnowledgeClaimV1,
    left_status: ClaimAssessmentStatusV1,
    right: &KnowledgeClaimV1,
    right_status: ClaimAssessmentStatusV1,
) -> ClaimComparisonV1 {
    use ClaimComparisonV1 as Comparison;
    if left_status == ClaimAssessmentStatusV1::Invalid
        || right_status == ClaimAssessmentStatusV1::Invalid
    {
        return Comparison::InvalidInput;
    }
    if left.subject != right.subject || left.predicate_key != right.predicate_key {
        return Comparison::DifferentIdentity;
    }
    if left_status == ClaimAssessmentStatusV1::NeedsReview
        || right_status == ClaimAssessmentStatusV1::NeedsReview
    {
        return Comparison::NeedsReview;
    }
    if let (
        FactApplicabilityV1::Scoped { dimensions: a },
        FactApplicabilityV1::Scoped { dimensions: b },
    ) = (&left.applicability, &right.applicability)
    {
        if a.iter()
            .any(|(key, value)| b.get(key).is_some_and(|other| other != value))
        {
            return Comparison::DisjointApplicability;
        }
        if a.keys().ne(b.keys()) {
            return Comparison::NeedsReview;
        }
    }
    if let (ClaimValidityV1::Interval { interval: a }, ClaimValidityV1::Interval { interval: b }) =
        (&left.validity, &right.validity)
    {
        if a.end_exclusive <= b.start || b.end_exclusive <= a.start {
            return Comparison::DisjointValidity;
        }
    }
    if left.value == right.value {
        return Comparison::SameValue;
    }
    match schema
        .predicates
        .iter()
        .find(|predicate| predicate.key == left.predicate_key)
        .map(|predicate| predicate.cardinality)
    {
        Some(CardinalityV1::Single) => Comparison::SingleValueConflict,
        Some(CardinalityV1::Multiple) => Comparison::DifferentValuesAllowed,
        None => Comparison::InvalidInput,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn scope() -> KnowledgeScopeV1 {
        KnowledgeScopeV1 {
            tenant_id: "tenant-a".into(),
            site_key: "furniture-shop".into(),
            topic_key: "dimensions".into(),
        }
    }

    fn schema() -> KnowledgeSchemaV1 {
        KnowledgeSchemaV1 {
            scope: scope(),
            schema_key: "products".into(),
            revision: 1,
            entity_types: vec!["table".into(), "material".into()],
            units: vec![UnitSpecV1 {
                key: "mm".into(),
                dimension_key: "length".into(),
            }],
            applicability_dimensions: vec![ApplicabilityDimensionV1 {
                key: "variant".into(),
                values: vec!["small".into(), "large".into()],
            }],
            predicates: vec![PredicateSpecV1 {
                key: "width".into(),
                subject_type: "table".into(),
                value_type: KnowledgeValueTypeV1::Quantity {
                    unit_key: "mm".into(),
                },
                cardinality: CardinalityV1::Single,
                applicability_dimensions: vec!["variant".into()],
                global_allowed: true,
            }],
        }
    }

    fn claim(key: &str, value: i64) -> (KnowledgeClaimV1, EvidenceSectionV1) {
        let text = format!("Ширина стола {value} мм.");
        let source = FactSourceV1 {
            source_key: "manufacturer".into(),
            snapshot_ref: format!("snapshot-{key}"),
            section_id: "dimensions".into(),
        };
        (
            KnowledgeClaimV1 {
                claim_key: key.into(),
                scope: scope(),
                schema_key: "products".into(),
                schema_revision: 1,
                subject: EntityRefV1 {
                    entity_key: "table-a".into(),
                    entity_type: "table".into(),
                },
                predicate_key: "width".into(),
                value: KnowledgeValueV1::Quantity {
                    value: DecimalV1 {
                        coefficient: value,
                        scale: 0,
                    },
                    unit_key: "mm".into(),
                },
                applicability: FactApplicabilityV1::Global,
                validity: ClaimValidityV1::Timeless,
                evidence: ClaimEvidenceV1 {
                    source: source.clone(),
                    section_content_hash: blake3::hash(text.as_bytes()).to_hex().to_string(),
                    quote: text.clone(),
                    byte_start: 0,
                    byte_end: text.len(),
                },
            },
            EvidenceSectionV1 {
                scope: scope(),
                source,
                text,
            },
        )
    }

    #[test]
    fn schema_rejects_duplicate_and_unknown_references() {
        let mut schema = schema();
        assert!(assess_schema(&schema, "tenant-a").is_valid());
        schema.predicates[0].value_type = KnowledgeValueTypeV1::Quantity {
            unit_key: "cm".into(),
        };
        schema.predicates.push(schema.predicates[0].clone());
        let report = assess_schema(&schema, "tenant-b");
        for code in [
            SchemaIssueCodeV1::InvalidScope,
            SchemaIssueCodeV1::DuplicateIdentity,
            SchemaIssueCodeV1::UnknownUnit,
        ] {
            assert!(report.issues.iter().any(|issue| issue.code == code));
        }
    }

    #[test]
    fn exact_evidence_and_unit_are_required_without_truth_promotion() {
        let schema = schema();
        let (mut claim, section) = claim("a", 1600);
        assert_eq!(
            assess_claim(&schema, &claim, &section, "tenant-a").status,
            ClaimAssessmentStatusV1::StructurallyValid
        );
        claim.evidence.byte_start = 1; // Inside the first Cyrillic character.
        claim.value = KnowledgeValueV1::Quantity {
            value: DecimalV1 {
                coefficient: 160,
                scale: 0,
            },
            unit_key: "cm".into(),
        };
        claim.schema_revision = 2;
        let result = assess_claim(&schema, &claim, &section, "tenant-a");
        assert_eq!(result.status, ClaimAssessmentStatusV1::Invalid);
        for issue in [
            ClaimIssueCodeV1::EvidenceMismatch,
            ClaimIssueCodeV1::UnitMismatch,
            ClaimIssueCodeV1::SchemaRevisionMismatch,
        ] {
            assert!(result.issues.contains(&issue));
        }
    }

    #[test]
    fn scope_and_time_are_not_inferred_from_missing_values() {
        let schema = schema();
        let (mut claim, mut section) = claim("a", 1600);
        claim.applicability = FactApplicabilityV1::Unknown;
        claim.validity = ClaimValidityV1::Unknown;
        assert_eq!(
            assess_claim(&schema, &claim, &section, "tenant-a").status,
            ClaimAssessmentStatusV1::NeedsReview
        );
        section.scope.site_key = "another-site".into();
        assert_eq!(
            assess_claim(&schema, &claim, &section, "tenant-a").status,
            ClaimAssessmentStatusV1::Invalid
        );
    }

    #[test]
    fn comparison_respects_cardinality_and_explicit_variant_disjointness() {
        let mut schema = schema();
        let (mut a, a_section) = claim("a", 1600);
        let (mut b, b_section) = claim("b", 1800);
        assert_eq!(
            compare_claims(&schema, &a, &a_section, &b, &b_section, "tenant-a"),
            ClaimComparisonV1::SingleValueConflict
        );
        schema.predicates[0].cardinality = CardinalityV1::Multiple;
        assert_eq!(
            compare_claims(&schema, &a, &a_section, &b, &b_section, "tenant-a"),
            ClaimComparisonV1::DifferentValuesAllowed
        );
        a.applicability = FactApplicabilityV1::Scoped {
            dimensions: BTreeMap::from([("variant".into(), "small".into())]),
        };
        b.applicability = FactApplicabilityV1::Scoped {
            dimensions: BTreeMap::from([("variant".into(), "large".into())]),
        };
        assert_eq!(
            compare_claims(&schema, &a, &a_section, &b, &b_section, "tenant-a"),
            ClaimComparisonV1::DisjointApplicability
        );
    }

    #[test]
    fn persisted_competitors_compare_same_key_across_distinct_editions() {
        use crate::knowledge_candidate_store::{
            assess_verified_competitors, KnowledgeCandidateCommitV1, VerifiedCompetitor,
            VerifiedKnowledgeFindingV1,
        };
        use crate::knowledge_editions::Edition;
        use crate::knowledge_schema_store::KnowledgeSchemaFailureV1;

        let schema = schema();
        let (left, _) = claim("same", 1600);
        let (mut right, _) = claim("other", 1800);
        right.claim_key = left.claim_key.clone();
        let request = |claim| KnowledgeCandidateCommitV1 {
            expected_revision: 0,
            revision: 1,
            dictionary_revision: 1,
            claim,
        };
        let de = Edition {
            market: Some("ch".into()),
            language: Some("de".into()),
        };
        let fr = Edition {
            market: Some("ch".into()),
            language: Some("fr".into()),
        };
        let mut candidate = request(left);
        let mut row = VerifiedCompetitor {
            edition: Some(fr),
            candidate: request(right),
            schema_matches: true,
        };
        let assess = |c: &KnowledgeCandidateCommitV1, r: &VerifiedCompetitor| {
            assess_verified_competitors(
                &schema,
                c,
                Some(&de),
                std::slice::from_ref(r),
                "tenant-a",
            )
        };
        assert_eq!(
            assess(&candidate, &row).unwrap(),
            vec![VerifiedKnowledgeFindingV1::CompetingKnowledge {
                claim_key: "same".into(),
                candidate_revision: 1,
                comparison: ClaimComparisonV1::SingleValueConflict,
            }]
        );
        assert_eq!(
            compare_assessed_claims(
                &schema,
                &candidate.claim,
                ClaimAssessmentStatusV1::StructurallyValid,
                &row.candidate.claim,
                ClaimAssessmentStatusV1::StructurallyValid,
            ),
            ClaimComparisonV1::InvalidInput
        );
        row.candidate.claim.value = candidate.claim.value.clone();
        assert!(assess(&candidate, &row).unwrap().is_empty());
        row.schema_matches = false;
        assert!(matches!(
            assess(&candidate, &row).unwrap().as_slice(),
            [VerifiedKnowledgeFindingV1::CompetingKnowledge {
                comparison: ClaimComparisonV1::NeedsReview,
                ..
            }]
        ));
        row.schema_matches = true;
        candidate.claim.applicability = FactApplicabilityV1::Scoped {
            dimensions: BTreeMap::from([("variant".into(), "small".into())]),
        };
        row.candidate.claim.applicability = FactApplicabilityV1::Scoped {
            dimensions: BTreeMap::from([("variant".into(), "large".into())]),
        };
        assert!(assess(&candidate, &row).unwrap().is_empty());
        row.edition = Some(de.clone());
        assert_eq!(
            assess(&candidate, &row),
            Err(KnowledgeSchemaFailureV1::ReceiptInvalid)
        );
    }

    #[test]
    fn decimal_calendar_and_interval_validation_are_exact() {
        assert!(DecimalV1 {
            coefficient: 125,
            scale: 2
        }
        .is_canonical());
        assert!(!DecimalV1 {
            coefficient: 120,
            scale: 2
        }
        .is_canonical());
        assert!(!DecimalV1 {
            coefficient: 1,
            scale: 10
        }
        .is_canonical());
        let date = |year, month, day| CalendarDateV1 { year, month, day };
        assert!(date(2024, 2, 29).is_valid());
        assert!(!date(1900, 2, 29).is_valid());
        assert!(!date(2026, 4, 31).is_valid());
        assert!(!CalendarIntervalV1 {
            start: date(2026, 1, 1),
            end_exclusive: date(2026, 1, 1)
        }
        .is_valid());
    }

    #[test]
    fn validity_windows_do_not_conflict_when_adjacent() {
        let schema = schema();
        let (mut a, a_section) = claim("a", 1600);
        let (mut b, b_section) = claim("b", 1800);
        let date = |day| CalendarDateV1 {
            year: 2026,
            month: 12,
            day,
        };
        a.validity = ClaimValidityV1::Interval {
            interval: CalendarIntervalV1 {
                start: date(1),
                end_exclusive: date(7),
            },
        };
        b.validity = ClaimValidityV1::Interval {
            interval: CalendarIntervalV1 {
                start: date(7),
                end_exclusive: date(9),
            },
        };
        assert_eq!(
            compare_claims(&schema, &a, &a_section, &b, &b_section, "tenant-a"),
            ClaimComparisonV1::DisjointValidity
        );
    }
}
