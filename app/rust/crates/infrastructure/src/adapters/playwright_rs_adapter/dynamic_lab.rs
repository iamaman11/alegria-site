//! Native, main-frame laboratory measurement, not field Core Web Vitals.
//! Shared by the script-disabled production render and controlled dynamic
//! acceptance. Enabling collection does not enable page scripts.
use super::{decode_cdp_reply, Failure, FrameTreeReply};
use playwright_rs::protocol::CDPSession;
#[cfg(test)]
use playwright_rs::{Browser, BrowserContextOptions, Viewport};
use serde::Deserialize;
use serde_json::json;
use std::sync::{Arc, Mutex};
#[cfg(test)]
use tokio::sync::Notify;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineNotification {
    event: TimelineEvent,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimelineEvent {
    frame_id: String,
    #[serde(rename = "type")]
    kind: String,
    time: f64,
    layout_shift_details: Option<LayoutShift>,
    lcp_details: Option<LargestPaint>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LayoutShift {
    had_recent_input: bool,
    value: f64,
}

#[derive(Debug, Deserialize)]
struct LargestPaint {
    size: f64,
}

#[derive(Deserialize)]
struct ConsoleEvent {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExceptionEvent {
    exception_details: ExceptionIdentity,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExceptionIdentity {
    exception_id: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FailedRequest {
    request_id: String,
}

#[derive(Debug, Default)]
struct Metrics {
    lcp_epoch_seconds: Option<f64>,
    cls: LayoutWindow,
    console_errors: u32,
    failed_requests: u32,
    protocol_failed: bool,
}

#[derive(Debug, Default)]
struct LayoutWindow {
    start: Option<f64>,
    last: Option<f64>,
    current: f64,
    maximum: f64,
}

impl LayoutWindow {
    fn record(&mut self, time: f64, shift: LayoutShift) -> Result<(), Failure> {
        if !time.is_finite()
            || !shift.value.is_finite()
            || !(0.0..=1.0).contains(&shift.value)
            || self.last.is_some_and(|last| time < last)
        {
            return Err(Failure::BrowserProtocolMismatch);
        }
        if shift.had_recent_input {
            return Ok(());
        }
        // CLS is the maximum session window, with a gap <1s and total
        // duration <5s; it is not the lifetime sum of layout shifts.
        let same_window = matches!(
            (self.start, self.last),
            (Some(start), Some(last)) if time - last < 1.0 && time - start < 5.0
        );
        if !same_window {
            self.start = Some(time);
            self.current = 0.0;
        }
        self.current += shift.value;
        self.last = Some(time);
        self.maximum = self.maximum.max(self.current);
        Ok(())
    }
}

impl Metrics {
    fn timeline(&mut self, frame: &str, event: TimelineEvent) -> Result<(), Failure> {
        if event.frame_id != frame {
            return Ok(());
        }
        if !event.time.is_finite() || event.time <= 0.0 {
            return Err(Failure::BrowserProtocolMismatch);
        }
        match event.kind.as_str() {
            "largest-contentful-paint" => {
                let paint = event.lcp_details.ok_or(Failure::BrowserProtocolMismatch)?;
                if !paint.size.is_finite() || paint.size <= 0.0 {
                    return Err(Failure::BrowserProtocolMismatch);
                }
                self.lcp_epoch_seconds = Some(
                    self.lcp_epoch_seconds
                        .map_or(event.time, |previous| previous.max(event.time)),
                );
                Ok(())
            }
            "layout-shift" => self.cls.record(
                event.time,
                event
                    .layout_shift_details
                    .ok_or(Failure::BrowserProtocolMismatch)?,
            ),
            _ => Err(Failure::BrowserProtocolMismatch),
        }
    }

    fn finish(&self, origin_ms: f64) -> Result<LabMeasurement, Failure> {
        if self.protocol_failed || !origin_ms.is_finite() || origin_ms <= 0.0 {
            return Err(Failure::BrowserMeasurementFailed);
        }
        let lcp = self
            .lcp_epoch_seconds
            .map(|epoch| epoch * 1000.0 - origin_ms);
        if lcp.is_some_and(|value| !value.is_finite() || value < 0.0) {
            return Err(Failure::BrowserMeasurementFailed);
        }
        Ok(LabMeasurement {
            largest_contentful_paint_ms: lcp.map(|value| value.round() as u64),
            cumulative_layout_shift_millionths: (self.cls.maximum * 1_000_000.0).round() as u64,
            console_error_count: self.console_errors,
            request_failure_count: self.failed_requests,
        })
    }
}

#[derive(Debug)]
pub(super) struct LabMeasurement {
    pub(super) largest_contentful_paint_ms: Option<u64>,
    pub(super) cumulative_layout_shift_millionths: u64,
    pub(super) console_error_count: u32,
    pub(super) request_failure_count: u32,
}

#[derive(Clone, Default)]
pub(super) struct Collector {
    metrics: Arc<Mutex<Metrics>>,
    #[cfg(test)]
    changed: Arc<Notify>,
}

impl Collector {
    fn apply(&self, update: impl FnOnce(&mut Metrics) -> Result<(), Failure>) {
        let mut metrics = self.metrics.lock().expect("metric lock");
        if update(&mut metrics).is_err() {
            metrics.protocol_failed = true;
        }
        #[cfg(test)]
        self.changed.notify_one();
    }

    pub(super) fn snapshot(&self, origin_ms: f64) -> Result<LabMeasurement, Failure> {
        self.metrics.lock().expect("metric lock").finish(origin_ms)
    }

    pub(super) async fn start(session: &CDPSession) -> Result<Self, Failure> {
        let tree: FrameTreeReply = decode_cdp_reply(
            session
                .send("Page.getFrameTree", None)
                .await
                .map_err(|_| Failure::BrowserProtocolMismatch)?,
        )?;
        let frame = tree.frame_tree.frame.id;
        if frame.is_empty() {
            return Err(Failure::BrowserProtocolMismatch);
        }
        let collector = Self::default();
        let paint = collector.clone();
        session.on("PerformanceTimeline.timelineEventAdded", move |params| {
            let paint = paint.clone();
            let frame = frame.clone();
            async move {
                paint.apply(|metrics| {
                    let event: TimelineNotification = serde_json::from_value(params)
                        .map_err(|_| Failure::BrowserProtocolMismatch)?;
                    metrics.timeline(&frame, event.event)
                });
                Ok(())
            }
        });
        let console = collector.clone();
        session.on("Runtime.consoleAPICalled", move |params| {
            let console = console.clone();
            async move {
                console.apply(|metrics| {
                    let event: ConsoleEvent = serde_json::from_value(params)
                        .map_err(|_| Failure::BrowserProtocolMismatch)?;
                    if event.kind == "error" {
                        metrics.console_errors = metrics
                            .console_errors
                            .checked_add(1)
                            .ok_or(Failure::BrowserProtocolMismatch)?;
                    }
                    Ok(())
                });
                Ok(())
            }
        });
        let exception = collector.clone();
        session.on("Runtime.exceptionThrown", move |params| {
            let exception = exception.clone();
            async move {
                exception.apply(|metrics| {
                    let event: ExceptionEvent = serde_json::from_value(params)
                        .map_err(|_| Failure::BrowserProtocolMismatch)?;
                    if event.exception_details.exception_id == 0 {
                        return Err(Failure::BrowserProtocolMismatch);
                    }
                    metrics.console_errors = metrics
                        .console_errors
                        .checked_add(1)
                        .ok_or(Failure::BrowserProtocolMismatch)?;
                    Ok(())
                });
                Ok(())
            }
        });
        let network = collector.clone();
        session.on("Network.loadingFailed", move |params| {
            let network = network.clone();
            async move {
                network.apply(|metrics| {
                    let event: FailedRequest = serde_json::from_value(params)
                        .map_err(|_| Failure::BrowserProtocolMismatch)?;
                    if event.request_id.is_empty() {
                        return Err(Failure::BrowserProtocolMismatch);
                    }
                    metrics.failed_requests = metrics
                        .failed_requests
                        .checked_add(1)
                        .ok_or(Failure::BrowserProtocolMismatch)?;
                    Ok(())
                });
                Ok(())
            }
        });
        for (command, params) in [
            ("Runtime.enable", None),
            ("Network.enable", None),
            (
                "PerformanceTimeline.enable",
                Some(json!({"eventTypes":["largest-contentful-paint","layout-shift"]})),
            ),
        ] {
            session
                .send(command, params)
                .await
                .map_err(|_| Failure::BrowserProtocolMismatch)?;
        }
        Ok(collector)
    }
}

#[cfg(test)]
pub(super) async fn prove_native_metrics(browser: &Browser) {
    // All content is fixture-owned. The attempted request is to a local
    // sentinel, and the browser remains offline with sandbox enabled.
    let sentinel = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    sentinel.set_nonblocking(true).unwrap();
    let context = browser
        .new_context_with_options(
            BrowserContextOptions::builder()
                .viewport(Viewport {
                    width: 360,
                    height: 800,
                })
                .offline(true)
                .javascript_enabled(true)
                .service_workers("block".into())
                .accept_downloads(false)
                .build(),
        )
        .await
        .unwrap();
    let page = context.new_page().await.unwrap();
    let session = context.new_cdp_session(&page).await.unwrap();
    let collector = Collector::start(&session).await.unwrap();
    page.goto("data:text/html,%3Ch1%3EMeasured%20content%3C%2Fh1%3E", None)
        .await
        .unwrap();
    let target = format!("http://{}/denied.png", sentinel.local_addr().unwrap());
    // Trigger a real console error and failed image load, not synthetic CDP
    // notifications. The fixture promise resolves on the actual error event.
    let origin_ms = page
        .evaluate::<String, f64>(
            r#"async url => {
                console.error('fixture diagnostic');
                await new Promise(resolve => {
                    const image = new Image();
                    image.onerror = resolve;
                    image.onload = () => resolve();
                    image.style.position = 'absolute';
                    image.src = url;
                    document.body.append(image);
                });
                return performance.timeOrigin;
            }"#,
            Some(&target),
        )
        .await
        .unwrap();
    // Event-driven fixture acceptance; no arbitrary sleep. Only the test
    // waits for a known positive event, never production content.
    tokio::time::timeout(super::BROWSER_DEADLINE, async {
        loop {
            let notified = collector.changed.notified();
            {
                let state = collector.metrics.lock().unwrap();
                assert!(!state.protocol_failed, "native event decode: {state:?}");
                if state.lcp_epoch_seconds.is_some()
                    && state.console_errors == 1
                    && state.failed_requests >= 1
                {
                    break;
                }
            }
            notified.await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "native paint, console and request-failure deadline: {:?}",
            collector.metrics.lock().unwrap()
        )
    });
    let before = collector.snapshot(origin_ms).unwrap();
    assert!(before.largest_contentful_paint_ms.is_some());
    assert_eq!(before.cumulative_layout_shift_millionths, 0);
    // Initial paint is proven by the native event above. Move visible
    // content without input, then require a real nonzero layout-shift event.
    let moved = page
        .evaluate::<(), u32>(
            r#"() => {
                const heading = document.querySelector('h1');
                const before = heading.getBoundingClientRect().top;
                const spacer = document.createElement('div');
                spacer.style.height = '180px';
                document.body.prepend(spacer);
                return Math.round(heading.getBoundingClientRect().top - before);
            }"#,
            None,
        )
        .await
        .unwrap();
    assert!(moved >= 180);
    tokio::time::timeout(super::BROWSER_DEADLINE, async {
        loop {
            let notified = collector.changed.notified();
            {
                let state = collector.metrics.lock().unwrap();
                assert!(!state.protocol_failed, "native event decode: {state:?}");
                if state.cls.maximum > 0.0 {
                    break;
                }
            }
            notified.await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "native nonzero layout-shift deadline: {:?}",
            collector.metrics.lock().unwrap()
        )
    });
    let sample = collector.snapshot(origin_ms).unwrap();
    assert!(sample.largest_contentful_paint_ms.is_some());
    assert!(sample.cumulative_layout_shift_millionths > 0);
    assert_eq!(sample.console_error_count, 1);
    assert!(sample.request_failure_count >= 1);
    context.close().await.unwrap();
    assert!(matches!(
        sentinel.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
    eprintln!("CI_RUST_BROWSER_DYNAMIC_METRICS=PASS");
}

#[test]
fn cls_uses_maximum_session_and_excludes_recent_input() {
    let mut window = LayoutWindow::default();
    for (time, value, had_recent_input) in [
        (100.0, 0.1, false),
        (100.5, 0.2, false),
        (100.8, 0.9, true),
        (102.0, 0.2, false),
        (102.5, 0.2, false),
    ] {
        window
            .record(
                time,
                LayoutShift {
                    had_recent_input,
                    value,
                },
            )
            .unwrap();
    }
    assert_eq!((window.maximum * 1_000_000.0).round() as u64, 400_000);
    assert!(window
        .record(
            101.0,
            LayoutShift {
                had_recent_input: false,
                value: 0.1,
            },
        )
        .is_err());
}
