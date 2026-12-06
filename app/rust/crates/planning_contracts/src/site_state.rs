//! Independent read-only observation of the canonical site's stored state.
//! This is not a remote availability check or a replacement for reconciliation.
use operation_protocol::{
    ArtifactSchema, EffectId, IdempotencyPolicy, Operation, OperationContract, OperationRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use truth_domain::observation_contract::{
    ObservationFailureV1, ObservationPageV1, ObservationScopeV1,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SiteStateRequestV1 {
    pub scope: ObservationScopeV1,
    pub scope_signature: String,
    pub page: ObservationPageV1,
}

impl SiteStateRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), ObservationFailureV1> {
        if self.scope.valid_for(tenant)
            && self.scope_signature.len() == 64
            && self
                .scope_signature
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            && self.page.valid()
        {
            Ok(())
        } else {
            Err(ObservationFailureV1::InvalidInput)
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
    pub observed_at: String,
    pub market: String,
    pub locale: String,
    pub status: SiteScopeStatusV1,
    pub pages: Vec<SitePageStateV1>,
    pub next_after: Option<String>,
}

impl SiteStateSnapshotV1 {
    pub fn validate_for(&self, request: &SiteStateRequestV1) -> Result<(), ObservationFailureV1> {
        request.validate(&request.scope.tenant_id)?;
        if &self.request != request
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_scope_and_independent_read_contract() {
        let mut input = SiteStateRequestV1 {
            scope: ObservationScopeV1 {
                tenant_id: "tenant".into(),
                context_key: "context".into(),
            },
            scope_signature: "a".repeat(64),
            page: ObservationPageV1 {
                after: None,
                limit: 10,
            },
        };
        assert!(input.validate("tenant").is_ok());
        assert!(input.validate("foreign").is_err());
        input.scope_signature = "untrusted".into();
        assert!(input.validate("tenant").is_err());
        assert_eq!(ReadSiteState::contract().inputs.len(), 1);
        assert_eq!(ReadSiteState::contract().outputs.len(), 1);
        assert_eq!(ReadSiteState::contract().effects.len(), 1);
    }
}
