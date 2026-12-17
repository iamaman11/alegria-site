//! Independent read-only observation of the canonical site's stored state.
//! This is not a remote availability check or a replacement for reconciliation.
use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use truth_domain::{
    observation_contract::{ObservationFailureV1, ObservationPageV1},
    site_scope::TopicContextIdentity,
};

use crate::PlanningScopeV1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteStateRequestV1 {
    pub tenant_id: String,
    /// Business identity, not a caller-generated database signature.
    pub scope: PlanningScopeV1,
    pub page: ObservationPageV1,
}

impl SiteStateRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), ObservationFailureV1> {
        self.context_key()?;
        if self.tenant_id != tenant
            || self.tenant_id.is_empty()
            || self.tenant_id.len() > 128
            || self.tenant_id.trim() != self.tenant_id
            || self.tenant_id.chars().any(char::is_control)
            || !self.page.valid()
        {
            return Err(ObservationFailureV1::InvalidInput);
        }
        Ok(())
    }

    /// The current generic topic identity already determines its context.
    /// For an existing visa scope the database resolves the owned context
    /// from the exact business selector; it never trusts an external hash.
    pub fn context_key(&self) -> Result<Option<String>, ObservationFailureV1> {
        match self
            .scope
            .normalized()
            .map_err(|_| ObservationFailureV1::InvalidInput)?
        {
            PlanningScopeV1::Topic(topic) => Ok(Some(
                TopicContextIdentity::new(&topic.site_key, &topic.topic_key)
                    .map_err(|_| ObservationFailureV1::InvalidInput)?
                    .context_key()
                    .to_owned(),
            )),
            PlanningScopeV1::Visa(_) => Ok(None),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SiteScopeStatusV1 {
    Active,
    Stale,
    Deprecated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SiteLifecycleV1 {
    Candidate,
    Planned,
    DraftReady,
    ReviewRequired,
    Approved,
    Published,
    Stale,
    NeedsRebuild,
    Deprecated,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmsPageStatusV1 {
    Planned,
    BlueprintReady,
    DraftReady,
    ReviewRequired,
    Approved,
    Blocked,
    Published,
    Stale,
    NeedsRebuild,
    Deprecated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmsRevisionStatusV1 {
    Draft,
    ReviewRequired,
    Approved,
    Blocked,
    Published,
    Superseded,
    RolledBack,
    Deprecated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PublicationEventKindV1 {
    SeoPagePublished,
    SeoPageRolledBack,
    SeoPageDeprecated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SitePublicationEventV1 {
    pub event_key: String,
    pub kind: PublicationEventKindV1,
    pub revision_id: Option<String>,
    pub occurred_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SitePageStateV1 {
    pub page_key: String,
    pub canonical_url_path: String,
    pub parent_page_key: Option<String>,
    pub hierarchy_depth: u32,
    pub lifecycle: SiteLifecycleV1,
    pub cms_status: Option<CmsPageStatusV1>,
    pub current_revision_id: Option<String>,
    pub current_revision_status: Option<CmsRevisionStatusV1>,
    pub published_at: Option<String>,
    pub last_publication_event: Option<SitePublicationEventV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteStateSnapshotV1 {
    pub request: SiteStateRequestV1,
    /// Resolved by the authoritative owner, for diagnostics and typed reuse.
    pub scope_signature: String,
    pub observed_at: String,
    pub market: String,
    pub locale: String,
    pub status: SiteScopeStatusV1,
    pub pages: Vec<SitePageStateV1>,
    pub next_after: Option<String>,
}

impl SiteStateSnapshotV1 {
    pub fn validate_for(&self, request: &SiteStateRequestV1) -> Result<(), ObservationFailureV1> {
        request.validate(&request.tenant_id)?;
        let signature = request
            .scope
            .signature()
            .map_err(|_| ObservationFailureV1::InvalidInput)?;
        if &self.request != request
            || self.scope_signature != signature
            || self.observed_at.is_empty()
            || self.market.is_empty()
            || self.locale.is_empty()
            || !request.page.valid_result(
                self.pages.iter().map(|page| page.page_key.as_str()),
                self.next_after.as_deref(),
            )
            || self.pages.iter().any(|page| {
                !page.canonical_url_path.starts_with('/')
                    || page.current_revision_id.is_some() != page.current_revision_status.is_some()
                    || (page.cms_status.is_none()
                        && (page.current_revision_id.is_some() || page.published_at.is_some()))
            })
        {
            return Err(ObservationFailureV1::EvidenceInvalid);
        }
        Ok(())
    }
}

pub struct ReadSiteState;

impl Operation for ReadSiteState {
    type Input = SiteStateRequestV1;
    type Output = SiteStateSnapshotV1;
    type Failure = ObservationFailureV1;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "site.state.read".into(),
                revision: 1,
            },
            owner: "postgres_store".into(),
            inputs: BTreeMap::from([(
                "input".into(),
                ArtifactSchema {
                    id: "site.state.read_request".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                "output".into(),
                ArtifactSchema {
                    id: "site.state.snapshot".into(),
                    revision: 1,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from([EffectId::from("postgres.site_state.read")]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

fn overview_page() -> ObservationPageV1 {
    ObservationPageV1 {
        after: None,
        limit: 10,
    }
}

/// Omit topic_key for the site's current settings. Attempts are reservations, never proof of effects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteOverviewQuery {
    pub tenant_id: String,
    pub site_key: String,
    pub topic_key: Option<String>,
    pub operation: Option<String>,
    pub object: Option<String>,
    pub since: Option<u64>,
    pub before: Option<u64>,
    #[serde(default = "overview_page")]
    pub page: ObservationPageV1,
}

impl SiteOverviewQuery {
    pub fn context(&self, tenant: &str) -> Result<String, ObservationFailureV1> {
        if self.tenant_id != tenant
            || tenant.is_empty()
            || !self.page.valid()
            || self.operation.iter().chain(self.object.iter()).any(|x| {
                x.is_empty() || x.len() > 128 || x.trim() != x || x.chars().any(char::is_control)
            })
            || self.since.zip(self.before).is_some_and(|(s, b)| s >= b)
            || self
                .since
                .iter()
                .chain(self.before.iter())
                .any(|x| *x > 253402300799)
        {
            return Err(ObservationFailureV1::InvalidInput);
        }
        let Some(topic) = &self.topic_key else {
            if !crate::site_project::site_key(&self.site_key)
                || self.operation.is_some()
                || self.object.is_some()
                || self.since.is_some()
                || self.before.is_some()
                || self.page.after.is_some()
            {
                return Err(ObservationFailureV1::InvalidInput);
            }
            return Ok(format!("site|{}", self.site_key));
        };
        TopicContextIdentity::new(&self.site_key, topic)
            .map(|x| x.context_key().to_string())
            .map_err(|_| ObservationFailureV1::InvalidInput)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttemptSummary {
    pub request_id: String,
    pub issued_at: String,
    pub operations: Vec<OperationRef>,
    pub object: Option<String>,
    pub revoked: bool,
    pub expired: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteOverview {
    pub request: SiteOverviewQuery,
    pub observed_at: String,
    pub project_revision: Option<u64>,
    /// Present only on the site view for revisions with an editorial brief.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<crate::site_identity::SiteSnapshot>,
    pub topic_revision: Option<u64>,
    /// Absent when the policy does not allow the corresponding read.
    pub authored_snapshots: Option<u64>,
    pub captured_pages: Option<u64>,
    pub open_questions: Option<u64>,
    pub confirmed_claims: Option<u64>,
    /// Observed explicit fact editions, never inferred from project locales.
    pub fact_editions: Option<Vec<truth_domain::knowledge_editions::Edition>>,
    pub attempts: Vec<AttemptSummary>,
    pub next_after: Option<String>,
    pub history_required: bool,
    pub historical_coverage_complete: bool,
}

pub struct ReadSiteOverview;
impl Operation for ReadSiteOverview {
    type Input = SiteOverviewQuery;
    type Output = SiteOverview;
    type Failure = ObservationFailureV1;
    fn contract() -> OperationContract {
        let mut contract = ReadSiteState::contract();
        contract.reference = OperationRef {
            id: "site.state.read".into(),
            revision: 2,
        };
        contract.inputs = BTreeMap::from([(
            "input".into(),
            ArtifactSchema {
                id: "site.state.read.request".into(),
                revision: 2,
            },
        )]);
        contract.outputs = BTreeMap::from([(
            "output".into(),
            ArtifactSchema {
                id: "site.state.overview".into(),
                revision: 2,
            },
        )]);
        contract
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_scope_and_independent_read_contract() {
        let mut input = SiteStateRequestV1 {
            tenant_id: "tenant".into(),
            scope: PlanningScopeV1::Topic(crate::TopicPlanningScopeV1 {
                market: "global".into(),
                locale: "en".into(),
                site_key: "example".into(),
                topic_key: "support".into(),
                raw_scope_tuple: None,
                scope_signature: None,
            }),
            page: ObservationPageV1 {
                after: None,
                limit: 10,
            },
        };
        assert!(input.validate("tenant").is_ok());
        assert!(input.validate("foreign").is_err());
        assert_eq!(
            input.context_key().unwrap().as_deref(),
            Some("topic|example|support")
        );
        let PlanningScopeV1::Topic(topic) = &mut input.scope else {
            panic!("expected topic");
        };
        topic.scope_signature = Some("untrusted".into());
        assert!(input.validate("tenant").is_err());
        assert_eq!(ReadSiteState::contract().inputs.len(), 1);
        assert_eq!(ReadSiteState::contract().outputs.len(), 1);
        assert_eq!(ReadSiteState::contract().effects.len(), 1);
    }
}
