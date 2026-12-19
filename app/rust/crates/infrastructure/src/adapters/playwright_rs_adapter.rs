//! Native Playwright render of supplied or freshly acquired HTML.
//! Browser requests are blocked or fulfilled by the admitted GET transport.
//! Scripts require independently verified native isolation; no direct egress.
pub use playwright_rs as playwright;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use playwright::protocol::CDPSession;
use playwright::{BrowserContextOptions, LaunchOptions, Playwright, Viewport};
use seo_steps::publishing_operations::browser_quality::{
    BrowserEgressAuthorityV1, BrowserObservationSourceV1, BrowserObservationV1,
    BrowserObserveRequestV1, BrowserObserveSourceV1,
};
use seo_steps::publishing_operations::PublishingFailureV1 as Failure;
use serde_json::json;
use web_fetch_contracts::runtime_policy::{
    OperatorFetchPolicyV1, RuntimeWebFetchError, WebFetchRedirectHopV1, WebResponseKindV1,
};
use web_https_transport::{NativeBrowserResourceCaptureV1, NativeBrowserResourceSessionV1};

pub fn adapter_name() -> &'static str {
    "playwright_rs_adapter"
}

// Offline snapshots use a synthetic origin. Live static pages navigate only
// inside an offline context, fulfilled from the admitted native transport.
const SNAPSHOT_URL: &str = "https://preview.invalid/";
const CSP: &str = "default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; sandbox";
const LIVE_CSP: &str = "default-src 'none'; script-src 'none'; style-src 'unsafe-inline' https:; img-src https: data:; font-src https: data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; sandbox";
const BROWSER_DEADLINE: Duration = Duration::from_secs(30);

// A requested script mode is not permission. The native owner establishes
// the kernel admission before acquiring content or constructing Dynamic.
#[derive(Clone, Copy)]
enum RenderMode {
    Static,
    Dynamic,
    #[cfg(test)]
    ScriptFixture,
}

impl RenderMode {
    fn scripts_enabled(self) -> bool {
        match self {
            Self::Static => false,
            Self::Dynamic => true,
            #[cfg(test)]
            Self::ScriptFixture => true,
        }
    }

    fn content_security_policy(self, has_resources: bool) -> &'static str {
        if self.scripts_enabled() {
            return if has_resources {
                "default-src 'none'; script-src 'unsafe-inline' https:; style-src 'unsafe-inline' https:; img-src https: data:; font-src https: data:; connect-src 'none'; worker-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; sandbox allow-scripts"
            } else {
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; worker-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; sandbox allow-scripts"
            };
        }
        if has_resources {
            LIVE_CSP
        } else {
            CSP
        }
    }
}

#[derive(Default)]
struct ResourceCounts {
    loaded: AtomicU32,
    blocked: AtomicU32,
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
        // Never reinterpret HTML, JSON or arbitrary bytes as executable
        // script. Only the explicit supported JavaScript MIME types qualify.
        "script" => matches!(mime.as_str(), "text/javascript" | "application/javascript"),
        _ => false,
    }
}

// Production resources are either independently admitted native HTTPS or
// verified immutable private Astro bytes. Test fixtures remain test-only.
enum BrowserResources {
    Native(Arc<tokio::sync::Mutex<NativeBrowserResourceSessionV1>>),
    Private(HashMap<String, (String, Vec<u8>)>),
    #[cfg(test)]
    Captured(Mutex<HashMap<String, NativeBrowserResourceCaptureV1>>),
}

impl BrowserResources {
    async fn capture(&self, url: &str) -> Result<Option<NativeBrowserResourceCaptureV1>, Failure> {
        match self {
            Self::Native(session) => {
                let mut session = Arc::clone(session).lock_owned().await;
                let url = url.to_owned();
                tokio::task::spawn_blocking(move || session.capture_browser_resource(&url))
                    .await
                    .map_err(|_| Failure::BrowserNetworkCaptureFailed)?
                    .map_err(network_failure)
            }
            Self::Private(_) => Err(Failure::BrowserNetworkNotAdmitted),
            #[cfg(test)]
            Self::Captured(resources) => Ok(resources.lock().expect("fixture lock").remove(url)),
        }
    }
}

