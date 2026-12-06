//! Native Playwright render of supplied or freshly acquired static HTML.
//! All browser network requests are blocked or fulfilled by the admitted GET transport.
//! Script execution and direct browser egress are not enabled.
pub use playwright_rs as playwright;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use playwright::protocol::FulfillOptions;
use playwright::{BrowserContextOptions, LaunchOptions, Playwright, Viewport};
use seo_steps::publishing_operations::browser_quality::{
    BrowserEgressAuthorityV1, BrowserObservationSourceV1, BrowserObservationV1,
    BrowserObserveRequestV1, BrowserObserveSourceV1,
};
use seo_steps::publishing_operations::PublishingFailureV1 as Failure;
use web_fetch_contracts::runtime_policy::{
    OperatorFetchPolicyV1, RuntimeWebFetchError, WebResponseKindV1,
};
use web_https_transport::NativeBrowserResourceSessionV1;

pub fn adapter_name() -> &'static str {
    "playwright_rs_adapter"
}

// Offline snapshots use a synthetic origin. Live static pages navigate only
// inside an offline context, fulfilled from the admitted native transport.
const SNAPSHOT_URL: &str = "https://preview.invalid/";
const CSP: &str = "default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; sandbox";
const LIVE_CSP: &str = "default-src 'none'; script-src 'none'; style-src 'unsafe-inline' https:; img-src https: data:; font-src https: data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; sandbox";
const BROWSER_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Default)]
struct ResourceCounts {
    loaded: AtomicU32,
    blocked: AtomicU32,
    redirected: AtomicU32,
    failed: AtomicU32,
    first_failure: Mutex<Option<Failure>>,
}

impl ResourceCounts {
    fn record_failure(&self, failure: Failure) {
        self.failed.fetch_add(1, Ordering::Relaxed);
        let mut first = self.first_failure.lock().expect("resource failure lock");
        if first.is_none() {
            *first = Some(failure);
        }
    }

    fn first_failure(&self) -> Option<Failure> {
        *self.first_failure.lock().expect("resource failure lock")
    }
}

// A successful HTTP transfer alone is not a successful browser resource.
// Require the MIME family expected by the requesting browser resource type.
fn resource_mime_matches(resource_type: &str, content_type: &str) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match resource_type {
        "stylesheet" => mime == "text/css",
        "image" => mime.starts_with("image/") && mime.len() > "image/".len(),
        "font" => {
            mime.starts_with("font/") && mime.len() > "font/".len()
                || matches!(
                    mime.as_str(),
                    "application/font-woff" | "application/vnd.ms-fontobject"
                )
        }
        _ => false,
    }
}

struct BrowserDocument {
    navigation_url: String,
    observed_url: String,
    body: Vec<u8>,
    mime: String,
    status: u16,
    source: BrowserObservationSourceV1,
    resources: Option<Arc<tokio::sync::Mutex<NativeBrowserResourceSessionV1>>>,
    counts: Arc<ResourceCounts>,
}

async fn prepare_document(
    input: &BrowserObserveRequestV1,
    operator: Option<OperatorFetchPolicyV1>,
) -> Result<BrowserDocument, Failure> {
    let counts = Arc::new(ResourceCounts::default());
    match &input.source {
        BrowserObserveSourceV1::OfflineSnapshot {
            url,
            html,
            content_hash,
        } => Ok(BrowserDocument {
            navigation_url: SNAPSHOT_URL.into(),
            observed_url: url.clone(),
            body: html.as_bytes().to_vec(),
            mime: "text/html; charset=utf-8".into(),
            status: 200,
            source: BrowserObservationSourceV1::OfflineSnapshot {
                content_hash: content_hash.clone(),
            },
            resources: None,
            counts,
        }),
        BrowserObserveSourceV1::LiveStaticPage { request } => {
            let operator = operator.ok_or(Failure::BrowserNetworkNotAdmitted)?;
            let requested_url = request.source_url.clone();
            let request = request.clone();
            let (session, capture) = tokio::task::spawn_blocking(move || {
                let url = request.source_url.clone();
                let mut session = NativeBrowserResourceSessionV1::new(request, operator)?;
                let capture = session.capture(&url, WebResponseKindV1::HtmlDocument)?;
                Ok::<_, web_fetch_contracts::runtime_policy::RuntimeWebFetchError>((
                    session, capture,
                ))
            })
            .await
            .map_err(|_| Failure::BrowserNetworkCaptureFailed)?
            .map_err(network_failure)?;
            let proof = capture.checked_transport;
            Ok(BrowserDocument {
                navigation_url: proof.final_url.clone(),
                observed_url: proof.final_url,
                body: capture.body_bytes,
                mime: proof.content_type,
                status: proof.status_code,
                source: BrowserObservationSourceV1::LiveStaticPage {
                    requested_url,
                    content_hash: proof.content_hash,
                    validated_redirects: proof.validated_redirects,
                    loaded_resources: 0,
                    blocked_resources: 0,
                    redirected_resources_not_rendered: 0,
                    failed_resources: 0,
                },
                resources: Some(Arc::new(tokio::sync::Mutex::new(session))),
                counts,
            })
        }
    }
}

