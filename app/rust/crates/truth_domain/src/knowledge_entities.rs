//! Authored entity identity and relations, independent of source verification.
//! No alias, label or declared relation confers Verified Truth.

use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::{
    assess_schema, entity_valid, key_valid, CardinalityV1, EntityRefV1, KnowledgeSchemaV1,
    KnowledgeScopeV1, KnowledgeValueTypeV1,
};

use crate::knowledge_schema_store::{
    KnowledgeSchemaFailureV1 as Failure, KnowledgeSchemaVersionV1,
};

const MAX_ENTITIES: usize = 256;
const MAX_ALIASES: usize = 32;
const MAX_RELATIONS: usize = 512;
const MAX_NAME_BYTES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredEntityV1 {
    pub identity: EntityRefV1,
    pub label: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthoredEntityRelationV1 {
    pub subject: EntityRefV1,
    pub predicate_key: String,
    pub object: EntityRefV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityDictionaryV1 {
    pub scope: KnowledgeScopeV1,
    pub schema_key: String,
    pub schema_revision: u64,
    pub revision: u64,
    pub entities: Vec<AuthoredEntityV1>,
    pub relations: Vec<AuthoredEntityRelationV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityDictionaryCommitRequestV1 {
    pub expected_revision: u64,
    pub dictionary: EntityDictionaryV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EntityDictionaryIssueV1 {
    InvalidScopeOrSchema,
    InvalidRevision,
    EntityLimit,
    RelationLimit,
    InvalidEntity,
    DuplicateEntityKey,
    InvalidAlias,
    DuplicateAlias,
    InvalidRelation,
    DuplicateRelation,
    CardinalityConflict,
    PreviousRevisionMismatch,
    EntityIdentityChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityDictionaryFindingV1 {
    pub code: EntityDictionaryIssueV1,
    pub path: String,
}

fn finding(
    findings: &mut Vec<EntityDictionaryFindingV1>,
    code: EntityDictionaryIssueV1,
    path: String,
) {
    findings.push(EntityDictionaryFindingV1 { code, path });
}

/// Normalization is intentionally limited to case and whitespace. It does
/// not transliterate, infer equivalence, or perform fuzzy entity merging.
fn normalized_name(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > MAX_NAME_BYTES || value.chars().any(char::is_control) {
        return None;
    }
    let name = value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!name.is_empty() && name.len() <= MAX_NAME_BYTES).then_some(name)
}

/// Validate a complete bounded revision against an explicitly supplied
/// schema. The persistence owner must supply the actual stored schema,
/// never a caller's assertion that the schema has been installed.
pub fn assess_dictionary(
    dictionary: &EntityDictionaryV1,
    schema: &KnowledgeSchemaV1,
    tenant: &str,
) -> Vec<EntityDictionaryFindingV1> {
    use EntityDictionaryIssueV1 as Issue;

    let mut findings = Vec::new();
    if dictionary.scope != schema.scope
        || dictionary.schema_key != schema.schema_key
        || dictionary.schema_revision != schema.revision
        || !assess_schema(schema, tenant).is_valid()
    {
        finding(&mut findings, Issue::InvalidScopeOrSchema, "schema".into());
        return findings;
    }
    if !(1..=i64::MAX as u64).contains(&dictionary.revision) {
        finding(&mut findings, Issue::InvalidRevision, "revision".into());
    }
    if dictionary.entities.len() > MAX_ENTITIES {
        finding(&mut findings, Issue::EntityLimit, "entities".into());
    }
    if dictionary.relations.len() > MAX_RELATIONS {
        finding(&mut findings, Issue::RelationLimit, "relations".into());
    }
    if !findings.is_empty() {
        return findings;
    }
    let mut entities = BTreeMap::new();
    for (index, entity) in dictionary.entities.iter().enumerate() {
        let path = format!("entities[{index}]");
        if !entity_valid(&entity.identity)
            || !schema.entity_types.contains(&entity.identity.entity_type)
            || normalized_name(&entity.label).is_none()
        {
            finding(&mut findings, Issue::InvalidEntity, path.clone());
        }
        if entities
            .insert(
                entity.identity.entity_key.as_str(),
                entity.identity.entity_type.as_str(),
            )
            .is_some()
        {
            finding(&mut findings, Issue::DuplicateEntityKey, path.clone());
        }
        if entity.aliases.len() > MAX_ALIASES {
            finding(
                &mut findings,
                Issue::InvalidAlias,
                format!("{path}.aliases"),
            );
            continue;
        }
        let mut aliases = BTreeSet::new();
        for (alias_index, alias) in entity.aliases.iter().enumerate() {
            let path = format!("{path}.aliases[{alias_index}]");
            match normalized_name(alias) {
                None => finding(&mut findings, Issue::InvalidAlias, path),
                Some(name) => {
                    if !aliases.insert(name) {
                        finding(&mut findings, Issue::DuplicateAlias, path);
                    }
                }
            }
        }
    }
    let mut relations = BTreeSet::new();
    let mut single = BTreeSet::new();
    for (index, relation) in dictionary.relations.iter().enumerate() {
        let path = format!("relations[{index}]");
        let subject = &relation.subject;
        let object = &relation.object;
        let predicate = schema
            .predicates
            .iter()
            .find(|predicate| predicate.key == relation.predicate_key);
        if !key_valid(&relation.predicate_key)
            || entities.get(subject.entity_key.as_str()) != Some(&subject.entity_type.as_str())
            || entities.get(object.entity_key.as_str()) != Some(&object.entity_type.as_str())
            || !predicate.is_some_and(|predicate| {
                predicate.subject_type == subject.entity_type
                    && predicate.global_allowed
                    && matches!(&predicate.value_type, KnowledgeValueTypeV1::Entity { entity_type }
                        if entity_type == &object.entity_type)
            })
        {
            finding(&mut findings, Issue::InvalidRelation, path);
            continue;
        }
        let key = (
            subject.entity_key.as_str(),
            relation.predicate_key.as_str(),
            object.entity_key.as_str(),
        );
        if !relations.insert(key) {
            finding(&mut findings, Issue::DuplicateRelation, path);
        } else if predicate.is_some_and(|predicate| predicate.cardinality == CardinalityV1::Single)
            && !single.insert((key.0, key.1))
        {
            finding(&mut findings, Issue::CardinalityConflict, path);
        }
    }
    findings
}

/// Complete revisions can rename labels and aliases, or change relations.
/// An existing entity key cannot disappear or change type. Deliberate
/// retirement or identity migration needs its own explicit business policy.
pub fn assess_dictionary_commit(
    request: &EntityDictionaryCommitRequestV1,
    schema: &KnowledgeSchemaV1,
    previous: Option<&EntityDictionaryV1>,
    tenant: &str,
) -> Vec<EntityDictionaryFindingV1> {
    use EntityDictionaryIssueV1 as Issue;

    let dictionary = &request.dictionary;
    let mut findings = assess_dictionary(dictionary, schema, tenant);
    if request.expected_revision.checked_add(1) != Some(dictionary.revision)
        || previous.map_or(0, |value| value.revision) != request.expected_revision
        || previous.is_some_and(|value| {
            value.scope != dictionary.scope || value.schema_key != dictionary.schema_key
        })
    {
        finding(
            &mut findings,
            Issue::PreviousRevisionMismatch,
            "expected_revision".into(),
        );
    }
    if !findings.is_empty() {
        return findings;
    }
    if let Some(previous) = previous {
        let entities = dictionary
            .entities
            .iter()
            .map(|entity| {
                (
                    entity.identity.entity_key.as_str(),
                    entity.identity.entity_type.as_str(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        for entity in &previous.entities {
            if entities.get(entity.identity.entity_key.as_str())
                != Some(&entity.identity.entity_type.as_str())
            {
                finding(
                    &mut findings,
                    Issue::EntityIdentityChanged,
                    format!("entities:{}", entity.identity.entity_key),
                );
            }
        }
    }
    findings
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EntityLookupV1 {
    EntityKey { key: String },
    Name { value: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EntityLookupStatusV1 {
    InvalidQuery,
    NotFound,
    Unique,
    Ambiguous,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityLookupResultV1 {
    pub status: EntityLookupStatusV1,
    pub matches: Vec<EntityRefV1>,
}

/// Lookup a previously validated dictionary revision. Even a unique name
/// match is only a dictionary lookup, not independent identity evidence.
pub fn lookup_entities(
    dictionary: &EntityDictionaryV1,
    lookup: &EntityLookupV1,
) -> EntityLookupResultV1 {
    let invalid = || EntityLookupResultV1 {
        status: EntityLookupStatusV1::InvalidQuery,
        matches: Vec::new(),
    };
    if dictionary.entities.len() > MAX_ENTITIES {
        return invalid();
    }
    let mut matches = match lookup {
        EntityLookupV1::EntityKey { key } => {
            if !key_valid(key) {
                return invalid();
            }
            dictionary
                .entities
                .iter()
                .filter(|entity| &entity.identity.entity_key == key)
                .map(|entity| entity.identity.clone())
                .collect::<Vec<_>>()
        }
        EntityLookupV1::Name { value } => {
            let Some(name) = normalized_name(value) else {
                return invalid();
            };
            dictionary
                .entities
                .iter()
                .filter(|entity| {
                    std::iter::once(&entity.label)
                        .chain(entity.aliases.iter().take(MAX_ALIASES))
                        .any(|alias| normalized_name(alias).as_ref() == Some(&name))
                })
                .map(|entity| entity.identity.clone())
                .collect::<Vec<_>>()
        }
    };
    matches.sort_by(|a, b| a.entity_key.cmp(&b.entity_key));
    let status = match matches.len() {
        0 => EntityLookupStatusV1::NotFound,
        1 => EntityLookupStatusV1::Unique,
        _ => EntityLookupStatusV1::Ambiguous,
    };
    EntityLookupResultV1 { status, matches }
}

impl EntityDictionaryCommitRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.dictionary.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !key_valid(&self.dictionary.schema_key)
            || !(1..=i64::MAX as u64).contains(&self.dictionary.schema_revision)
            || !(1..=i64::MAX as u64).contains(&self.dictionary.revision)
            || self.expected_revision.checked_add(1) != Some(self.dictionary.revision)
            || self.dictionary.entities.len() > MAX_ENTITIES
            || self.dictionary.relations.len() > MAX_RELATIONS
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityDictionaryCommitReceiptV1 {
    pub scope: KnowledgeScopeV1,
    pub schema_key: String,
    pub schema_revision: u64,
    pub revision: u64,
    pub previous_revision: u64,
    pub dispatch_key: String,
}

impl EntityDictionaryCommitReceiptV1 {
    pub fn for_request(request: &EntityDictionaryCommitRequestV1, dispatch_key: &str) -> Self {
        Self {
            scope: request.dictionary.scope.clone(),
            schema_key: request.dictionary.schema_key.clone(),
            schema_revision: request.dictionary.schema_revision,
            revision: request.dictionary.revision,
            previous_revision: request.expected_revision,
            dispatch_key: dispatch_key.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EntityDictionaryCommitResultV1 {
    Committed {
        receipt: EntityDictionaryCommitReceiptV1,
    },
    Rejected {
        findings: Vec<EntityDictionaryFindingV1>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntityDictionaryReadRequestV1 {
    pub scope: KnowledgeScopeV1,
    pub schema_key: String,
    pub version: KnowledgeSchemaVersionV1,
    pub lookup: Option<EntityLookupV1>,
}

impl EntityDictionaryReadRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !key_valid(&self.schema_key)
            || matches!(self.version, KnowledgeSchemaVersionV1::Exact { revision }
                if !(1..=i64::MAX as u64).contains(&revision))
            || self.lookup.as_ref().is_some_and(|lookup| match lookup {
                EntityLookupV1::EntityKey { key } => !key_valid(key),
                EntityLookupV1::Name { value } => normalized_name(value).is_none(),
            })
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum EntityDictionaryReadResultV1 {
    NotFound,
    Found {
        dictionary: EntityDictionaryV1,
        lookup: Option<EntityLookupResultV1>,
    },
}

pub struct CommitEntityDictionary;

impl Operation for CommitEntityDictionary {
    type Input = EntityDictionaryCommitRequestV1;
    type Output = EntityDictionaryCommitResultV1;
    type Failure = crate::knowledge_schema_store::KnowledgeSchemaFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.entities.commit",
            "postgres_store",
            &[("input", "knowledge.entities_commit_request")],
            ("output", "knowledge.entities_commit_result"),
            Some("postgres.knowledge.entities.commit"),
        )
    }
}

pub struct ReadEntityDictionary;

impl Operation for ReadEntityDictionary {
    type Input = EntityDictionaryReadRequestV1;
    type Output = EntityDictionaryReadResultV1;
    type Failure = crate::knowledge_schema_store::KnowledgeSchemaFailureV1;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.entities.read",
            "postgres_store",
            &[("input", "knowledge.entities_read_request")],
            ("output", "knowledge.entities_read_result"),
            Some("postgres.knowledge.entities.read"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge_model::PredicateSpecV1;

    fn sample() -> (KnowledgeSchemaV1, EntityDictionaryV1) {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
            topic_key: "furniture".into(),
        };
        let schema = KnowledgeSchemaV1 {
            scope: scope.clone(),
            schema_key: "products".into(),
            revision: 1,
            entity_types: vec!["product".into(), "brand".into()],
            units: Vec::new(),
            applicability_dimensions: Vec::new(),
            predicates: vec![PredicateSpecV1 {
                key: "brand".into(),
                subject_type: "product".into(),
                value_type: KnowledgeValueTypeV1::Entity {
                    entity_type: "brand".into(),
                },
                cardinality: CardinalityV1::Single,
                applicability_dimensions: Vec::new(),
                global_allowed: true,
            }],
        };
        let entity = |key: &str, kind: &str, label: &str| AuthoredEntityV1 {
            identity: EntityRefV1 {
                entity_key: key.into(),
                entity_type: kind.into(),
            },
            label: label.into(),
            aliases: vec!["Classic".into()],
        };
        let entities = vec![
            entity("table", "product", "Table"),
            entity("brand-a", "brand", "Brand A"),
            entity("brand-b", "brand", "Brand B"),
        ];
        let dictionary = EntityDictionaryV1 {
            scope,
            schema_key: "products".into(),
            schema_revision: 1,
            revision: 1,
            relations: vec![AuthoredEntityRelationV1 {
                subject: entities[0].identity.clone(),
                predicate_key: "brand".into(),
                object: entities[1].identity.clone(),
            }],
            entities,
        };
        (schema, dictionary)
    }

    #[test]
    fn ambiguous_alias_is_not_identity_merging() {
        let (schema, dictionary) = sample();
        assert!(assess_dictionary(&dictionary, &schema, "tenant").is_empty());
        let result = lookup_entities(
            &dictionary,
            &EntityLookupV1::Name {
                value: " CLASSIC ".into(),
            },
        );
        assert_eq!(result.status, EntityLookupStatusV1::Ambiguous);
        assert_eq!(result.matches.len(), 3);
        assert_eq!(result.matches[0].entity_key, "brand-a");
        assert_eq!(
            lookup_entities(
                &dictionary,
                &EntityLookupV1::EntityKey {
                    key: "table".into()
                }
            )
            .status,
            EntityLookupStatusV1::Unique
        );
    }

    #[test]
    fn typed_relations_require_existing_endpoints_and_cardinality() {
        let (schema, mut dictionary) = sample();
        let mut relation = dictionary.relations[0].clone();
        relation.object = dictionary.entities[2].identity.clone();
        dictionary.relations.push(relation);
        assert!(assess_dictionary(&dictionary, &schema, "tenant")
            .iter()
            .any(|finding| finding.code == EntityDictionaryIssueV1::CardinalityConflict));
        dictionary.relations[1].object.entity_key = "missing".into();
        assert!(assess_dictionary(&dictionary, &schema, "tenant")
            .iter()
            .any(|finding| finding.code == EntityDictionaryIssueV1::InvalidRelation));
        assert_eq!(
            assess_dictionary(&dictionary, &schema, "foreign")[0].code,
            EntityDictionaryIssueV1::InvalidScopeOrSchema
        );
    }

    #[test]
    fn stable_identity_survives_label_changes_and_revision_fence() {
        let (schema, previous) = sample();
        let mut request = EntityDictionaryCommitRequestV1 {
            expected_revision: 1,
            dictionary: previous.clone(),
        };
        request.dictionary.revision = 2;
        request.dictionary.entities[0].label = "New table label".into();
        assert!(assess_dictionary_commit(&request, &schema, Some(&previous), "tenant").is_empty());
        request.dictionary.entities.pop();
        assert!(
            assess_dictionary_commit(&request, &schema, Some(&previous), "tenant")
                .iter()
                .any(|finding| finding.code == EntityDictionaryIssueV1::EntityIdentityChanged)
        );
        request.expected_revision = 0;
        assert!(
            assess_dictionary_commit(&request, &schema, Some(&previous), "tenant")
                .iter()
                .any(|finding| finding.code == EntityDictionaryIssueV1::PreviousRevisionMismatch)
        );
    }
}
