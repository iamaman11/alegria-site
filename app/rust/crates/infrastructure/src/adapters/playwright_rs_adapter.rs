//! Native Playwright adapter for an exact, offline HTML snapshot. This is a
//! browser render, not a live site navigation or a network performance test.
pub use playwright_rs as playwright;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use playwright::protocol::FulfillOptions;
use playwright::{BrowserContextOptions, LaunchOptions, Playwright, Viewport};
use seo_steps::publishing_operations::browser_quality::{
    BrowserObservationSourceV1, BrowserObservationV1, BrowserObserveRequestV1,
};
use seo_steps::publishing_operations::PublishingFailureV1 as Failure;

pub fn adapter_name() -> &'static str {
    "playwright_rs_adapter"
}

// Never navigate to the caller's URL. The one admitted response is served by
// Playwright itself and every other intercepted request is aborted.
const SNAPSHOT_URL: &str = "https://preview.invalid/";
const CSP: &str = "default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; sandbox";
const BROWSER_DEADLINE: Duration = Duration::from_secs(30);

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
}

async fn render_snapshot(
    browser: &playwright::Browser,
    input: &BrowserObserveRequestV1,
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
        let html = Arc::new(input.html.clone());
        let served = Arc::new(AtomicBool::new(false));
        let served_in_route = Arc::clone(&served);
        context
            .route("**/*", move |route| {
                let html = Arc::clone(&html);
                let served = Arc::clone(&served_in_route);
                async move {
                    let request = route.request();
                    if request.url() == SNAPSHOT_URL
                        && request.method() == "GET"
                        && request.is_navigation_request()
                        && !served.swap(true, Ordering::SeqCst)
                    {
                        let headers = HashMap::from([
                            ("content-security-policy".into(), CSP.into()),
                            ("cache-control".into(), "no-store".into()),
                            ("x-content-type-options".into(), "nosniff".into()),
                        ]);
                        route
                            .fulfill(
                                FulfillOptions::builder()
                                    .status(200)
                                    .content_type("text/html; charset=utf-8")
                                    .headers(headers)
                                    .body_string(html.as_str())
                                    .build(),
                            )
                            .await
                    } else {
                        route.abort(None).await
                    }
                }
            })
            .await
            .map_err(|error| diagnose("install_route", error, Failure::BrowserNavigationFailed))?;
        let page = context
            .new_page()
            .await
            .map_err(|error| diagnose("new_page", error, Failure::BrowserUnavailable))?;
        page.goto(SNAPSHOT_URL, None)
            .await
            .map_err(|error| diagnose("goto_snapshot", error, Failure::BrowserNavigationFailed))?
            .ok_or(Failure::BrowserNavigationFailed)?;
        if !served.load(Ordering::SeqCst) {
            return Err(Failure::BrowserNavigationFailed);
        }
        // Fixed owner-authored measurement; page scripts are disabled.
        page.evaluate::<(), SnapshotMeasurements>(
            r#"() => ({
                url: location.href,
                viewport_width: window.innerWidth,
                viewport_height: window.innerHeight,
                scroll_width: document.documentElement.scrollWidth,
                client_width: document.documentElement.clientWidth,
                images_missing_alt: document.querySelectorAll('img:not([alt])').length
            })"#,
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

pub(super) async fn observe_snapshot(
    input: &BrowserObserveRequestV1,
) -> Result<BrowserObservationV1, Failure> {
    input.validate()?;
    // The browser and its driver must be installed as part of deployment.
    // No installation, fallback browser, disabled sandbox or live network.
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
            let measured = render_snapshot(&browser, input).await;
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
    let measured = result?;
    if measured.url != SNAPSHOT_URL
        || measured.viewport_width != input.viewport_width_css_px
        || measured.viewport_height != input.viewport_height_css_px
        || measured.client_width == 0
        || measured.scroll_width < measured.client_width
    {
        return Err(Failure::BrowserMeasurementFailed);
    }
    Ok(BrowserObservationV1 {
        source: BrowserObservationSourceV1::OfflineSnapshot {
            content_hash: input.content_hash.clone(),
        },
        url: input.url.clone(),
        viewport_width_css_px: measured.viewport_width,
        viewport_height_css_px: measured.viewport_height,
        document_scroll_width_css_px: Some(measured.scroll_width),
        document_client_width_css_px: Some(measured.client_width),
        // The fulfilled document is not a real HTTP observation, and policy-
        // blocked resources/scripts cannot prove live failure counts or CWV.
        http_status: None,
        dom_content_loaded_ms: None,
        load_event_ms: None,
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