fn network_failure(error: RuntimeWebFetchError) -> Failure {
    use RuntimeWebFetchError as E;
    let failure = match error {
        E::Static(_) | E::TenantNotAdmitted | E::OperatorHostDenied => {
            Failure::BrowserNetworkNotAdmitted
        }
        E::OperatorBudgetExceeded | E::RuntimeBudgetExceeded => {
            Failure::BrowserNetworkBudgetExceeded
        }
        E::MissingDnsAnswer => Failure::BrowserDnsUnavailable,
        E::UnsafeDnsAnswer | E::UnpinnedAddress => Failure::BrowserUnsafeDestination,
        E::TransportNotVerified => Failure::BrowserTlsPeerMismatch,
        E::RobotsNotAllowed => Failure::BrowserRobotsDenied,
        E::InvalidRedirect | E::RedirectLoop => Failure::BrowserRedirectRejected,
        E::NotHtmlSuccess | E::NotResourceSuccess => Failure::BrowserResponseRejected,
        E::InvalidContentHash => Failure::BrowserContentIntegrityFailed,
        E::TransportFailed => Failure::BrowserNetworkCaptureFailed,
    };
    tracing::warn!(failure = ?failure, "guarded browser HTTPS request refused or failed");
    failure
}

// Classify actual SDK failures without emitting HTML, URLs, process
// environment, credentials, or raw provider errors into shared logs.
fn sdk_failure(error: &playwright::Error, default: Failure) -> Failure {
    use playwright::Error;
    match error {
        Error::Context(_, source) => sdk_failure(source, default),
        Error::ServerNotFound | Error::DriverMisconfigured(_) => Failure::BrowserDriverUnavailable,
        Error::BrowserNotInstalled { .. } => Failure::BrowserNotInstalled,
        Error::Timeout(_) | Error::NavigationTimeout { .. } => Failure::BrowserTimedOut,
        Error::TypeMismatch { .. } | Error::UnknownObjectType(_) => {
            Failure::BrowserProtocolMismatch
        }
        Error::ProtocolError(message)
        | Error::ServerError(message)
        | Error::LaunchFailed(message) => {
            let message = message.to_ascii_lowercase();
            if message.contains("sandbox")
                || message.contains("failed to move to new namespace")
                || message.contains("zygote_host_impl_linux")
            {
                Failure::BrowserSandboxUnavailable
            } else if message.contains("executable doesn't exist")
                || message.contains("executable does not exist")
            {
                Failure::BrowserNotInstalled
            } else if message.contains("unknown method") || message.contains("unknown object") {
                Failure::BrowserProtocolMismatch
            } else {
                default
            }
        }
        _ => default,
    }
}