struct BrowserDocument {
    navigation_url: String,
    observed_url: String,
    body: Vec<u8>,
    mime: String,
    status: u16,
    source: BrowserObservationSourceV1,
    resources: Option<BrowserResources>,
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
        }
        | BrowserObserveSourceV1::OfflineDynamicSnapshot {
            url,
            html,
            content_hash,
        } => Ok(BrowserDocument {
            navigation_url: SNAPSHOT_URL.into(),
            observed_url: url.clone(),
            body: html.as_bytes().to_vec(),
            mime: "text/html; charset=utf-8".into(),
            status: 200,
            source: if input.source.requests_scripts() {
                BrowserObservationSourceV1::OfflineDynamicSnapshot {
                    content_hash: content_hash.clone(),
                }
            } else {
                BrowserObservationSourceV1::OfflineSnapshot {
                    content_hash: content_hash.clone(),
                }
            },
            resources: None,
            counts,
        }),
        BrowserObserveSourceV1::LiveStaticPage { request }
        | BrowserObserveSourceV1::LiveDynamicPage { request } => {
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
                source: if input.source.requests_scripts() {
                    BrowserObservationSourceV1::LiveDynamicPage {
                        requested_url,
                        content_hash: proof.content_hash,
                        validated_redirects: proof.validated_redirects,
                        loaded_resources: 0,
                        blocked_resources: 0,
                        redirected_resources_not_rendered: 0,
                        failed_resources: 0,
                    }
                } else {
                    BrowserObservationSourceV1::LiveStaticPage {
                        requested_url,
                        content_hash: proof.content_hash,
                        validated_redirects: proof.validated_redirects,
                        loaded_resources: 0,
                        blocked_resources: 0,
                        redirected_resources_not_rendered: 0,
                        failed_resources: 0,
                    }
                },
                resources: Some(BrowserResources::Native(Arc::new(tokio::sync::Mutex::new(
                    session,
                )))),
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
        E::TransportFailed | E::DirectConnectionFailed => Failure::BrowserNetworkCaptureFailed,
        E::ProbeRequestTimedOut => Failure::BrowserTimedOut,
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

// CDP Fetch is page-scoped; the context remains offline, script-disabled,
// service-worker-disabled and sandboxed. We never issue continueRequest.
// An already verified redirect chain is served once, by exact CDP request
// identity, without any new native fetch or URL rewriting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
enum ResourceType {
    Document,
    Stylesheet,
    Image,
    Font,
    Script,
    #[serde(other)]
    Other,
}

impl ResourceType {
    fn mime_family(self) -> Option<&'static str> {
        match self {
            Self::Stylesheet => Some("stylesheet"),
            Self::Image => Some("image"),
            Self::Font => Some("font"),
            Self::Script => Some("script"),
            _ => None,
        }
    }

    fn admitted(self, mode: RenderMode) -> bool {
        self.mime_family().is_some() && (self != Self::Script || mode.scripts_enabled())
    }
}

#[derive(serde::Deserialize)]
struct CdpRequest {
    url: String,
    method: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PausedRequest {
    request_id: String,
    redirected_request_id: Option<String>,
    request: CdpRequest,
    resource_type: ResourceType,
}

struct ResourceReply {
    kind: ResourceType,
    url: String,
    status: u16,
    mime: String,
    body: Vec<u8>,
    hops: VecDeque<WebFetchRedirectHopV1>,
}

impl ResourceReply {
    fn checked(
        initial_url: &str,
        kind: ResourceType,
        capture: NativeBrowserResourceCaptureV1,
    ) -> Result<Self, Failure> {
        let proof = capture.checked_transport;
        if !proof.has_consistent_redirect_trace()
            || proof.visited_urls.first().map(String::as_str) != Some(initial_url)
        {
            return Err(Failure::BrowserRedirectRejected);
        }
        if !kind
            .mime_family()
            .is_some_and(|family| resource_mime_matches(family, &proof.content_type))
        {
            return Err(Failure::BrowserResponseRejected);
        }
        Ok(Self {
            kind,
            url: proof.final_url,
            status: proof.status_code,
            mime: proof.content_type,
            body: capture.body_bytes,
            hops: proof.redirect_hops.into(),
        })
    }

    fn next_url(&self) -> &str {
        self.hops
            .front()
            .map_or(self.url.as_str(), |hop| hop.source_url.as_str())
    }

    fn matches(&self, event: &PausedRequest) -> bool {
        event.request.method == "GET"
            && event.resource_type == self.kind
            && event.request.url == self.next_url()
    }
}

async fn fail_cdp_request(session: &CDPSession, id: &str) -> Result<(), Failure> {
    session
        .send(
            "Fetch.failRequest",
            Some(json!({"requestId":id,"errorReason":"BlockedByClient"})),
        )
        .await
        .map_err(|error| diagnose("cdp_fail_request", error, Failure::BrowserNavigationFailed))?;
    Ok(())
}

async fn fulfill_cdp_request(
    session: &CDPSession,
    id: &str,
    status: u16,
    headers: serde_json::Value,
    body: &[u8],
) -> Result<(), Failure> {
    session
        .send(
            "Fetch.fulfillRequest",
            Some(json!({
                "requestId": id,
                "responseCode": status,
                "responseHeaders": headers,
                "body": STANDARD.encode(body)
            })),
        )
        .await
        .map_err(|error| {
            diagnose(
                "cdp_fulfill_request",
                error,
                Failure::BrowserNavigationFailed,
            )
        })?;
    Ok(())
}

struct BrowserRequests<'a> {
    document: &'a BrowserDocument,
    mode: RenderMode,
    served: bool,
    pending: HashMap<String, ResourceReply>,
}

