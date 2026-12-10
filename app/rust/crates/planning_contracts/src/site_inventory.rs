//! Bounded site-wide page inventory, not a publication or remote probe.
use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure,
    observation_contract::ObservationPageV1, site_scope::TopicContextIdentity,
    verified_support_contract::contract,
};

use crate::{
    site_state::{CmsPageStatusV1, SiteLifecycleV1},
    PlanningScopeV1, TopicPlanningScopeV1,
};

fn selector(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteInventoryRequestV1 {
    pub tenant_id: String,
    pub site_key: String,
    pub topic_key: Option<String>,
    pub market: Option<String>,
    pub locale: Option<String>,
    pub page: ObservationPageV1,
}

impl SiteInventoryRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if self.tenant_id != tenant
            || self.tenant_id.is_empty()
            || self.tenant_id.len() > 128
            || self.tenant_id.trim() != self.tenant_id
            || self.tenant_id.chars().any(char::is_control)
        {
            return Err(Failure::AdmissionDenied);
        }
        if TopicContextIdentity::new(
            &self.site_key,
            self.topic_key.as_deref().unwrap_or("inventory"),
        )
        .is_err()
            || self.market.as_deref().is_some_and(|v| !selector(v))
            || self.locale.as_deref().is_some_and(|v| !selector(v))
            || !self.page.valid()
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteInventoryRowV1 {
    pub scope: TopicPlanningScopeV1,
    pub page_key: String,
    pub url_path: String,
    pub parent_page_key: Option<String>,
    pub hierarchy_depth: u32,
    pub menu_group: String,
    pub lifecycle: SiteLifecycleV1,
    pub cms_status: Option<CmsPageStatusV1>,
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteInventoryPageV1 {
    pub site_key: String,
    pub observed_at: String,
    pub pages: Vec<SiteInventoryRowV1>,
    pub next_after: Option<String>,
}

impl SiteInventoryPageV1 {
    pub fn validate_for(&self, request: &SiteInventoryRequestV1) -> Result<(), Failure> {
        request.validate(&request.tenant_id)?;
        if self.site_key != request.site_key
            || self.observed_at.is_empty()
            || !request.page.valid_result(
                self.pages.iter().map(|row| row.page_key.as_str()),
                self.next_after.as_deref(),
            )
            || self.pages.iter().any(|row| {
                row.scope.site_key != request.site_key
                    || PlanningScopeV1::Topic(row.scope.clone())
                        .normalized()
                        .is_err()
                    || request
                        .topic_key
                        .as_ref()
                        .is_some_and(|v| v != &row.scope.topic_key)
                    || request
                        .market
                        .as_ref()
                        .is_some_and(|v| v != &row.scope.market)
                    || request
                        .locale
                        .as_ref()
                        .is_some_and(|v| v != &row.scope.locale)
                    || !row.url_path.starts_with('/')
                    || row.url_path.starts_with("//")
                    || row.hierarchy_depth == 0
                    || row.parent_page_key.as_ref() == Some(&row.page_key)
                    || (row.published_at.is_some() && row.cms_status.is_none())
            })
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

pub struct ReadSiteInventory;

impl Operation for ReadSiteInventory {
    type Input = SiteInventoryRequestV1;
    type Output = SiteInventoryPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "planning.site_inventory.read",
            "postgres_store",
            &[("input", "planning.site_inventory.read_request")],
            ("output", "planning.site_inventory.page"),
            Some("postgres.site_inventory.read"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_selector_and_bounded_cursor() {
        let mut request = SiteInventoryRequestV1 {
            tenant_id: "tenant".into(),
            site_key: "example".into(),
            topic_key: None,
            market: None,
            locale: None,
            page: ObservationPageV1 {
                after: None,
                limit: 2,
            },
        };
        assert!(request.validate("tenant").is_ok());
        assert!(request.validate("foreign").is_err());
        let result = SiteInventoryPageV1 {
            site_key: request.site_key.clone(),
            observed_at: "2026-12-10T00:00:00Z".into(),
            pages: Vec::new(),
            next_after: None,
        };
        assert!(result.validate_for(&request).is_ok());
        request.page.limit = 51;
        assert!(request.validate("tenant").is_err());
        request.page.limit = 1;
        request.site_key = "site|foreign".into();
        assert!(request.validate("tenant").is_err());
    }
}