fn diagnose(stage: &'static str, error: playwright::Error, default: Failure) -> Failure {
    let failure = sdk_failure(&error, default);
    tracing::warn!(stage, failure = ?failure, "native browser observation failed");
    failure
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotMeasurements {
    url: String,
    viewport_width: u32,
    viewport_height: u32,
    scroll_width: u32,
    client_width: u32,
    images_missing_alt: u32,
    dom_content_loaded_ms: Option<u64>,
    load_event_ms: Option<u64>,
}

async fn render_snapshot(
    browser: &playwright::Browser,
    input: &BrowserObserveRequestV1,
    document: &BrowserDocument,
) -> Result<SnapshotMeasurements, Failure> {
    let context = browser
        .new_context_with_options(
            BrowserContextOptions::builder()
                .viewport(Viewport {
                    width: input.viewport_width_css_px,
                    height: input.viewport_height_css_px,
                })
                .offline(true)
                .javascript_enabled(false)
                .service_workers("block".into())
                .accept_downloads(false)
                .build(),
        )
        .await
        .map_err(|error| diagnose("new_context", error, Failure::BrowserUnavailable))?;
    let result = tokio::time::timeout(BROWSER_DEADLINE, async {
        let body = Arc::new(document.body.clone());
        let target = Arc::new(document.navigation_url.clone());
        let mime = Arc::new(document.mime.clone());
        let status = document.status;
        let resources = document.resources.clone();
        let counts = Arc::clone(&document.counts);
        let policy = if resources.is_some() { LIVE_CSP } else { CSP };
        let served = Arc::new(AtomicBool::new(false));
        let served_in_route = Arc::clone(&served);
        context
            .route("**/*", move |route| {
                let body = Arc::clone(&body);
                let target = Arc::clone(&target);
                let mime = Arc::clone(&mime);
                let served = Arc::clone(&served_in_route);
                let resources = resources.clone();
                let counts = Arc::clone(&counts);
                async move {
                    let request = route.request();
                    if request.url() == target.as_str()
                        && request.method() == "GET"
                        && request.is_navigation_request()
                        && !served.swap(true, Ordering::SeqCst)
                    {
                        let headers = HashMap::from([
                            ("content-security-policy".into(), policy.into()),
                            ("cache-control".into(), "no-store".into()),
                            ("x-content-type-options".into(), "nosniff".into()),
                        ]);
                        return route
                            .fulfill(
                                FulfillOptions::builder()
                                    .status(status)
                                    .content_type(mime.as_str())
                                    .headers(headers)
                                    .body(body.as_ref().clone())
                                    .build(),
                            )
                            .await;
                    }
                    // No native browser request is continued. Only GET
                    // stylesheet/image/font bytes acquired by the trusted
                    // transport may be supplied to the offline browser.
                    let Some(session) = resources else {
                        return route.abort(None).await;
                    };
                    if request.method() != "GET"
                        || !matches!(request.resource_type(), "stylesheet" | "image" | "font")
                    {
                        counts.blocked.fetch_add(1, Ordering::Relaxed);
                        return route.abort(None).await;
                    }
                    let resource_type = request.resource_type().to_owned();
                    let url = request.url().to_owned();
                    let fetch_url = url.clone();
                    let mut session = session.lock_owned().await;
                    let capture = tokio::task::spawn_blocking(move || {
                        session.capture_browser_resource(&fetch_url)
                    })
                    .await;
                    match capture {
                        Ok(Ok(Some(resource))) => {
                            let proof = resource.checked_transport;
                            // Do not pretend final redirect bytes were served
                            // at the original URL (relative CSS and origin
                            // semantics could differ). Report this explicitly.
                            if proof.final_url != url {
                                counts.redirected.fetch_add(1, Ordering::Relaxed);
                                return route.abort(None).await;
                            }
                            if !resource_mime_matches(&resource_type, &proof.content_type) {
                                counts.record_failure(Failure::BrowserResponseRejected);
                                return route.abort(None).await;
                            }
                            let headers = HashMap::from([
                                ("cache-control".into(), "no-store".into()),
                                ("x-content-type-options".into(), "nosniff".into()),
                            ]);
                            let response = route
                                .fulfill(
                                    FulfillOptions::builder()
                                        .status(proof.status_code)
                                        .content_type(proof.content_type)
                                        .headers(headers)
                                        .body(resource.body_bytes)
                                        .build(),
                                )
                                .await;
                            if response.is_ok() {
                                counts.loaded.fetch_add(1, Ordering::Relaxed);
                            } else {
                                counts.record_failure(Failure::BrowserNavigationFailed);
                            }
                            response
                        }
                        Ok(Ok(None)) => {
                            counts.blocked.fetch_add(1, Ordering::Relaxed);
                            route.abort(None).await
                        }
                        Ok(Err(error)) => {
                            counts.record_failure(network_failure(error));
                            route.abort(None).await
                        }
                        Err(_) => {
                            tracing::warn!("guarded browser resource task failed");
                            counts.record_failure(Failure::BrowserNetworkCaptureFailed);
                            route.abort(None).await
                        }
                    }
                }
            })
            .await
            .map_err(|error| diagnose("install_route", error, Failure::BrowserNavigationFailed))?;
        let page = context
            .new_page()
            .await
            .map_err(|error| diagnose("new_page", error, Failure::BrowserUnavailable))?;
        page.goto(&document.navigation_url, None)
            .await
            .map_err(|error| diagnose("goto_snapshot", error, Failure::BrowserNavigationFailed))?
            .ok_or(Failure::BrowserNavigationFailed)?;
        if !served.load(Ordering::SeqCst) {
            return Err(Failure::BrowserNavigationFailed);
        }
        // Fixed owner-authored measurement; page scripts are disabled.
        page.evaluate::<(), SnapshotMeasurements>(
            r#"() => {
                const navigation = performance.getEntriesByType('navigation')[0];
                const elapsed = value => Number.isFinite(value) && value > 0
                    ? Math.round(value) : null;
                return {
                    url: location.href,
                    viewport_width: window.innerWidth,
                    viewport_height: window.innerHeight,
                    scroll_width: document.documentElement.scrollWidth,
                    client_width: document.documentElement.clientWidth,
                    images_missing_alt: document.querySelectorAll('img:not([alt])').length,
                    dom_content_loaded_ms: elapsed(navigation?.domContentLoadedEventStart),
                    load_event_ms: elapsed(navigation?.loadEventStart)
                };
            }"#,
            None,
        )
        .await
        .map_err(|error| diagnose("measure_dom", error, Failure::BrowserMeasurementFailed))
    })
    .await
    .map_err(|_| Failure::BrowserTimedOut)
    .and_then(|result| result);
    tokio::time::timeout(BROWSER_DEADLINE, context.close())
        .await
        .map_err(|_| Failure::BrowserCleanupFailed)?
        .map_err(|error| diagnose("close_context", error, Failure::BrowserCleanupFailed))?;
    result
}

