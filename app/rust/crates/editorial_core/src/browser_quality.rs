//! Shared typed browser observation contract. No browser, network or SQL here.
use operation_protocol::{owner_content_hash, Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

pub use web_fetch_contracts::WebFetchRequestV1;

use crate::publishing_contracts::{publishing_contract, PublishingFailureV1 as Failure};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserObservationSourceV1 {
    CallerSupplied,
    OfflineSnapshot {
        content_hash: String,
    },
    /// Exact supplied HTML rendered with scripts, no external resources.
    OfflineDynamicSnapshot {
        content_hash: String,
    },
    /// A current, independently fetched document rendered in an offline,
    /// script-disabled browser with mediated GETs for static resources.
    LiveStaticPage {
        requested_url: String,
        content_hash: String,
        validated_redirects: u8,
        loaded_resources: u32,
        blocked_resources: u32,
        redirected_resources_not_rendered: u32,
        failed_resources: u32,
    },
    /// Bounded script-enabled render with mediated GETs only. Not a normal
    /// online session, field CWV, or proof of arbitrary application behavior.
    LiveDynamicPage {
        requested_url: String,
        content_hash: String,
        validated_redirects: u8,
        loaded_resources: u32,
        blocked_resources: u32,
        redirected_resources_not_rendered: u32,
        failed_resources: u32,
    },
}

/// Shared browser measurement DTO. None means unmeasured, not zero.
/// Source describes the measurement mode, not proof of caller authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserObservationV1 {
    pub source: BrowserObservationSourceV1,
    pub url: String,
    pub viewport_width_css_px: u32,
    pub viewport_height_css_px: u32,
    pub document_scroll_width_css_px: Option<u32>,
    pub document_client_width_css_px: Option<u32>,
    pub http_status: Option<u16>,
    /// Navigation timing to DOMContentLoaded start. Owner-mediated modes
    /// measure the bounded render, not end-to-end live navigation latency.
    pub dom_content_loaded_ms: Option<u64>,
    /// Navigation timing to load event start, with the same source semantics.
    pub load_event_ms: Option<u64>,
    /// Main-frame paint observed by the end of the bounded render. In
    /// mediated modes this is not field LCP or full page lifecycle evidence.
    pub largest_contentful_paint_ms: Option<u64>,
    /// Maximum main-frame session window observed by sampling time. Mediated
    /// modes report it only after an observed paint, not as a fabricated zero.
    pub cumulative_layout_shift_millionths: Option<u64>,
    /// Console error calls and uncaught script exceptions observed in the
    /// sampled main target. None when site scripts were not enabled.
    pub console_error_count: Option<u32>,
    /// Observed failed browser requests, including deliberately denied
    /// resources, in the bounded render; not origin server availability.
    pub request_failure_count: Option<u32>,
    pub images_missing_alt: Option<u32>,
}

/// Independent request: either exact supplied bytes or a real admitted
/// public HTTPS capture. Never pass a browser target as an untyped string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserObserveSourceV1 {
    OfflineSnapshot {
        url: String,
        html: String,
        content_hash: String,
    },
    LiveStaticPage {
        request: WebFetchRequestV1,
    },
    OfflineDynamicSnapshot {
        url: String,
        html: String,
        content_hash: String,
    },
    LiveDynamicPage {
        request: WebFetchRequestV1,
    },
}