impl BrowserRequests<'_> {
    async fn handle(&mut self, session: &CDPSession, event: PausedRequest) -> Result<(), Failure> {
        let id = event.request_id.as_str();
        let counts = &self.document.counts;
        if let Some(parent) = &event.redirected_request_id {
            let Some(reply) = self.pending.remove(parent) else {
                fail_cdp_request(session, id).await?;
                return Err(Failure::BrowserRedirectRejected);
            };
            return self.serve_resource(session, event, reply).await;
        }
        if !self.served
            && event.resource_type == ResourceType::Document
            && event.request.method == "GET"
            && event.request.url == self.document.navigation_url
        {
            self.served = true;
            let policy = self
                .mode
                .content_security_policy(self.document.resources.is_some());
            return fulfill_cdp_request(
                session,
                id,
                self.document.status,
                json!([
                    {"name":"content-type","value":self.document.mime},
                    {"name":"content-security-policy","value":policy},
                    {"name":"cache-control","value":"no-store"},
                    {"name":"x-content-type-options","value":"nosniff"}
                ]),
                &self.document.body,
            )
            .await;
        }

        let Some(resources) = &self.document.resources else {
            return fail_cdp_request(session, id).await;
        };
        if event.request.method != "GET" || !event.resource_type.admitted(self.mode) {
            counts.blocked.fetch_add(1, Ordering::Relaxed);
            return fail_cdp_request(session, id).await;
        }

        if let BrowserResources::Private(files) = resources {
            let Some((mime, body)) = files.get(&event.request.url) else {
                counts.blocked.fetch_add(1, Ordering::Relaxed);
                return fail_cdp_request(session, id).await;
            };
            if !event
                .resource_type
                .mime_family()
                .is_some_and(|family| resource_mime_matches(family, mime))
            {
                return Err(Failure::BrowserResponseRejected);
            }
            fulfill_cdp_request(
                session,
                id,
                200,
                json!([
                    {"name":"content-type","value":mime},
                    {"name":"cache-control","value":"no-store"},
                    {"name":"x-content-type-options","value":"nosniff"}
                ]),
                body,
            )
            .await?;
            counts.loaded.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        let reply = match resources.capture(&event.request.url).await {
            Ok(Some(resource)) => {
                ResourceReply::checked(&event.request.url, event.resource_type, resource)
            }
            Ok(None) => {
                counts.blocked.fetch_add(1, Ordering::Relaxed);
                return fail_cdp_request(session, id).await;
            }
            Err(failure) => Err(failure),
        };
        match reply {
            Ok(reply) => self.serve_resource(session, event, reply).await,
            Err(failure) => {
                counts.record_failure(failure);
                fail_cdp_request(session, id).await?;
                Err(failure)
            }
        }
    }

    async fn serve_resource(
        &mut self,
        session: &CDPSession,
        event: PausedRequest,
        mut reply: ResourceReply,
    ) -> Result<(), Failure> {
        let id = event.request_id.as_str();
        if !reply.matches(&event) {
            fail_cdp_request(session, id).await?;
            return Err(Failure::BrowserRedirectRejected);
        }
        if let Some(hop) = reply.hops.pop_front() {
            let headers = json!([
                {"name":"location","value":hop.destination_url},
                {"name":"cache-control","value":"no-store"}
            ]);
            if self.pending.insert(id.to_owned(), reply).is_some() {
                return Err(Failure::BrowserRedirectRejected);
            }
            fulfill_cdp_request(session, id, hop.status_code, headers, &[]).await
        } else {
            fulfill_cdp_request(
                session,
                id,
                reply.status,
                json!([
                    {"name":"content-type","value":reply.mime},
                    {"name":"cache-control","value":"no-store"},
                    {"name":"x-content-type-options","value":"nosniff"}
                ]),
                &reply.body,
            )
            .await?;
            self.document.counts.loaded.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }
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
    time_origin_ms: f64,
}

// The SDK exposes the Playwright envelope around the actual CDP result.
// Decode the known protocol boundary once; do not accept loose alternative
// JSON shapes or page-provided execution-context identifiers.
#[derive(serde::Deserialize)]
struct CdpReply<T> {
    result: T,
}

#[derive(serde::Deserialize)]
struct FrameTreeReply {
    #[serde(rename = "frameTree")]
    frame_tree: FrameTree,
}

#[derive(serde::Deserialize)]
struct FrameTree {
    frame: FrameIdentity,
}

#[derive(serde::Deserialize)]
struct FrameIdentity {
    id: String,
}

#[derive(serde::Deserialize)]
struct IsolatedWorldReply {
    #[serde(rename = "executionContextId")]
    execution_context_id: u32,
}

#[derive(serde::Deserialize)]
struct MeasurementEvaluation {
    result: MeasurementRemoteObject,
    #[serde(rename = "exceptionDetails")]
    exception_details: Option<serde::de::IgnoredAny>,
}

#[derive(serde::Deserialize)]
struct MeasurementRemoteObject {
    value: Option<SnapshotMeasurements>,
}

fn decode_cdp_reply<T: serde::de::DeserializeOwned>(
    response: serde_json::Value,
) -> Result<T, Failure> {
    serde_json::from_value::<CdpReply<T>>(response)
        .map(|reply| reply.result)
        .map_err(|_| Failure::BrowserProtocolMismatch)
}

// The owner reads the real main-frame DOM in a fresh isolated world.
// Page scripts must not be able to replace measurement functions/prototypes
// or inject their own result. No universal cross-origin access is granted.
// This isolates JS globals, not the DOM (whose changes are measured).
async fn measure_isolated_dom(session: &CDPSession) -> Result<SnapshotMeasurements, Failure> {
    let tree: FrameTreeReply = decode_cdp_reply(
        session
            .send("Page.getFrameTree", None)
            .await
            .map_err(|error| {
                diagnose("cdp_frame_tree", error, Failure::BrowserMeasurementFailed)
            })?,
    )?;
    if tree.frame_tree.frame.id.is_empty() {
        return Err(Failure::BrowserProtocolMismatch);
    }
    let world: IsolatedWorldReply = decode_cdp_reply(
        session
            .send(
                "Page.createIsolatedWorld",
                Some(json!({
                    "frameId": tree.frame_tree.frame.id,
                    "worldName": "alegria-owner-measurement",
                    "grantUniveralAccess": false
                })),
            )
            .await
            .map_err(|error| {
                diagnose(
                    "cdp_isolated_world",
                    error,
                    Failure::BrowserMeasurementFailed,
                )
            })?,
    )?;
    let evaluated: MeasurementEvaluation = decode_cdp_reply(
        session
            .send(
                "Runtime.evaluate",
                Some(json!({
                    "contextId": world.execution_context_id,
                    "returnByValue": true,
                    "expression": r#"(() => {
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
                            load_event_ms: elapsed(navigation?.loadEventStart),
                            time_origin_ms: performance.timeOrigin
                        };
                    })()"#
                })),
            )
            .await
            .map_err(|error| diagnose("measure_dom", error, Failure::BrowserMeasurementFailed))?,
    )?;
    if evaluated.exception_details.is_some() {
        return Err(Failure::BrowserMeasurementFailed);
    }
    evaluated
        .result
        .value
        .ok_or(Failure::BrowserMeasurementFailed)
}