pub(super) async fn observe(
    input: &BrowserObserveRequestV1,
    tenant: &str,
    authority: Option<&BrowserEgressAuthorityV1>,
) -> Result<BrowserObservationV1, Failure> {
    input.validate()?;
    let operator = match &input.source {
        BrowserObserveSourceV1::OfflineSnapshot { .. } => None,
        BrowserObserveSourceV1::LiveStaticPage { request } => Some(
            authority
                .ok_or(Failure::BrowserNetworkNotAdmitted)?
                .authorize(tenant, request)?,
        ),
    };
    // Check admission before launching anything, and browser availability
    // before acquiring a public document. No network effect on launch failure.
    let playwright = tokio::time::timeout(BROWSER_DEADLINE, Playwright::launch())
        .await
        .map_err(|_| Failure::BrowserTimedOut)?
        .map_err(|error| diagnose("launch_driver", error, Failure::BrowserDriverUnavailable))?;
    let browser = playwright
        .chromium()
        .launch_with_options(
            LaunchOptions::new()
                .headless(true)
                .chromium_sandbox(true)
                .timeout(BROWSER_DEADLINE.as_millis() as f64),
        )
        .await;
    let result = match browser {
        Ok(browser) => {
            let measured = match prepare_document(input, operator).await {
                Ok(document) => render_snapshot(&browser, input, &document)
                    .await
                    .map(|measured| (document, measured)),
                Err(error) => Err(error),
            };
            let closed = tokio::time::timeout(BROWSER_DEADLINE, browser.close()).await;
            match closed {
                Ok(Ok(())) => measured,
                Ok(Err(error)) => Err(diagnose(
                    "close_browser",
                    error,
                    Failure::BrowserCleanupFailed,
                )),
                Err(_) => Err(Failure::BrowserCleanupFailed),
            }
        }
        Err(error) => Err(diagnose(
            "launch_chromium",
            error,
            Failure::BrowserUnavailable,
        )),
    };
    tokio::time::timeout(BROWSER_DEADLINE, playwright.shutdown())
        .await
        .map_err(|_| Failure::BrowserCleanupFailed)?
        .map_err(|error| diagnose("shutdown_driver", error, Failure::BrowserCleanupFailed))?;
    let (mut document, measured) = result?;
    // A real failed admitted transfer is not a successful live observation.
    // Preserve the first typed failure in the native owner result rather than
    // reporting a superficially valid geometry measurement from a broken page.
    if let Some(failure) = document.counts.first_failure() {
        return Err(failure);
    }
    if measured.url != document.navigation_url
        || measured.viewport_width != input.viewport_width_css_px
        || measured.viewport_height != input.viewport_height_css_px
        || measured.client_width == 0
        || measured.scroll_width < measured.client_width
        || !matches!(
            (measured.dom_content_loaded_ms, measured.load_event_ms),
            (Some(dom), Some(load)) if dom <= load
        )
    {
        return Err(Failure::BrowserMeasurementFailed);
    }
    let http_status = if let BrowserObservationSourceV1::LiveStaticPage {
        loaded_resources,
        blocked_resources,
        redirected_resources_not_rendered,
        failed_resources,
        ..
    } = &mut document.source
    {
        *loaded_resources = document.counts.loaded.load(Ordering::Relaxed);
        *blocked_resources = document.counts.blocked.load(Ordering::Relaxed);
        *redirected_resources_not_rendered = document.counts.redirected.load(Ordering::Relaxed);
        *failed_resources = document.counts.failed.load(Ordering::Relaxed);
        Some(document.status)
    } else {
        None
    };
    Ok(BrowserObservationV1 {
        source: document.source,
        url: document.observed_url,
        viewport_width_css_px: measured.viewport_width,
        viewport_height_css_px: measured.viewport_height,
        document_scroll_width_css_px: Some(measured.scroll_width),
        document_client_width_css_px: Some(measured.client_width),
        // Only live static mode has an actual HTTPS status. Navigation
        // timings measure this mediated browser render, not end-to-end live
        // navigation. Dynamic CWV, console and network remain unmeasured.
        http_status,
        dom_content_loaded_ms: measured.dom_content_loaded_ms,
        load_event_ms: measured.load_event_ms,
        largest_contentful_paint_ms: None,
        cumulative_layout_shift_millionths: None,
        console_error_count: None,
        request_failure_count: None,
        images_missing_alt: Some(measured.images_missing_alt),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_resources_require_the_expected_media_type() {
        assert!(resource_mime_matches(
            "stylesheet",
            "text/css; charset=utf-8"
        ));
        assert!(resource_mime_matches("image", "image/png"));
        assert!(resource_mime_matches("font", "font/woff2"));
        assert!(resource_mime_matches("font", "application/font-woff"));
        assert!(!resource_mime_matches("stylesheet", "text/html"));
        assert!(!resource_mime_matches("image", "application/javascript"));
        assert!(!resource_mime_matches("font", "application/octet-stream"));
        assert!(!resource_mime_matches("script", "application/javascript"));
        assert!(!resource_mime_matches("image", "image/"));
    }

    #[test]
    fn first_resource_failure_is_retained_without_masking() {
        let counts = ResourceCounts::default();
        assert_eq!(counts.first_failure(), None);
        counts.record_failure(Failure::BrowserUnsafeDestination);
        counts.record_failure(Failure::BrowserNetworkBudgetExceeded);
        assert_eq!(
            counts.first_failure(),
            Some(Failure::BrowserUnsafeDestination)
        );
        assert_eq!(counts.failed.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn guarded_network_failures_retain_exact_safe_category() {
        use RuntimeWebFetchError as E;
        for (error, expected) in [
            (E::MissingDnsAnswer, Failure::BrowserDnsUnavailable),
            (E::UnsafeDnsAnswer, Failure::BrowserUnsafeDestination),
            (E::TransportNotVerified, Failure::BrowserTlsPeerMismatch),
            (E::RobotsNotAllowed, Failure::BrowserRobotsDenied),
            (
                E::RuntimeBudgetExceeded,
                Failure::BrowserNetworkBudgetExceeded,
            ),
            (E::RedirectLoop, Failure::BrowserRedirectRejected),
            (E::NotResourceSuccess, Failure::BrowserResponseRejected),
            (
                E::InvalidContentHash,
                Failure::BrowserContentIntegrityFailed,
            ),
        ] {
            assert_eq!(network_failure(error), expected);
        }
    }

    #[test]
    fn native_browser_failures_preserve_actionable_reason_without_raw_details() {
        assert_eq!(
            sdk_failure(
                &playwright::Error::DriverMisconfigured("private path".into()),
                Failure::BrowserUnavailable
            ),
            Failure::BrowserDriverUnavailable
        );
        assert_eq!(
            sdk_failure(
                &playwright::Error::ServerError("No usable sandbox!".into()),
                Failure::BrowserUnavailable
            ),
            Failure::BrowserSandboxUnavailable
        );
        assert_eq!(
            sdk_failure(
                &playwright::Error::NavigationTimeout {
                    url: "https://preview.invalid/".into(),
                    duration_ms: 30_000,
                },
                Failure::BrowserNavigationFailed
            ),
            Failure::BrowserTimedOut
        );
    }
}
