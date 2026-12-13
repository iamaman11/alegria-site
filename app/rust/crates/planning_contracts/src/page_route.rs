//! Desired public route changes. A plan is not a deployed redirect or retirement.
use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use truth_domain::{
    knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure, site_scope::TopicContextIdentity,
    verified_support_contract::contract,
};

fn identity(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn path(value: &str) -> bool {
    identity(value, 512)
        && value.starts_with('/')
        && !value.contains("//")
        && !value.contains(['?', '#', '\\', '%'])
        && !value.chars().any(char::is_whitespace)
        && (value == "/"
            || value
                .trim_matches('/')
                .split('/')
                .all(|part| !part.is_empty() && !matches!(part, "." | "..")))
}

fn destination(value: &str) -> bool {
    crate::authored_url_slug(value).is_some()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageRouteSelectorV1 {
    pub tenant_id: String,
    pub site_key: String,
    pub page_key: String,
}

impl PageRouteSelectorV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if self.tenant_id != tenant || !identity(&self.tenant_id, 128) {
            return Err(Failure::AdmissionDenied);
        }
        if TopicContextIdentity::new(&self.site_key, "route").is_err()
            || !identity(&self.page_key, 128)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PageRouteActionV1 {
    /// Retain the actual public address; cancel an unapplied route change.
    Keep,
    /// Permanent redirect from the published path to this page's new path.
    Move { to_path: String },
    /// Planned removal, served as Gone after the release is verified.
    Retire,
}

impl PageRouteActionV1 {
    fn valid_for(&self, published_path: &str) -> bool {
        match self {
            Self::Move { to_path } => {
                destination(to_path)
                    && to_path.trim_end_matches('/') != published_path.trim_end_matches('/')
            }
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageRouteCommitV1 {
    pub page: PageRouteSelectorV1,
    pub expected_route_revision: u64,
    pub expected_public_path: String,
    pub expected_content_revision: String,
    pub action: PageRouteActionV1,
}

impl PageRouteCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.page.validate(tenant)?;
        if self.expected_route_revision >= i64::MAX as u64
            || !path(&self.expected_public_path)
            || !identity(&self.expected_content_revision, 128)
            || !self.action.valid_for(&self.expected_public_path)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageRouteRevisionV1 {
    pub revision: u64,
    pub public_path: String,
    pub content_revision: String,
    pub action: PageRouteActionV1,
}

impl PageRouteRevisionV1 {
    fn valid(&self) -> bool {
        (1..=i64::MAX as u64).contains(&self.revision)
            && path(&self.public_path)
            && identity(&self.content_revision, 128)
            && self.action.valid_for(&self.public_path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageRouteStateV1 {
    pub page: PageRouteSelectorV1,
    pub public_path: String,
    pub content_revision: String,
    pub plan: Option<PageRouteRevisionV1>,
}

impl PageRouteStateV1 {
    pub fn validate_for(&self, page: &PageRouteSelectorV1) -> Result<(), Failure> {
        if &self.page != page
            || !path(&self.public_path)
            || !identity(&self.content_revision, 128)
            || self.plan.as_ref().is_some_and(|plan| !plan.valid())
        {
            return Err(Failure::ReceiptInvalid);
        }
        // A plan can be stale after a new content revision; do not hide it.
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageRouteReceiptV1 {
    pub page: PageRouteSelectorV1,
    pub plan: PageRouteRevisionV1,
    pub dispatch_key: String,
}

impl PageRouteReceiptV1 {
    /// Validate persisted route identity without requiring its historical request.
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        self.page.validate(tenant)?;
        if !self.plan.valid()
            || self.dispatch_key.len() != 64
            || !self
                .dispatch_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }

    pub fn validate_for(&self, request: &PageRouteCommitV1, dispatch: &str) -> Result<(), Failure> {
        self.validate(&request.page.tenant_id)?;
        if self.page != request.page
            || request.expected_route_revision.checked_add(1) != Some(self.plan.revision)
            || self.plan.public_path != request.expected_public_path
            || self.plan.content_revision != request.expected_content_revision
            || self.plan.action != request.action
            || self.dispatch_key != dispatch
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

pub struct CommitPageRoute;

impl Operation for CommitPageRoute {
    type Input = PageRouteCommitV1;
    type Output = PageRouteReceiptV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "planning.page_route.commit",
            "postgres_store",
            &[("input", "planning.page_route.commit_request")],
            ("output", "planning.page_route.receipt"),
            Some("postgres.page_route.commit"),
        )
    }
}

pub struct ReadPageRoute;

impl Operation for ReadPageRoute {
    type Input = PageRouteSelectorV1;
    type Output = PageRouteStateV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "planning.page_route.read",
            "postgres_store",
            &[("input", "planning.page_route.selector")],
            ("output", "planning.page_route.state"),
            Some("postgres.page_route.read"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_self_redirect_and_noncanonical_destination() {
        let mut request = PageRouteCommitV1 {
            page: PageRouteSelectorV1 {
                tenant_id: "tenant".into(),
                site_key: "example".into(),
                page_key: "page".into(),
            },
            expected_route_revision: 0,
            expected_public_path: "/old/".into(),
            expected_content_revision: "revision-1".into(),
            action: PageRouteActionV1::Move {
                to_path: "/new/".into(),
            },
        };
        assert!(request.validate("tenant").is_ok());
        assert_eq!(request.validate("foreign"), Err(Failure::AdmissionDenied));
        for invalid in [
            "/old",
            "/../new/",
            "//new/",
            "/new?x",
            "/new%20path/",
            "/new path/",
            "/new\u{00a0}path/",
            "/0123456789abcdef0123456789abcdef/",
        ] {
            request.action = PageRouteActionV1::Move {
                to_path: invalid.into(),
            };
            assert_eq!(request.validate("tenant"), Err(Failure::InvalidInput));
        }
        for valid in ["/New/", "/pl/przewodnik-po-paryżu/", "/日本語/", "/"] {
            request.action = PageRouteActionV1::Move {
                to_path: valid.into(),
            };
            assert!(request.validate("tenant").is_ok(), "{valid}");
        }
        request.action = PageRouteActionV1::Retire;
        assert!(request.validate("tenant").is_ok());
        request.action = PageRouteActionV1::Keep;
        assert!(request.validate("tenant").is_ok());
    }
}