async fn render_snapshot(
    browser: &playwright::Browser,
    input: &BrowserObserveRequestV1,
    document: &BrowserDocument,
    mode: RenderMode,
) -> Result<(SnapshotMeasurements, dynamic_lab::LabMeasurement), Failure> {
    #[cfg(test)]
    if matches!(mode, RenderMode::ScriptFixture)
        && !matches!(&document.resources, Some(BrowserResources::Captured(_)))
    {
        return Err(Failure::BrowserNetworkNotAdmitted);
    }
    let context = browser
        .new_context_with_options(
            BrowserContextOptions::builder()
                .viewport(Viewport {
                    width: input.viewport_width_css_px,
                    height: input.viewport_height_css_px,
                })
                .offline(true)
                .javascript_enabled(mode.scripts_enabled())
                .service_workers("block".into())
                .accept_downloads(false)
                .build(),
        )
        .await
        .map_err(|error| diagnose("new_context", error, Failure::BrowserUnavailable))?;
    let result = tokio::time::timeout(BROWSER_DEADLINE, async {
        let page = context
            .new_page()
            .await
            .map_err(|error| diagnose("new_page", error, Failure::BrowserUnavailable))?;
        #[cfg(target_os = "linux")]
        if mode.scripts_enabled() {
            isolation::verify_process_profiles(browser).await?;
        }
        let session = context
            .new_cdp_session(&page)
            .await
            .map_err(|error| diagnose("new_cdp_session", error, Failure::BrowserProtocolMismatch))?;
        // Subscribe before navigation so the same native collector observes
        // the production mediated render and the controlled dynamic fixture.
        let collector = dynamic_lab::Collector::start(&session).await?;
        let (sender, mut receiver) = tokio::sync::mpsc::channel(64);
        let overflow = Arc::new(AtomicBool::new(false));
        let event_overflow = Arc::clone(&overflow);
        session.on("Fetch.requestPaused", move |params| {
            let sender = sender.clone();
            let overflow = Arc::clone(&event_overflow);
            async move {
                // Never wait inside the SDK callback for queue capacity:
                // the owner may be awaiting a CDP acknowledgement. An
                // overloaded session fails closed instead of losing events.
                if sender.try_send(params).is_err() {
                    overflow.store(true, Ordering::Release);
                }
                Ok(())
            }
        });
        session
            .send(
                "Fetch.enable",
                Some(json!({"patterns":[{"urlPattern":"*","requestStage":"Request"}]})),
            )
            .await
            .map_err(|error| diagnose("enable_cdp_fetch", error, Failure::BrowserProtocolMismatch))?;
        let mut requests = BrowserRequests {
            document,
            mode,
            served: false,
            pending: HashMap::new(),
        };
        let navigation = page.goto(&document.navigation_url, None);
        tokio::pin!(navigation);
        loop {
            if overflow.load(Ordering::Acquire) {
                return Err(Failure::BrowserProtocolMismatch);
            }
            tokio::select! {
                biased;
                message = receiver.recv() => {
                    let event: PausedRequest = serde_json::from_value(
                        message.ok_or(Failure::BrowserProtocolMismatch)?
                    ).map_err(|_| Failure::BrowserProtocolMismatch)?;
                    requests.handle(&session, event).await?;
                }
                result = &mut navigation => {
                    result
                        .map_err(|error| diagnose("goto_snapshot", error, Failure::BrowserNavigationFailed))?
                        .ok_or(Failure::BrowserNavigationFailed)?;
                    break;
                }
            }
        }
        if overflow.load(Ordering::Acquire) {
            return Err(Failure::BrowserProtocolMismatch);
        }
        if !requests.served || !requests.pending.is_empty() {
            return Err(Failure::BrowserRedirectRejected);
        }
        // Continue servicing admitted requests while taking the measurement.
        // In a future admitted script mode, a late request must not deadlock
        // the owner while Chromium is computing the isolated DOM snapshot.
        let measurement = measure_isolated_dom(&session);
        tokio::pin!(measurement);
        let measured = loop {
            if overflow.load(Ordering::Acquire) {
                return Err(Failure::BrowserProtocolMismatch);
            }
            tokio::select! {
                biased;
                message = receiver.recv() => {
                    let event: PausedRequest = serde_json::from_value(
                        message.ok_or(Failure::BrowserProtocolMismatch)?
                    ).map_err(|_| Failure::BrowserProtocolMismatch)?;
                    requests.handle(&session, event).await?;
                }
                result = &mut measurement => break result?,
            }
        };
        if overflow.load(Ordering::Acquire) {
            return Err(Failure::BrowserProtocolMismatch);
        }
        if !requests.pending.is_empty() {
            return Err(Failure::BrowserRedirectRejected);
        }
        let lab = collector.snapshot(measured.time_origin_ms)?;
        #[cfg(target_os = "linux")]
        if mode.scripts_enabled() {
            isolation::verify_process_profiles(browser).await?;
            #[cfg(test)]
            eprintln!("CI_RUST_BROWSER_PROCESS_PROFILES=PASS");
        }
        Ok((measured, lab))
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
    observe_with_document(input, tenant, authority, None)
        .await
        .map(|(observation, _, _)| observation)
}

async fn observe_with_document(
    input: &BrowserObserveRequestV1,
    tenant: &str,
    authority: Option<&BrowserEgressAuthorityV1>,
    private: Option<BrowserDocument>,
) -> Result<(BrowserObservationV1, u32, u32), Failure> {
    input.validate()?;
    let scripts_requested = input.source.requests_scripts();
    if private.is_some() && scripts_requested {
        return Err(Failure::BrowserNetworkNotAdmitted);
    }
    #[cfg(not(target_os = "linux"))]
    if scripts_requested {
        return Err(Failure::BrowserSandboxUnavailable);
    }
    let operator = match &input.source {
        BrowserObserveSourceV1::OfflineSnapshot { .. }
        | BrowserObserveSourceV1::OfflineDynamicSnapshot { .. } => None,
        BrowserObserveSourceV1::LiveStaticPage { request }
        | BrowserObserveSourceV1::LiveDynamicPage { request } => Some(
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
            let measured = async {
                let mode = if scripts_requested {
                    #[cfg(target_os = "linux")]
                    isolation::admit(&browser).await?;
                    RenderMode::Dynamic
                } else {
                    RenderMode::Static
                };
                let document = match private {
                    Some(document) => document,
                    None => prepare_document(input, operator).await?,
                };
                let measured = render_snapshot(&browser, input, &document, mode).await?;
                Ok((document, measured))
            }
            .await;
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
    let (mut document, (measured, lab)) = result?;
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
    let http_status = match &mut document.source {
        BrowserObservationSourceV1::LiveStaticPage {
            loaded_resources,
            blocked_resources,
            redirected_resources_not_rendered,
            failed_resources,
            ..
        }
        | BrowserObservationSourceV1::LiveDynamicPage {
            loaded_resources,
            blocked_resources,
            redirected_resources_not_rendered,
            failed_resources,
            ..
        } => {
            *loaded_resources = document.counts.loaded.load(Ordering::Relaxed);
            *blocked_resources = document.counts.blocked.load(Ordering::Relaxed);
            *redirected_resources_not_rendered = 0;
            *failed_resources = document.counts.failed.load(Ordering::Relaxed);
            Some(document.status)
        }
        _ => None,
    };
    let loaded = document.counts.loaded.load(Ordering::Relaxed);
    let blocked = document.counts.blocked.load(Ordering::Relaxed);
    Ok((
        BrowserObservationV1 {
            source: document.source,
            url: document.observed_url,
            viewport_width_css_px: measured.viewport_width,
            viewport_height_css_px: measured.viewport_height,
            document_scroll_width_css_px: Some(measured.scroll_width),
            document_client_width_css_px: Some(measured.client_width),
            // Only live modes have actual HTTPS status. Timings and error
            // counts are bounded mediated-render observations, not field data.
            http_status,
            dom_content_loaded_ms: measured.dom_content_loaded_ms,
            load_event_ms: measured.load_event_ms,
            largest_contentful_paint_ms: lab.largest_contentful_paint_ms,
            cumulative_layout_shift_millionths: lab
                .largest_contentful_paint_ms
                .map(|_| lab.cumulative_layout_shift_millionths),
            console_error_count: scripts_requested.then_some(lab.console_error_count),
            request_failure_count: Some(lab.request_failure_count),
            images_missing_alt: Some(measured.images_missing_alt),
        },
        loaded,
        blocked,
    ))
}

#[cfg(target_os = "linux")]
pub(super) async fn observe_private(
    request: &seo_steps::publishing_operations::astro_snapshot::PrivateAstroBrowserRequestV1,
    verified: super::astro_build_adapter::VerifiedPrivateBrowserPage,
) -> Result<
    seo_steps::publishing_operations::astro_snapshot::PrivateAstroBrowserObservationV1,
    Failure,
> {
    use seo_steps::publishing_operations::astro_snapshot::PrivateAstroBrowserObservationV1;
    request.validate()?;
    if verified.page.request != request.page {
        return Err(Failure::IdentityMismatch);
    }
    let url = seo_steps::publishing_operations::astro_snapshot::audit::private_document_url(
        &verified.page.url_path,
    )?
    .to_string();
    let input = BrowserObserveRequestV1 {
        source: BrowserObserveSourceV1::OfflineSnapshot {
            url: url.clone(),
            content_hash: verified.page.content_hash.clone(),
            html: verified.html.clone(),
        },
        viewport_width_css_px: request.viewport_width_css_px,
        viewport_height_css_px: request.viewport_height_css_px,
    };
    let document = BrowserDocument {
        navigation_url: url.clone(),
        observed_url: url,
        body: verified.html.into_bytes(),
        mime: "text/html; charset=utf-8".into(),
        status: 200,
        source: BrowserObservationSourceV1::OfflineSnapshot {
            content_hash: verified.page.content_hash.clone(),
        },
        resources: Some(BrowserResources::Private(verified.resources)),
        counts: Arc::new(ResourceCounts::default()),
    };
    let (observed, loaded, blocked) =
        observe_with_document(&input, &request.page.scope.tenant_id, None, Some(document)).await?;
    Ok(PrivateAstroBrowserObservationV1 {
        request: request.clone(),
        url_path: verified.page.url_path,
        revision_id: verified.page.revision_id,
        content_hash: verified.page.content_hash,
        document_scroll_width_css_px: observed
            .document_scroll_width_css_px
            .ok_or(Failure::BrowserMeasurementFailed)?,
        document_client_width_css_px: observed
            .document_client_width_css_px
            .ok_or(Failure::BrowserMeasurementFailed)?,
        images_missing_alt: observed
            .images_missing_alt
            .ok_or(Failure::BrowserMeasurementFailed)?,
        loaded_resources: loaded,
        blocked_resources: blocked,
        request_failure_count: observed
            .request_failure_count
            .ok_or(Failure::BrowserMeasurementFailed)?,
    })
}

// One collector for mediated renders and controlled dynamic acceptance.
mod dynamic_lab;

// Linux is the currently supported dynamic platform. The existing worker
// executable also owns the short kernel socket self-test, before DB startup.
#[cfg(target_os = "linux")]
mod isolation;
#[cfg(target_os = "linux")]
pub use isolation::probe_ip_socket_denial;

#[cfg(test)]
mod tests {
    use super::*;

    fn captured_css(initial: &str, final_url: &str, body: &[u8]) -> NativeBrowserResourceCaptureV1 {
        captured_resource(initial, final_url, "text/css", body)
    }

    fn captured_resource(
        initial: &str,
        final_url: &str,
        mime: &str,
        body: &[u8],
    ) -> NativeBrowserResourceCaptureV1 {
        use web_fetch_contracts::runtime_policy::WebFetchTransportResultV1;

        let mut visited_urls = vec![initial.to_owned()];
        let mut redirect_hops = Vec::new();
        if initial != final_url {
            visited_urls.push(final_url.to_owned());
            redirect_hops.push(WebFetchRedirectHopV1 {
                source_url: initial.into(),
                status_code: 302,
                destination_url: final_url.into(),
            });
        }
        NativeBrowserResourceCaptureV1 {
            checked_transport: WebFetchTransportResultV1 {
                final_url: final_url.into(),
                status_code: 200,
                content_type: mime.into(),
                content_hash: blake3::hash(body).to_hex().to_string(),
                validated_redirects: redirect_hops.len() as u8,
                decoded_body_bytes: body.len() as u64,
                visited_urls,
                redirect_hops,
                robots_hashes_by_url: Default::default(),
            },
            body_bytes: body.to_vec(),
            robots_by_url: Default::default(),
        }
    }

    // Exercise the private Astro path independently of the dynamic script
    // fixture. Both inputs come from a completed preview on the same host.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "requires a private Astro preview and sandboxed Chromium"]
    async fn private_preview_renders_at_mobile_and_desktop_widths() {
        use super::super::astro_build_adapter::{prepare_private_browser_page, private_work};
        use seo_steps::publishing_operations::astro_snapshot::{
            PrivateAstroBrowserRequestV1, PrivateAstroCandidateV1, PrivateAstroPageReadV1,
        };

        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Preview {
            candidate: PrivateAstroCandidateV1,
            page: PrivateAstroPageReadV1,
        }
        let root = std::env::var_os("SEO_STATIC_RELEASE_ROOT").unwrap();
        let file = std::env::var_os("ALEGRIA_TEST_PRIVATE_PREVIEW").unwrap();
        let Preview { candidate, page } =
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let work = private_work(std::path::Path::new(&root), &page.dispatch_key).unwrap();
        for width in [375, 1280] {
            let verified =
                prepare_private_browser_page(&work, &page.scope.tenant_id, &page, &candidate)
                    .unwrap();
            let hash = verified.page.content_hash.clone();
            let request = PrivateAstroBrowserRequestV1 {
                page: page.clone(),
                viewport_width_css_px: width,
                viewport_height_css_px: 800,
            };
            let result = observe_private(&request, verified).await.unwrap();
            assert_eq!(result.content_hash, hash);
            assert_eq!(result.request, request);
            assert!(result.document_client_width_css_px > 0);
            assert_eq!(
                result.document_scroll_width_css_px,
                result.document_client_width_css_px
            );
            assert_eq!(result.request_failure_count, 0);
        }
    }

    #[tokio::test]
    #[ignore = "requires provisioned sandboxed Chromium; executed by native QA CI"]
    async fn native_cdp_render_replays_redirected_css_at_final_url() {
        let sentinel = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        sentinel.set_nonblocking(true).unwrap();
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="/entry.css"><main>Measured</main><img src="https://{}/denied.png">"#,
            sentinel.local_addr().unwrap()
        );
        let entry = "https://preview.invalid/entry.css";
        let final_url = "https://preview.invalid/styles/site.css";
        let nested = "https://preview.invalid/styles/nested.css";
        let document = BrowserDocument {
            navigation_url: SNAPSHOT_URL.into(),
            observed_url: SNAPSHOT_URL.into(),
            body: html.as_bytes().to_vec(),
            mime: "text/html; charset=utf-8".into(),
            status: 200,
            source: BrowserObservationSourceV1::OfflineSnapshot {
                content_hash: blake3::hash(html.as_bytes()).to_hex().to_string(),
            },
            resources: Some(BrowserResources::Captured(Mutex::new(HashMap::from([
                (
                    entry.into(),
                    captured_css(entry, final_url, b"@import 'nested.css';"),
                ),
                (
                    nested.into(),
                    captured_css(nested, nested, b"main {width:617px}"),
                ),
            ])))),
            counts: Arc::new(ResourceCounts::default()),
        };
        let input = BrowserObserveRequestV1 {
            source: BrowserObserveSourceV1::OfflineSnapshot {
                url: SNAPSHOT_URL.into(),
                content_hash: blake3::hash(html.as_bytes()).to_hex().to_string(),
                html,
            },
            viewport_width_css_px: 360,
            viewport_height_css_px: 800,
        };
        let driver = Playwright::launch().await.unwrap();
        let browser = driver
            .chromium()
            .launch_with_options(
                LaunchOptions::new()
                    .headless(true)
                    .chromium_sandbox(true)
                    .timeout(BROWSER_DEADLINE.as_millis() as f64),
            )
            .await
            .unwrap();
        let measured = render_snapshot(&browser, &input, &document, RenderMode::Static).await;
        // The controlled data document never needs network access. Prove that
        // main-world page code cannot falsify the owner measurement even with
        // JS enabled in this test-only context.
        let probe_context = browser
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
        let probe = probe_context.new_page().await.unwrap();
        probe.goto("data:text/html,%3Cimg%3E", None).await.unwrap();
        let forged = probe
            .evaluate::<(), u32>(
                "() => { document.querySelectorAll = () => ({length:999}); return document.querySelectorAll('img').length; }",
                None,
            )
            .await
            .unwrap();
        assert_eq!(forged, 999);
        let probe_session = probe_context.new_cdp_session(&probe).await.unwrap();
        let isolated = measure_isolated_dom(&probe_session).await.unwrap();
        assert_eq!(isolated.images_missing_alt, 1);
        assert_eq!(isolated.viewport_width, 360);
        probe_context.close().await.unwrap();
        eprintln!("CI_RUST_BROWSER_ISOLATED_MEASUREMENT=PASS");
        dynamic_lab::prove_native_metrics(&browser).await;
        prove_mediated_script(&browser).await;
        browser.close().await.unwrap();
        driver.shutdown().await.unwrap();
        let (measured, lab) = measured.unwrap();
        assert!(lab.request_failure_count >= 1);
        assert_eq!(measured.url, SNAPSHOT_URL);
        assert!(measured.scroll_width >= 617);
        assert_eq!(measured.viewport_width, 360);
        assert_eq!(document.counts.loaded.load(Ordering::Relaxed), 2);
        assert!(document.counts.blocked.load(Ordering::Relaxed) >= 1);
        assert_eq!(document.counts.first_failure(), None);
        let Some(BrowserResources::Captured(resources)) = &document.resources else {
            panic!("expected test-only captured resources");
        };
        assert!(resources.lock().unwrap().is_empty());
        assert!(matches!(
            sentinel.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
        eprintln!("CI_RUST_BROWSER_REDIRECT_RENDER=PASS");
    }

    async fn prove_mediated_script(browser: &playwright::Browser) {
        let sentinel = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        sentinel.set_nonblocking(true).unwrap();
        let html = format!(
            r#"<!doctype html><main>Measured</main><img src="https://{}/denied.png"><script src="/entry.js"></script>"#,
            sentinel.local_addr().unwrap()
        );
        let entry = "https://preview.invalid/entry.js";
        let final_url = "https://preview.invalid/assets/main.js";
        let hash = blake3::hash(html.as_bytes()).to_hex().to_string();
        let document = BrowserDocument {
            navigation_url: SNAPSHOT_URL.into(),
            observed_url: SNAPSHOT_URL.into(),
            body: html.as_bytes().to_vec(),
            mime: "text/html; charset=utf-8".into(),
            status: 200,
            source: BrowserObservationSourceV1::OfflineSnapshot {
                content_hash: hash.clone(),
            },
            resources: Some(BrowserResources::Captured(Mutex::new(HashMap::from([(
                entry.into(),
                captured_resource(
                    entry,
                    final_url,
                    "text/javascript; charset=utf-8",
                    b"document.querySelector('main').style.width='731px'; document.querySelectorAll=()=>({length:999}); console.error('fixture error');",
                ),
            )])))),
            counts: Arc::new(ResourceCounts::default()),
        };
        let input = BrowserObserveRequestV1 {
            source: BrowserObserveSourceV1::OfflineSnapshot {
                url: SNAPSHOT_URL.into(),
                content_hash: hash,
                html,
            },
            viewport_width_css_px: 360,
            viewport_height_css_px: 800,
        };
        let (measured, lab) =
            render_snapshot(browser, &input, &document, RenderMode::ScriptFixture)
                .await
                .unwrap();
        assert_eq!(measured.url, SNAPSHOT_URL);
        assert!(measured.scroll_width >= 731);
        assert_eq!(measured.images_missing_alt, 1);
        assert_eq!(lab.console_error_count, 1);
        assert!(lab.request_failure_count >= 1);
        assert_eq!(document.counts.loaded.load(Ordering::Relaxed), 1);
        assert!(document.counts.blocked.load(Ordering::Relaxed) >= 1);
        assert_eq!(document.counts.first_failure(), None);
        let Some(BrowserResources::Captured(resources)) = &document.resources else {
            panic!("expected test-only captured resources");
        };
        assert!(resources.lock().unwrap().is_empty());
        assert!(matches!(
            sentinel.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
        eprintln!("CI_RUST_BROWSER_MEDIATED_SCRIPT=PASS");
    }

    #[test]
    fn cdp_measurement_requires_exact_protocol_envelope() {
        let response = json!({"result":{"executionContextId":17}});
        let decoded: IsolatedWorldReply = decode_cdp_reply(response).unwrap();
        assert_eq!(decoded.execution_context_id, 17);
        assert!(matches!(
            decode_cdp_reply::<IsolatedWorldReply>(json!({"executionContextId":17})),
            Err(Failure::BrowserProtocolMismatch)
        ));
        assert!(matches!(
            decode_cdp_reply::<IsolatedWorldReply>(json!({"result":{"executionContextId":"17"}})),
            Err(Failure::BrowserProtocolMismatch)
        ));
    }

    #[test]
    fn redirected_reply_requires_exact_next_url_method_and_resource_type() {
        let mut reply = ResourceReply {
            kind: ResourceType::Stylesheet,
            url: "https://example.org/styles/site.css".into(),
            status: 200,
            mime: "text/css".into(),
            body: b"main {width:617px}".to_vec(),
            hops: VecDeque::from([WebFetchRedirectHopV1 {
                source_url: "https://example.org/entry.css".into(),
                status_code: 302,
                destination_url: "https://example.org/styles/site.css".into(),
            }]),
        };
        let mut event = PausedRequest {
            request_id: "one".into(),
            redirected_request_id: None,
            request: CdpRequest {
                url: "https://example.org/entry.css".into(),
                method: "GET".into(),
            },
            resource_type: ResourceType::Stylesheet,
        };
        assert!(reply.matches(&event));
        let hop = reply.hops.pop_front().unwrap();
        assert_eq!(hop.status_code, 302);
        assert!(!reply.matches(&event));
        event.request.url = hop.destination_url;
        event.redirected_request_id = Some("one".into());
        assert!(reply.matches(&event));
        event.resource_type = ResourceType::Image;
        assert!(!reply.matches(&event));
        event.resource_type = ResourceType::Stylesheet;
        event.request.method = "POST".into();
        assert!(!reply.matches(&event));
    }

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
        assert!(!ResourceType::Script.admitted(RenderMode::Static));
        assert!(ResourceType::Script.admitted(RenderMode::ScriptFixture));
        assert!(resource_mime_matches("script", "application/javascript"));
        assert!(resource_mime_matches(
            "script",
            "text/javascript; charset=utf-8"
        ));
        assert!(!resource_mime_matches("script", "text/html"));
        assert!(!resource_mime_matches("script", "application/json"));
        assert!(!resource_mime_matches("script", "application/octet-stream"));
        assert!(!ResourceType::Other.admitted(RenderMode::ScriptFixture));
        assert!(!resource_mime_matches("image", "image/"));
    }

    #[test]
    fn executable_reply_cannot_relabel_html_or_forge_redirect_origin() {
        let initial = "https://preview.invalid/entry.js";
        let target = "https://preview.invalid/main.js";
        let html = captured_resource(initial, target, "text/html", b"<h1>HTML</h1>");
        assert!(matches!(
            ResourceReply::checked(initial, ResourceType::Script, html),
            Err(Failure::BrowserResponseRejected)
        ));
        let script = captured_resource(initial, target, "text/javascript", b"void 0");
        assert!(matches!(
            ResourceReply::checked(
                "https://preview.invalid/other.js",
                ResourceType::Script,
                script
            ),
            Err(Failure::BrowserRedirectRejected)
        ));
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
            (E::ProbeRequestTimedOut, Failure::BrowserTimedOut),
            (
                E::DirectConnectionFailed,
                Failure::BrowserNetworkCaptureFailed,
            ),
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
