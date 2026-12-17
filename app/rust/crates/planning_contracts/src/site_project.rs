//! Independent site metadata; identity is registered by the existing PG owner.
use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure, site_scope::TopicContextIdentity,
    verified_support_contract::contract,
};

const MAX_LIST_ROWS: u16 = 50;
const MAX_LOCALES: usize = 16;

pub(super) fn site_key(value: &str) -> bool {
    TopicContextIdentity::new(value, "identity").is_ok()
}

pub(super) fn tenant_key(value: &str, tenant: &str) -> bool {
    !value.is_empty()
        && value == tenant
        && value.len() <= 128
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

pub(super) fn label(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteProjectV1 {
    pub site_key: String,
    pub revision: u64,
    pub title: String,
    pub purpose: String,
    /// Unique lowercase language tags such as en or ru-ru.
    #[schemars(length(min = 1, max = MAX_LOCALES), extend("uniqueItems" = true))]
    pub locales: Vec<String>,
}

impl SiteProjectV1 {
    fn valid(&self) -> bool {
        site_key(&self.site_key)
            && (1..=i64::MAX as u64).contains(&self.revision)
            && label(&self.title, 256)
            && label(&self.purpose, 2048)
            && valid_locales(&self.locales)
    }
}

pub(super) fn valid_locales(locales: &[String]) -> bool {
    (1..=MAX_LOCALES).contains(&locales.len())
        && locales.iter().all(|locale| {
            (1..=64).contains(&locale.len())
                && locale.split('-').all(|part| {
                    !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
                })
                && locale == &locale.to_ascii_lowercase()
        })
        && locales.iter().collect::<BTreeSet<_>>().len() == locales.len()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteProjectCommitV1 {
    pub tenant_id: String,
    /// Zero creates a new site; later writes compare the exact revision.
    pub expected_revision: u64,
    /// Use revision = expected_revision + 1. The first revision is 1.
    pub project: SiteProjectV1,
}

impl SiteProjectCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !tenant_key(&self.tenant_id, tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !self.project.valid()
            || self.expected_revision.checked_add(1) != Some(self.project.revision)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteProjectReceiptV1 {
    pub project: SiteProjectV1,
    pub dispatch_key: String,
    pub previous_revision: u64,
}

impl SiteProjectReceiptV1 {
    pub fn validate_for(
        &self,
        request: &SiteProjectCommitV1,
        dispatch: &str,
    ) -> Result<(), Failure> {
        if self.project != request.project
            || self.previous_revision != request.expected_revision
            || self.dispatch_key != dispatch
            || dispatch.len() != 64
            || !dispatch
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteProjectListV1 {
    pub tenant_id: String,
    /// Optional exact site key; otherwise discover all sites in the workspace.
    pub site_key: Option<String>,
    /// None selects current metadata; an exact revision requires a site key.
    pub revision: Option<u64>,
    /// Continue with next_after from the previous page. Omit for an exact site_key.
    pub after: Option<String>,
    #[schemars(range(min = 1, max = MAX_LIST_ROWS))]
    pub limit: u16,
}

impl SiteProjectListV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !tenant_key(&self.tenant_id, tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !(1..=MAX_LIST_ROWS).contains(&self.limit)
            || self.site_key.as_deref().is_some_and(|key| !site_key(key))
            || self.after.as_deref().is_some_and(|key| !site_key(key))
            || (self.site_key.is_some() && self.after.is_some())
            || self.revision.is_some_and(|revision| {
                self.site_key.is_none() || !(1..=i64::MAX as u64).contains(&revision)
            })
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteProjectPageV1 {
    pub sites: Vec<SiteProjectV1>,
    pub next_after: Option<String>,
}

impl SiteProjectPageV1 {
    pub fn validate_for(&self, request: &SiteProjectListV1) -> Result<(), Failure> {
        let mut previous = request.after.as_deref();
        for project in &self.sites {
            if !project.valid()
                || previous.is_some_and(|key| key >= project.site_key.as_str())
                || request
                    .site_key
                    .as_ref()
                    .is_some_and(|key| key != &project.site_key)
                || request
                    .revision
                    .is_some_and(|revision| revision != project.revision)
            {
                return Err(Failure::ReceiptInvalid);
            }
            previous = Some(&project.site_key);
        }
        if self.sites.len() > usize::from(request.limit)
            || self.next_after.as_deref().is_some_and(|key| {
                self.sites.len() != usize::from(request.limit)
                    || Some(key) != previous
                    || request.site_key.is_some()
            })
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

pub struct CommitSiteProject;

impl Operation for CommitSiteProject {
    type Input = SiteProjectCommitV1;
    type Output = SiteProjectReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "site.project.commit",
            "postgres_store",
            &[("input", "site.project.commit_request")],
            ("output", "site.project.commit_receipt"),
            Some("postgres.site.project.commit"),
        )
    }
}

pub struct ListSiteProjects;

impl Operation for ListSiteProjects {
    type Input = SiteProjectListV1;
    type Output = SiteProjectPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "site.project.list",
            "postgres_store",
            &[("input", "site.project.list_request")],
            ("output", "site.project.list_result"),
            Some("postgres.site.project.list"),
        )
    }
}

// A topic is a subject of knowledge, independent of the site's page tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteTopicV1 {
    pub site_key: String,
    pub topic_key: String,
    pub revision: u64,
    pub title: String,
    pub purpose: String,
}

impl SiteTopicV1 {
    fn valid(&self) -> bool {
        TopicContextIdentity::new(&self.site_key, &self.topic_key).is_ok()
            && (1..=i64::MAX as u64).contains(&self.revision)
            && label(&self.title, 256)
            && label(&self.purpose, 2048)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteTopicCommitV1 {
    pub tenant_id: String,
    pub expected_revision: u64,
    /// Use revision = expected_revision + 1. The first revision is 1.
    pub topic: SiteTopicV1,
}

impl SiteTopicCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !tenant_key(&self.tenant_id, tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !self.topic.valid() || self.expected_revision.checked_add(1) != Some(self.topic.revision)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteTopicReceiptV1 {
    pub topic: SiteTopicV1,
    pub dispatch_key: String,
    pub previous_revision: u64,
}

impl SiteTopicReceiptV1 {
    pub fn validate_for(&self, request: &SiteTopicCommitV1, dispatch: &str) -> Result<(), Failure> {
        if self.topic != request.topic
            || self.previous_revision != request.expected_revision
            || self.dispatch_key != dispatch
            || dispatch.len() != 64
            || !dispatch
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteTopicListV1 {
    pub tenant_id: String,
    pub site_key: String,
    pub topic_key: Option<String>,
    /// None selects current metadata; an exact revision requires a topic key.
    pub revision: Option<u64>,
    /// Continue with next_after from the previous page. Omit for an exact topic_key.
    pub after: Option<String>,
    #[schemars(range(min = 1, max = MAX_LIST_ROWS))]
    pub limit: u16,
}

impl SiteTopicListV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !tenant_key(&self.tenant_id, tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !site_key(&self.site_key)
            || !(1..=MAX_LIST_ROWS).contains(&self.limit)
            || self.topic_key.as_deref().is_some_and(|key| !site_key(key))
            || self.after.as_deref().is_some_and(|key| !site_key(key))
            || (self.topic_key.is_some() && self.after.is_some())
            || self.revision.is_some_and(|revision| {
                self.topic_key.is_none() || !(1..=i64::MAX as u64).contains(&revision)
            })
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteTopicPageV1 {
    pub site_key: String,
    pub topics: Vec<SiteTopicV1>,
    pub next_after: Option<String>,
}

impl SiteTopicPageV1 {
    pub fn validate_for(&self, request: &SiteTopicListV1) -> Result<(), Failure> {
        if self.site_key != request.site_key {
            return Err(Failure::ReceiptInvalid);
        }
        let mut previous = request.after.as_deref();
        for topic in &self.topics {
            if !topic.valid()
                || topic.site_key != request.site_key
                || previous.is_some_and(|key| key >= topic.topic_key.as_str())
                || request
                    .topic_key
                    .as_ref()
                    .is_some_and(|key| key != &topic.topic_key)
                || request
                    .revision
                    .is_some_and(|revision| revision != topic.revision)
            {
                return Err(Failure::ReceiptInvalid);
            }
            previous = Some(&topic.topic_key);
        }
        if self.topics.len() > usize::from(request.limit)
            || self.next_after.as_deref().is_some_and(|key| {
                self.topics.len() != usize::from(request.limit)
                    || Some(key) != previous
                    || request.topic_key.is_some()
            })
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

pub struct CommitSiteTopic;

impl Operation for CommitSiteTopic {
    type Input = SiteTopicCommitV1;
    type Output = SiteTopicReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut op = contract(
            "site.topic.commit",
            "postgres_store",
            &[("input", "site.topic.commit_request")],
            ("output", "site.topic.commit_receipt"),
            Some("postgres.site.topic.commit"),
        );
        op.reference = operation_protocol::OperationRef {
            id: "site.topic.commit".into(),
            revision: 1,
        };
        op
    }
}

/// A topic belongs to one site. Changing its metadata never moves pages or knowledge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TopicRevisionPatch {
    pub tenant_id: String,
    pub site_key: String,
    pub topic_key: String,
    /// Zero creates a topic and requires both fields. Edits preserve omitted fields.
    #[schemars(range(max = 9223372036854775806_u64))]
    pub expected_revision: u64,
    pub title: Option<String>,
    pub purpose: Option<String>,
}

impl TopicRevisionPatch {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !tenant_key(&self.tenant_id, tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if TopicContextIdentity::new(&self.site_key, &self.topic_key).is_err()
            || self.expected_revision >= i64::MAX as u64
            || (self.title.is_none() && self.purpose.is_none())
            || (self.expected_revision == 0 && (self.title.is_none() || self.purpose.is_none()))
            || self.title.as_ref().is_some_and(|s| !label(s, 256))
            || self.purpose.as_ref().is_some_and(|s| !label(s, 2048))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteTopicRevision {
    pub tenant_id: String,
    pub topic: SiteTopicV1,
    pub previous_revision: u64,
    pub dispatch_key: String,
}

impl SiteTopicRevision {
    pub fn validate_for(&self, patch: &TopicRevisionPatch, dispatch: &str) -> Result<(), Failure> {
        let topic = &self.topic;
        if patch.validate(&self.tenant_id).is_err()
            || topic.site_key != patch.site_key
            || topic.topic_key != patch.topic_key
            || !topic.valid()
            || self.previous_revision != patch.expected_revision
            || patch.expected_revision.checked_add(1) != Some(topic.revision)
            || patch.title.as_ref().is_some_and(|v| v != &topic.title)
            || patch.purpose.as_ref().is_some_and(|v| v != &topic.purpose)
            || self.dispatch_key != dispatch
            || dispatch.len() != 64
            || !dispatch
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

pub struct CommitSiteTopicV2;
impl Operation for CommitSiteTopicV2 {
    type Input = TopicRevisionPatch;
    type Output = SiteTopicRevision;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "site.topic.commit",
            "postgres_store",
            &[("input", "site.topic.revision_patch")],
            ("output", "site.topic.revision"),
            Some("postgres.site.topic.edit"),
        );
        op.reference = operation_protocol::OperationRef {
            id: "site.topic.commit".into(),
            revision: 2,
        };
        op
    }
}

pub struct ListSiteTopics;

impl Operation for ListSiteTopics {
    type Input = SiteTopicListV1;
    type Output = SiteTopicPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "site.topic.list",
            "postgres_store",
            &[("input", "site.topic.list_request")],
            ("output", "site.topic.list_result"),
            Some("postgres.site.topic.list"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_schemas_and_validators_agree_at_page_boundaries() {
        let project_schema = schemars::schema_for!(SiteProjectListV1);
        let topic_schema = schemars::schema_for!(SiteTopicListV1);
        for schema in [project_schema, topic_schema] {
            let field = &schema.as_value()["properties"]["limit"];
            assert_eq!(field["minimum"].as_f64(), Some(1.0));
            assert_eq!(field["maximum"].as_f64(), Some(50.0));
        }

        for (limit, valid) in [(0, false), (1, true), (50, true), (51, false)] {
            let project = SiteProjectListV1 {
                tenant_id: "tenant".into(),
                site_key: None,
                revision: None,
                after: None,
                limit,
            };
            let topic = SiteTopicListV1 {
                tenant_id: "tenant".into(),
                site_key: "example".into(),
                topic_key: None,
                revision: None,
                after: None,
                limit,
            };
            assert_eq!(project.validate("tenant").is_ok(), valid);
            assert_eq!(topic.validate("tenant").is_ok(), valid);
        }
    }

    #[test]
    fn exact_revision_requires_identity_and_is_not_current() {
        let project = SiteProjectV1 {
            site_key: "catalog".into(),
            revision: 2,
            title: "Catalog".into(),
            purpose: "Product guide".into(),
            locales: vec!["en".into()],
        };
        let mut query = SiteProjectListV1 {
            tenant_id: "tenant".into(),
            site_key: Some(project.site_key.clone()),
            revision: Some(1),
            after: None,
            limit: 10,
        };
        assert!(query.validate("tenant").is_ok());
        let page = SiteProjectPageV1 {
            sites: vec![project],
            next_after: None,
        };
        assert!(page.validate_for(&query).is_err());
        query.site_key = None;
        assert!(query.validate("tenant").is_err());
        query.site_key = Some("catalog".into());
        query.revision = Some(0);
        assert!(query.validate("tenant").is_err());

        let topic = SiteTopicV1 {
            site_key: "catalog".into(),
            topic_key: "support".into(),
            revision: 2,
            title: "Support".into(),
            purpose: "Product help".into(),
        };
        let mut query = SiteTopicListV1 {
            tenant_id: "tenant".into(),
            site_key: topic.site_key.clone(),
            topic_key: Some(topic.topic_key.clone()),
            revision: Some(1),
            after: None,
            limit: 10,
        };
        assert!(query.validate("tenant").is_ok());
        let page = SiteTopicPageV1 {
            site_key: topic.site_key.clone(),
            topics: vec![topic],
            next_after: None,
        };
        assert!(page.validate_for(&query).is_err());
        query.topic_key = None;
        assert!(query.validate("tenant").is_err());
    }

    #[test]
    fn topic_patch_checks_creation_limits_and_scope() {
        let mut patch = TopicRevisionPatch {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
            topic_key: "support".into(),
            expected_revision: 0,
            title: Some("Support".into()),
            purpose: None,
        };
        assert_eq!(patch.validate("tenant"), Err(Failure::InvalidInput));
        patch.purpose = Some("Help".into());
        patch.validate("tenant").unwrap();
        assert_eq!(patch.validate("other"), Err(Failure::AdmissionDenied));
        patch.expected_revision = 1;
        patch.title = None;
        patch.validate("tenant").unwrap();
        for bad in [
            None,
            Some(" ".into()),
            Some("Line\nfeed".into()),
            Some("я".repeat(1025)),
        ] {
            patch.purpose = bad;
            assert_eq!(patch.validate("tenant"), Err(Failure::InvalidInput));
        }
        patch.purpose = Some("Help".into());
        patch.expected_revision = i64::MAX as u64;
        assert_eq!(patch.validate("tenant"), Err(Failure::InvalidInput));
    }

    #[test]
    fn topic_receipt_binds_changes_to_revision_and_dispatch() {
        let patch = TopicRevisionPatch {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
            topic_key: "support".into(),
            expected_revision: 1,
            title: Some("Support".into()),
            purpose: None,
        };
        let dispatch = "a".repeat(64);
        let mut receipt = SiteTopicRevision {
            tenant_id: patch.tenant_id.clone(),
            previous_revision: 1,
            dispatch_key: dispatch.clone(),
            topic: SiteTopicV1 {
                site_key: patch.site_key.clone(),
                topic_key: patch.topic_key.clone(),
                revision: 2,
                title: "Support".into(),
                purpose: "Help".into(),
            },
        };
        receipt.validate_for(&patch, &dispatch).unwrap();
        for invalid in [
            TopicRevisionPatch {
                title: None,
                ..patch.clone()
            },
            TopicRevisionPatch {
                site_key: "another".into(),
                ..patch.clone()
            },
            TopicRevisionPatch {
                tenant_id: "another".into(),
                ..patch.clone()
            },
        ] {
            assert_eq!(
                receipt.validate_for(&invalid, &dispatch),
                Err(Failure::ReceiptInvalid)
            );
        }
        let incomplete_creation = TopicRevisionPatch {
            expected_revision: 0,
            ..patch.clone()
        };
        let mut initial = receipt.clone();
        initial.previous_revision = 0;
        initial.topic.revision = 1;
        assert_eq!(
            initial.validate_for(&incomplete_creation, &dispatch),
            Err(Failure::ReceiptInvalid)
        );
        assert_eq!(
            receipt.validate_for(&patch, &"b".repeat(64)),
            Err(Failure::ReceiptInvalid)
        );
        receipt.topic.revision = 3;
        assert_eq!(
            receipt.validate_for(&patch, &dispatch),
            Err(Failure::ReceiptInvalid)
        );
        receipt.topic.revision = 2;
        receipt.topic.title = "Other".into();
        assert_eq!(
            receipt.validate_for(&patch, &dispatch),
            Err(Failure::ReceiptInvalid)
        );
    }
}