impl BrowserObserveSourceV1 {
    /// Requested mode only; this never grants execution or egress authority.
    pub fn requests_scripts(&self) -> bool {
        matches!(
            self,
            Self::OfflineDynamicSnapshot { .. } | Self::LiveDynamicPage { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserObserveRequestV1 {
    pub source: BrowserObserveSourceV1,
    pub viewport_width_css_px: u32,
    pub viewport_height_css_px: u32,
}

/// Read only from the independently authenticated SQL owner authority.
/// Never a member of the caller's BrowserObserveRequestV1.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserEgressAuthorityV1 {
    pub allowed_hosts: std::collections::BTreeSet<String>,
    pub max_response_bytes: u32,
    pub max_redirects: u8,
    pub timeout_seconds: u8,
}

impl BrowserEgressAuthorityV1 {
    pub fn authorize(
        &self,
        tenant: &str,
        request: &WebFetchRequestV1,
    ) -> Result<web_fetch_contracts::runtime_policy::OperatorFetchPolicyV1, Failure> {
        let operator = web_fetch_contracts::runtime_policy::OperatorFetchPolicyV1 {
            authorized_tenant_id: tenant.into(),
            allowed_hosts: self.allowed_hosts.clone(),
            max_response_bytes: self.max_response_bytes,
            max_redirects: self.max_redirects,
            timeout_seconds: self.timeout_seconds,
        };
        operator
            .authorize(request)
            .map_err(|_| Failure::BrowserNetworkNotAdmitted)?;
        Ok(operator)
    }
}

impl BrowserObserveRequestV1 {
    pub fn validate(&self) -> Result<(), Failure> {
        if self.viewport_width_css_px == 0
            || self.viewport_height_css_px == 0
            || i32::try_from(self.viewport_width_css_px).is_err()
            || i32::try_from(self.viewport_height_css_px).is_err()
        {
            return Err(Failure::InvalidInput);
        }
        match &self.source {
            BrowserObserveSourceV1::OfflineSnapshot {
                url,
                html,
                content_hash,
            }
            | BrowserObserveSourceV1::OfflineDynamicSnapshot {
                url,
                html,
                content_hash,
            } => {
                let url = Url::parse(url).map_err(|_| Failure::InvalidInput)?;
                if !matches!(url.scheme(), "http" | "https")
                    || url.host_str().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.fragment().is_some()
                {
                    return Err(Failure::InvalidInput);
                }
                if owner_content_hash(html.as_bytes()) != *content_hash {
                    return Err(Failure::ContentMismatch);
                }
            }
            BrowserObserveSourceV1::LiveStaticPage { request }
            | BrowserObserveSourceV1::LiveDynamicPage { request } => {
                web_fetch_contracts::validate_static_web_fetch_request_v1(request)
                    .map_err(|_| Failure::InvalidInput)?;
            }
        }
        Ok(())
    }
}

pub struct ObserveBrowserQuality;

impl Operation for ObserveBrowserQuality {
    type Input = BrowserObserveRequestV1;
    type Output = BrowserObservationV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        publishing_contract(
            "quality.browser.observe",
            "publication_runtime",
            &[("input", "quality.browser.observe_request")],
            ("output", "quality.browser.observation"),
            Some("publication.browser.observe"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_snapshot_identity_and_viewport_are_required() {
        let html = "<h1>Preview</h1>";
        let mut input = BrowserObserveRequestV1 {
            source: BrowserObserveSourceV1::OfflineSnapshot {
                url: "https://example.test/guide".into(),
                html: html.into(),
                content_hash: owner_content_hash(html.as_bytes()),
            },
            viewport_width_css_px: 360,
            viewport_height_css_px: 800,
        };
        input.validate().unwrap();
        if let BrowserObserveSourceV1::OfflineSnapshot { html, .. } = &mut input.source {
            html.push('!');
        }
        assert_eq!(input.validate(), Err(Failure::ContentMismatch));
        if let BrowserObserveSourceV1::OfflineSnapshot { html, url, .. } = &mut input.source {
            html.pop();
            *url = "file:///etc/passwd".into();
        }
        assert_eq!(input.validate(), Err(Failure::InvalidInput));
    }

    #[test]
    fn live_request_cannot_authorize_its_own_tenant_or_hosts() {
        use std::collections::BTreeSet;

        let request = WebFetchRequestV1 {
            tenant_id: "tenant-a".into(),
            source_url: "https://www.example.com/".into(),
            allowed_hosts: BTreeSet::from(["www.example.com".into()]),
            max_response_bytes: 4096,
            max_redirects: 2,
            timeout_seconds: 10,
        };
        let input = BrowserObserveRequestV1 {
            source: BrowserObserveSourceV1::LiveStaticPage {
                request: request.clone(),
            },
            viewport_width_css_px: 360,
            viewport_height_css_px: 800,
        };
        input.validate().unwrap();
        let mut dynamic = input.clone();
        dynamic.source = BrowserObserveSourceV1::LiveDynamicPage {
            request: request.clone(),
        };
        assert!(dynamic.source.requests_scripts());
        dynamic.validate().unwrap();
        assert!(!input.source.requests_scripts());
        let authority = BrowserEgressAuthorityV1 {
            allowed_hosts: request.allowed_hosts.clone(),
            max_response_bytes: 4096,
            max_redirects: 2,
            timeout_seconds: 10,
        };
        assert!(authority.authorize("tenant-a", &request).is_ok());
        assert_eq!(
            authority.authorize("tenant-b", &request),
            Err(Failure::BrowserNetworkNotAdmitted)
        );
        let mut denied = authority;
        denied.allowed_hosts = BTreeSet::from(["www.example.net".into()]);
        assert_eq!(
            denied.authorize("tenant-a", &request),
            Err(Failure::BrowserNetworkNotAdmitted)
        );
    }
}
