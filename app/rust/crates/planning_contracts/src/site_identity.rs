//! Site identity is independent of topics, page plans and search observations.
use crate::site_project::{label, site_key, tenant_key, valid_locales};
use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    verified_support_contract::contract,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteSettings {
    pub title: String,
    pub purpose: String,
    pub audience: String,
    #[schemars(length(min = 1, max = 16), extend("uniqueItems" = true))]
    pub visitor_tasks: Vec<String>,
    #[schemars(length(min = 1, max = 16), extend("uniqueItems" = true))]
    pub locales: Vec<String>,
    /// Editorial markets, independent of language tags.
    #[schemars(length(min = 1, max = 16), extend("uniqueItems" = true))]
    pub markets: Vec<String>,
}

fn labels(values: &[String], limit: usize) -> bool {
    (1..=16).contains(&values.len())
        && values.iter().all(|v| label(v, limit))
        && values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

impl SiteSettings {
    pub fn valid(&self) -> bool {
        label(&self.title, 256)
            && label(&self.purpose, 2048)
            && label(&self.audience, 2048)
            && labels(&self.visitor_tasks, 512)
            && valid_locales(&self.locales)
            && labels(&self.markets, 128)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteIdentitySpec {
    pub tenant_id: String,
    /// Stable creation key. A repeat must describe the same original site.
    pub site_key: String,
    pub settings: SiteSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteSettingsPatch {
    pub tenant_id: String,
    pub site_key: String,
    #[schemars(range(min = 1, max = 9223372036854775806_u64))]
    pub expected_revision: u64,
    /// Omitted or null fields are unchanged. Lists replace the entire list.
    pub title: Option<String>,
    pub purpose: Option<String>,
    pub audience: Option<String>,
    pub visitor_tasks: Option<Vec<String>>,
    pub locales: Option<Vec<String>>,
    pub markets: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteSnapshot {
    pub tenant_id: String,
    pub site_key: String,
    pub revision: u64,
    pub settings: SiteSettings,
}

impl SiteSnapshot {
    pub fn matches_site(&self, tenant: &str, key: &str) -> bool {
        self.tenant_id == tenant
            && self.site_key == key
            && (1..=i64::MAX as u64).contains(&self.revision)
            && self.settings.valid()
    }
}

impl SiteIdentitySpec {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !tenant_key(&self.tenant_id, tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !site_key(&self.site_key) || !self.settings.valid() {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn check_snapshot(&self, snapshot: &SiteSnapshot) -> Result<(), Failure> {
        if snapshot.matches_site(&self.tenant_id, &self.site_key)
            && snapshot.revision == 1
            && snapshot.settings == self.settings
        {
            Ok(())
        } else {
            Err(Failure::ReceiptInvalid)
        }
    }
}

impl SiteSettingsPatch {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !tenant_key(&self.tenant_id, tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !site_key(&self.site_key)
            || !(1..i64::MAX as u64).contains(&self.expected_revision)
            || (self.title.is_none()
                && self.purpose.is_none()
                && self.audience.is_none()
                && self.visitor_tasks.is_none()
                && self.locales.is_none()
                && self.markets.is_none())
            || self.title.as_ref().is_some_and(|s| !label(s, 256))
            || self.purpose.as_ref().is_some_and(|s| !label(s, 2048))
            || self.audience.as_ref().is_some_and(|s| !label(s, 2048))
            || self.visitor_tasks.as_ref().is_some_and(|v| !labels(v, 512))
            || self.locales.as_ref().is_some_and(|v| !valid_locales(v))
            || self.markets.as_ref().is_some_and(|v| !labels(v, 128))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn check_snapshot(&self, snapshot: &SiteSnapshot) -> Result<(), Failure> {
        let s = &snapshot.settings;
        if snapshot.matches_site(&self.tenant_id, &self.site_key)
            && self.expected_revision.checked_add(1) == Some(snapshot.revision)
            && self.title.as_ref().is_none_or(|v| v == &s.title)
            && self.purpose.as_ref().is_none_or(|v| v == &s.purpose)
            && self.audience.as_ref().is_none_or(|v| v == &s.audience)
            && self
                .visitor_tasks
                .as_ref()
                .is_none_or(|v| v == &s.visitor_tasks)
            && self.locales.as_ref().is_none_or(|v| v == &s.locales)
            && self.markets.as_ref().is_none_or(|v| v == &s.markets)
        {
            Ok(())
        } else {
            Err(Failure::ReceiptInvalid)
        }
    }
}

pub struct CreateSiteProject;
impl Operation for CreateSiteProject {
    type Input = SiteIdentitySpec;
    type Output = SiteSnapshot;
    type Failure = Failure;
    fn contract() -> OperationContract {
        contract(
            "site.project.create",
            "postgres_store",
            &[("input", "site.identity_spec")],
            ("output", "site.identity_snapshot"),
            Some("postgres.site.project.create"),
        )
    }
}

pub struct EditSiteProject;
impl Operation for EditSiteProject {
    type Input = SiteSettingsPatch;
    type Output = SiteSnapshot;
    type Failure = Failure;
    fn contract() -> OperationContract {
        let mut op = contract(
            "site.project.commit",
            "postgres_store",
            &[("input", "site.settings_patch")],
            ("output", "site.identity_snapshot"),
            Some("postgres.site.project.edit"),
        );
        op.reference = operation_protocol::OperationRef {
            id: "site.project.commit".into(),
            revision: 2,
        };
        op
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site_state::SiteOverviewQuery;

    fn spec() -> SiteIdentitySpec {
        SiteIdentitySpec {
            tenant_id: "tenant".into(),
            site_key: "guides".into(),
            settings: SiteSettings {
                title: "Guides".into(),
                purpose: "Help visitors".into(),
                audience: "Travelers".into(),
                visitor_tasks: vec!["Find a route".into()],
                markets: vec!["GB".into(), "FR".into()],
                locales: vec!["en".into(), "fr".into()],
            },
        }
    }

    fn patch() -> SiteSettingsPatch {
        SiteSettingsPatch {
            tenant_id: "tenant".into(),
            site_key: "guides".into(),
            expected_revision: 1,
            title: None,
            purpose: None,
            audience: None,
            visitor_tasks: None,
            locales: None,
            markets: None,
        }
    }

    #[test]
    fn creation_is_independent_and_requires_an_editorial_brief() {
        let input = spec();
        input.validate("tenant").unwrap();
        assert_eq!(input.validate("other"), Err(Failure::AdmissionDenied));
        let cases: [fn(&mut SiteSettings); 7] = [
            |s| s.markets.clear(),
            |s| s.markets = vec!["GB".into(), "GB".into()],
            |s| s.visitor_tasks = vec![String::new()],
            |s| s.visitor_tasks = vec!["task".into(); 17],
            |s| s.locales = vec!["en-".into()],
            |s| s.audience = " readers".into(),
            |s| s.title = "a\nb".into(),
        ];
        for invalidate in cases {
            let mut bad = input.clone();
            invalidate(&mut bad.settings);
            assert_eq!(bad.validate("tenant"), Err(Failure::InvalidInput));
        }
    }

    #[test]
    fn edit_requires_a_real_field_and_positive_incrementable_revision() {
        let mut edit = patch();
        assert!(edit.validate("tenant").is_err());
        edit.purpose = Some("Updated".into());
        edit.validate("tenant").unwrap();
        for rev in [0, i64::MAX as u64] {
            edit.expected_revision = rev;
            assert!(edit.validate("tenant").is_err());
        }
        assert_eq!(
            CreateSiteProject::contract().outputs,
            EditSiteProject::contract().outputs
        );
        assert_ne!(
            CreateSiteProject::contract().effects,
            EditSiteProject::contract().effects
        );
        assert_eq!(EditSiteProject::contract().reference.revision, 2);
    }

    #[test]
    fn receipts_bind_scope_revision_and_changed_fields() {
        let input = spec();
        let mut snapshot = SiteSnapshot {
            tenant_id: input.tenant_id.clone(),
            site_key: input.site_key.clone(),
            revision: 1,
            settings: input.settings.clone(),
        };
        input.check_snapshot(&snapshot).unwrap();
        snapshot.site_key = "elsewhere".into();
        assert!(input.check_snapshot(&snapshot).is_err());
        snapshot.site_key = input.site_key;
        let patch = SiteSettingsPatch {
            markets: Some(vec!["CA".into()]),
            ..patch()
        };
        snapshot.revision = 2;
        assert!(patch.check_snapshot(&snapshot).is_err());
        snapshot.settings.markets = vec!["CA".into()];
        patch.check_snapshot(&snapshot).unwrap();
        snapshot.revision = 3;
        assert!(patch.check_snapshot(&snapshot).is_err());
    }

    #[test]
    fn overview_without_topic_is_exact_and_rejects_topic_filters() {
        let mut q = SiteOverviewQuery {
            tenant_id: "tenant".into(),
            site_key: "guides".into(),
            topic_key: None,
            operation: None,
            object: None,
            since: None,
            before: None,
            page: truth_domain::observation_contract::ObservationPageV1 {
                after: None,
                limit: 10,
            },
        };
        assert_eq!(q.context("tenant").unwrap(), "site|guides");
        assert!(q.context("other").is_err());
        q.object = Some("page".into());
        assert!(q.context("tenant").is_err());
        q.topic_key = Some("support".into());
        assert_eq!(q.context("tenant").unwrap(), "topic|guides|support");
        q.topic_key = Some("".into());
        assert!(q.context("tenant").is_err());
    }
}
