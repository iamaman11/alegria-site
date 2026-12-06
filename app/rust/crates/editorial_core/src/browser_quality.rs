//! Shared typed browser observation contract. No browser, network or SQL here.
use operation_protocol::{owner_content_hash, Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::publishing_contracts::{publishing_contract, PublishingFailureV1 as Failure};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserObservationSourceV1 {
    CallerSupplied,
    OfflineSnapshot { content_hash: String },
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
    pub dom_content_loaded_ms: Option<u64>,
    pub load_event_ms: Option<u64>,
    pub largest_contentful_paint_ms: Option<u64>,
    pub cumulative_layout_shift_millionths: Option<u64>,
    pub console_error_count: Option<u32>,
    pub request_failure_count: Option<u32>,
    pub images_missing_alt: Option<u32>,
}

/// Observe a supplied exact HTML snapshot in a real browser with no network
/// or page scripts. URL is provenance only, never a browser navigation target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BrowserObserveRequestV1 {
    pub url: String,
    pub html: String,
    pub content_hash: String,
    pub viewport_width_css_px: u32,
    pub viewport_height_css_px: u32,
}

impl BrowserObserveRequestV1 {
    pub fn validate(&self) -> Result<(), Failure> {
        let url = Url::parse(&self.url).map_err(|_| Failure::InvalidInput)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || self.viewport_width_css_px == 0
            || self.viewport_height_css_px == 0
            || i32::try_from(self.viewport_width_css_px).is_err()
            || i32::try_from(self.viewport_height_css_px).is_err()
        {
            return Err(Failure::InvalidInput);
        }
        if owner_content_hash(self.html.as_bytes()) != self.content_hash {
            return Err(Failure::ContentMismatch);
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
            url: "https://example.test/guide".into(),
            html: html.into(),
            content_hash: owner_content_hash(html.as_bytes()),
            viewport_width_css_px: 360,
            viewport_height_css_px: 800,
        };
        input.validate().unwrap();
        input.html.push('!');
        assert_eq!(input.validate(), Err(Failure::ContentMismatch));
        input.html.pop();
        input.url = "file:///etc/passwd".into();
        assert_eq!(input.validate(), Err(Failure::InvalidInput));
    }
}
