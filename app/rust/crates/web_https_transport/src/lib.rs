//! Real public-Internet HTTPS transport, never a mock provider response.
//!
//! Every hop is resolved afresh. A new no-proxy, no-redirect, hostname-TLS-
//! verified Client pins the selected public address; the actual peer IP is
//! checked before reading bytes. Robots is fetched through that same guard.
//! Body reads are bounded *while streaming* and compression is refused so
//! decoded HTML can never exceed the accounting limit invisibly.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::blocking::{Client, Response};
use reqwest::header::{
    ACCEPT, ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_TYPE, LOCATION, USER_AGENT,
};
use url::Url;
use web_fetch_contracts::availability::{
    AvailabilityFailureV1, AvailabilityObservationV1, AvailabilityRedirectV1,
    AvailabilityRequestV1, AvailabilityStatusV1,
};
use web_fetch_contracts::runtime_policy::{
    crawl_non_page_reason_v2, drive_owner_availability_probe_v1, drive_owner_browser_resource_v1,
    drive_owner_crawl_v2, drive_owner_web_fetch_v1, is_public_egress_ip_v1,
    prepare_browser_resource_request_v1, AvailabilityTransportOutcomeV2, CrawlNonPageReasonV2,
    OperatorFetchPolicyV1, PinnedWebFetchHopV1, RuntimeWebFetchError, WebFetchOwnerTransportV1,
    WebFetchTransportProofV1, WebFetchTransportResponseV1, WebFetchTransportResultV1,
    WebResponseKindV1,
};
use web_fetch_contracts::WebFetchRequestV1;

const BOT_AGENT: &str = "siteArchitectBot";
const HTTP_AGENT: &str = "siteArchitectBot/1.0 (+public-page-fetch)";
const MAX_ROBOTS_BYTES: u64 = 64 * 1024;

#[derive(Debug)]
pub struct NativePageCaptureV1 {
    pub checked_transport: WebFetchTransportResultV1,
    /// The exact verified HTML bytes. Not a durable or operator-issued receipt.
    pub html_bytes: Vec<u8>,
    /// Raw proof retained for independently verified immutable persistence.
    pub robots_by_url: BTreeMap<String, RobotsResponseEvidenceV1>,
}

pub use web_capture_archive::RobotsResponseEvidenceV1;

/// Run only after a separate admission owner has issued this exact tenant's
/// operator policy. The result must be durably stored and checked against the
/// bytes before a Temporal Child can emit a trusted `WebPageSnapshotV1`.
pub fn capture_admitted_public_page_v1(
    request: &WebFetchRequestV1,
    operator: &OperatorFetchPolicyV1,
) -> Result<NativePageCaptureV1, RuntimeWebFetchError> {
    let mut native =
        NativeHttpsTransportV1::new(Duration::from_secs(u64::from(request.timeout_seconds)));
    capture_checked(request, operator, &mut native)
}

/// Exact PDF bytes from the same authorized HTTPS transport as HTML.
/// This is a transport result, not a durable archive or source receipt.
#[derive(Debug)]
pub struct NativePdfCaptureV1 {
    pub checked_transport: WebFetchTransportResultV1,
    pub pdf_bytes: Vec<u8>,
    pub robots_by_url: BTreeMap<String, RobotsResponseEvidenceV1>,
}

fn validate_pdf_body(
    status: u16,
    content_type: &str,
    bytes: &[u8],
) -> Result<(), RuntimeWebFetchError> {
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    // Reject partial content, HTML error pages, and mislabeled binary data.
    // The acquisition owner separately verifies and parses the full PDF.
    if status != 200
        || !mime.eq_ignore_ascii_case("application/pdf")
        || !bytes.starts_with(b"%PDF-")
    {
        return Err(RuntimeWebFetchError::NotResourceSuccess);
    }
    Ok(())
}

/// Fetch a PDF only after the same independent tenant/host/byte/time
/// admission as a public HTML page. Reuse the guarded binary GET and its
/// DNS, TLS, robots, redirect, digest and streaming checks.
pub fn capture_admitted_public_pdf_v1(
    request: &WebFetchRequestV1,
    operator: &OperatorFetchPolicyV1,
) -> Result<NativePdfCaptureV1, RuntimeWebFetchError> {
    let mut native =
        NativeHttpsTransportV1::new(Duration::from_secs(u64::from(request.timeout_seconds)));
    native.total_body_budget = Some(u64::from(request.max_response_bytes));
    let checked_transport = drive_owner_browser_resource_v1(request, operator, &mut native)?;
    let (pdf_bytes, robots_by_url) = finish_capture(&mut native, &checked_transport)?;
    validate_pdf_body(
        checked_transport.status_code,
        &checked_transport.content_type,
        &pdf_bytes,
    )?;
    Ok(NativePdfCaptureV1 {
        checked_transport,
        pdf_bytes,
        robots_by_url,
    })
}

/// Real admitted GET probe; no caller-supplied transport and no body archive.
/// All policy and peer verification remains in the same guarded loop.
pub fn observe_admitted_availability_v1(
    request: &AvailabilityRequestV1,
    operator: &OperatorFetchPolicyV1,
) -> Result<AvailabilityObservationV1, AvailabilityFailureV1> {
    let mut native = NativeHttpsTransportV1::new(Duration::from_secs(u64::from(
        request.probe.timeout_seconds,
    )));
    native.total_body_budget = Some(u64::from(request.probe.max_response_bytes));
    let checked = drive_owner_availability_probe_v1(&request.probe, operator, &mut native)?;
    let observed_at_utc_millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .ok_or(AvailabilityFailureV1::Clock)?;
    let (final_url, http_status, status, redirects, robots_proof_hashes) = match checked {
        AvailabilityTransportOutcomeV2::Response(response) => {
            let status = if (200..=299).contains(&response.status_code) {
                AvailabilityStatusV1::HttpSuccess
            } else {
                AvailabilityStatusV1::HttpNonSuccess
            };
            (
                response.final_url,
                Some(response.status_code),
                status,
                response.redirect_hops,
                response.robots_hashes_by_url,
            )
        }
        AvailabilityTransportOutcomeV2::RequestTimedOut {
            final_url,
            redirect_hops,
            robots_hashes_by_url,
        } => (
            final_url,
            None,
            AvailabilityStatusV1::RequestTimedOut,
            redirect_hops,
            robots_hashes_by_url,
        ),
    };
    let observation = AvailabilityObservationV1 {
        request: request.clone(),
        observed_at_utc_millis,
        final_url,
        http_status,
        status,
        elapsed_ms: native.elapsed_ms(),
        redirects: redirects
            .into_iter()
            .map(|hop| AvailabilityRedirectV1 {
                source_url: hop.source_url,
                status_code: hop.status_code,
                destination_url: hop.destination_url,
            })
            .collect(),
        robots_proof_hashes,
    };
    observation.validate(request)?;
    Ok(observation)
}

/// The crawl's budget includes all body bytes, including robots, not just
/// the final HTML. No caller-supplied transport or endpoint is accepted.
pub fn capture_admitted_crawl_page_v1(
    request: &WebFetchRequestV1,
    operator: &OperatorFetchPolicyV1,
) -> Result<(NativePageCaptureV1, u32), RuntimeWebFetchError> {
    let mut native =
        NativeHttpsTransportV1::new(Duration::from_secs(u64::from(request.timeout_seconds)));
    native.total_body_budget = Some(u64::from(request.max_response_bytes));
    let capture = capture_checked(request, operator, &mut native)?;
    let observed_bytes = u32::try_from(native.total_body_bytes)
        .map_err(|_| RuntimeWebFetchError::RuntimeBudgetExceeded)?;
    Ok((capture, observed_bytes))
}

/// A verified final response without complete HTML. No unobserved body is
/// represented as an archived document.
#[derive(Debug)]
pub struct NativeCrawlNonPageV2 {
    pub checked_transport: WebFetchTransportResultV1,
    pub reason: CrawlNonPageReasonV2,
    pub robots_by_url: BTreeMap<String, RobotsResponseEvidenceV1>,
}

#[derive(Debug)]
pub enum NativeCrawlResponseV2 {
    Html(NativePageCaptureV1),
    NonPage(NativeCrawlNonPageV2),
}

/// One request sequence, never a probe followed by a second page GET.
pub fn capture_admitted_crawl_response_v2(
    request: &WebFetchRequestV1,
    operator: &OperatorFetchPolicyV1,
) -> Result<(NativeCrawlResponseV2, u32), RuntimeWebFetchError> {
    let mut native =
        NativeHttpsTransportV1::new(Duration::from_secs(u64::from(request.timeout_seconds)));
    native.total_body_budget = Some(u64::from(request.max_response_bytes));
    let checked_transport = drive_owner_crawl_v2(request, operator, &mut native)?;
    let (bytes, robots_by_url) = finish_capture(&mut native, &checked_transport)?;
    let observed_bytes = u32::try_from(native.total_body_bytes)
        .map_err(|_| RuntimeWebFetchError::RuntimeBudgetExceeded)?;
    let reason = crawl_non_page_reason_v2(
        checked_transport.status_code,
        &checked_transport.content_type,
    );
    let response = match reason {
        Some(reason) => {
            if !bytes.is_empty() {
                return Err(RuntimeWebFetchError::TransportNotVerified);
            }
            NativeCrawlResponseV2::NonPage(NativeCrawlNonPageV2 {
                checked_transport,
                reason,
                robots_by_url,
            })
        }
        None => NativeCrawlResponseV2::Html(NativePageCaptureV1 {
            checked_transport,
            html_bytes: bytes,
            robots_by_url,
        }),
    };
    Ok((response, observed_bytes))
}

fn capture_checked(
    request: &WebFetchRequestV1,
    operator: &OperatorFetchPolicyV1,
    native: &mut NativeHttpsTransportV1,
) -> Result<NativePageCaptureV1, RuntimeWebFetchError> {
    let checked_transport = drive_owner_web_fetch_v1(request, operator, native)?;
    let (html_bytes, robots_by_url) = finish_capture(native, &checked_transport)?;
    Ok(NativePageCaptureV1 {
        checked_transport,
        html_bytes,
        robots_by_url,
    })
}

fn finish_capture(
    native: &mut NativeHttpsTransportV1,
    checked_transport: &WebFetchTransportResultV1,
) -> Result<(Vec<u8>, BTreeMap<String, RobotsResponseEvidenceV1>), RuntimeWebFetchError> {
    if !checked_transport.has_consistent_redirect_trace() {
        return Err(RuntimeWebFetchError::InvalidRedirect);
    }
    let bytes = native
        .final_body_bytes
        .take()
        .ok_or(RuntimeWebFetchError::TransportFailed)?;
    if blake3::hash(&bytes).to_hex().to_string() != checked_transport.content_hash
        || bytes.len() as u64 != checked_transport.decoded_body_bytes
    {
        return Err(RuntimeWebFetchError::InvalidContentHash);
    }
    if native.robots_by_url.len() != checked_transport.robots_hashes_by_url.len()
        || checked_transport
            .robots_hashes_by_url
            .iter()
            .any(|(url, hash)| {
                native
                    .robots_by_url
                    .get(url)
                    .is_none_or(|observation| observation.digest() != *hash)
            })
    {
        return Err(RuntimeWebFetchError::RobotsNotAllowed);
    }
    Ok((bytes, std::mem::take(&mut native.robots_by_url)))
}

/// Actual response bytes from the same pinned public HTTPS transport.
/// Not a browser observation or a durable owner receipt.
#[derive(Debug)]
pub struct NativeBrowserResourceCaptureV1 {
    pub checked_transport: WebFetchTransportResultV1,
    pub body_bytes: Vec<u8>,
    pub robots_by_url: BTreeMap<String, RobotsResponseEvidenceV1>,
}

/// One sequential browser resource session, scoped to the independently
/// admitted document and one total byte/deadline budget, including robots.
/// A failed transfer poisons the session: there is no ambiguous resend.
pub struct NativeBrowserResourceSessionV1 {
    document: WebFetchRequestV1,
    operator: OperatorFetchPolicyV1,
    deadline: Instant,
    remaining_bytes: u32,
    failure: Option<RuntimeWebFetchError>,
}

impl NativeBrowserResourceSessionV1 {
    pub fn new(
        document: WebFetchRequestV1,
        operator: OperatorFetchPolicyV1,
    ) -> Result<Self, RuntimeWebFetchError> {
        operator.authorize(&document)?;
        let deadline = Instant::now() + Duration::from_secs(u64::from(document.timeout_seconds));
        let remaining_bytes = document.max_response_bytes;
        Ok(Self {
            document,
            operator,
            deadline,
            remaining_bytes,
            failure: None,
        })
    }

    /// A browser may reference a URL outside its admitted host set. Deny
    /// that reference before DNS without consuming or expanding authority.
    /// Actual failed transfers still poison the session.
    pub fn capture_browser_resource(
        &mut self,
        url: &str,
    ) -> Result<Option<NativeBrowserResourceCaptureV1>, RuntimeWebFetchError> {
        match prepare_browser_resource_request_v1(
            &self.document,
            &self.operator,
            url,
            self.document.max_response_bytes,
            self.document.timeout_seconds,
        ) {
            Ok(_) => self
                .capture(url, WebResponseKindV1::BrowserResource)
                .map(Some),
            Err(RuntimeWebFetchError::Static(_) | RuntimeWebFetchError::OperatorHostDenied) => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn capture(
        &mut self,
        url: &str,
        kind: WebResponseKindV1,
    ) -> Result<NativeBrowserResourceCaptureV1, RuntimeWebFetchError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let result = self.capture_once(url, kind);
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        result
    }

    fn capture_once(
        &mut self,
        url: &str,
        kind: WebResponseKindV1,
    ) -> Result<NativeBrowserResourceCaptureV1, RuntimeWebFetchError> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        let seconds = u8::try_from(remaining.as_secs())
            .map_err(|_| RuntimeWebFetchError::RuntimeBudgetExceeded)?;
        let request = prepare_browser_resource_request_v1(
            &self.document,
            &self.operator,
            url,
            self.remaining_bytes,
            seconds,
        )?;
        let mut native =
            NativeHttpsTransportV1::new(Duration::from_secs(u64::from(request.timeout_seconds)));
        native.total_body_budget = Some(u64::from(request.max_response_bytes));
        let checked_transport = match kind {
            WebResponseKindV1::HtmlDocument => {
                drive_owner_web_fetch_v1(&request, &self.operator, &mut native)?
            }
            WebResponseKindV1::BrowserResource => {
                drive_owner_browser_resource_v1(&request, &self.operator, &mut native)?
            }
            WebResponseKindV1::AvailabilityProbe | WebResponseKindV1::CrawlDocument => {
                return Err(RuntimeWebFetchError::NotResourceSuccess);
            }
        };
        let observed = u32::try_from(native.total_body_bytes)
            .map_err(|_| RuntimeWebFetchError::RuntimeBudgetExceeded)?;
        let (body_bytes, robots_by_url) = finish_capture(&mut native, &checked_transport)?;
        self.remaining_bytes = self
            .remaining_bytes
            .checked_sub(observed)
            .ok_or(RuntimeWebFetchError::RuntimeBudgetExceeded)?;
        if Instant::now() >= self.deadline {
            return Err(RuntimeWebFetchError::RuntimeBudgetExceeded);
        }
        Ok(NativeBrowserResourceCaptureV1 {
            checked_transport,
            body_bytes,
            robots_by_url,
        })
    }
}

pub struct NativeHttpsTransportV1 {
    started: Instant,
    total_timeout: Duration,
    total_robots_bytes: u64,
    total_body_budget: Option<u64>,
    total_body_bytes: u64,
    final_body_bytes: Option<Vec<u8>>,
    robots_by_url: BTreeMap<String, RobotsResponseEvidenceV1>,
}

impl NativeHttpsTransportV1 {
    pub fn new(total_timeout: Duration) -> Self {
        Self {
            started: Instant::now(),
            total_timeout,
            total_robots_bytes: 0,
            total_body_budget: None,
            total_body_bytes: 0,
            final_body_bytes: None,
            robots_by_url: BTreeMap::new(),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn time_left(&self, remaining_ms: u64) -> Result<Duration, RuntimeWebFetchError> {
        let until_total = self
            .total_timeout
            .checked_sub(self.started.elapsed())
            .ok_or(RuntimeWebFetchError::RuntimeBudgetExceeded)?;
        if remaining_ms == 0 || until_total.is_zero() {
            return Err(RuntimeWebFetchError::RuntimeBudgetExceeded);
        }
        Ok(until_total.min(Duration::from_millis(remaining_ms)))
    }

    fn client_for(
        &self,
        hop: &PinnedWebFetchHopV1,
        timeout: Duration,
    ) -> Result<Client, RuntimeWebFetchError> {
        // In particular, NEVER use an HTTPS proxy; its remote_addr would not
        // represent the intended source and could bypass DNS/peer admission.
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .resolve(&hop.host, SocketAddr::new(hop.pinned_address, 443))
            .timeout(timeout)
            .build()
            .map_err(|_| RuntimeWebFetchError::TransportFailed)
    }

    fn verified_response(
        &self,
        response: &Response,
        hop: &PinnedWebFetchHopV1,
    ) -> Result<(), RuntimeWebFetchError> {
        if response.remote_addr().map(|addr| addr.ip()) != Some(hop.pinned_address)
            || response.url().scheme() != "https"
            || response.url().host_str() != Some(hop.host.as_str())
        {
            return Err(RuntimeWebFetchError::TransportNotVerified);
        }
        Ok(())
    }

    fn read_bounded(
        &mut self,
        mut response: Response,
        budget: u64,
    ) -> Result<Vec<u8>, RuntimeWebFetchError> {
        let budget = self.total_body_budget.map_or(budget, |total| {
            budget.min(total.saturating_sub(self.total_body_bytes))
        });
        if budget == 0 || response.content_length().is_some_and(|len| len > budget) {
            return Err(RuntimeWebFetchError::RuntimeBudgetExceeded);
        }
        if response
            .headers()
            .get(CONTENT_ENCODING)
            .is_some_and(|v| v.as_bytes() != b"identity")
        {
            return Err(RuntimeWebFetchError::TransportFailed);
        }
        let known_length = response.content_length();
        let mut bytes = Vec::new();
        // On the crawl path never read a sentinel byte beyond the total
        // admitted budget. An exact-length chunked response at the limit is
        // conservatively rejected because EOF cannot be established.
        let limit = if self.total_body_budget.is_some() {
            budget
        } else {
            budget.saturating_add(1)
        };
        response
            .by_ref()
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|_| RuntimeWebFetchError::TransportFailed)?;
        self.total_body_bytes = self
            .total_body_bytes
            .checked_add(bytes.len() as u64)
            .ok_or(RuntimeWebFetchError::RuntimeBudgetExceeded)?;
        if bytes.len() as u64 > budget
            || (self.total_body_budget.is_some()
                && bytes.len() as u64 == budget
                && known_length != Some(budget))
        {
            return Err(RuntimeWebFetchError::RuntimeBudgetExceeded);
        }
        Ok(bytes)
    }
}

// A timeout fetching robots.txt is a spent request budget even when
// the subsequent operation would have been an availability probe.
fn request_failure(
    error: &reqwest::Error,
    kind: Option<WebResponseKindV1>,
) -> RuntimeWebFetchError {
    if error.is_timeout() {
        return request_timeout(kind);
    }
    if error.is_connect() {
        return RuntimeWebFetchError::DirectConnectionFailed;
    }
    RuntimeWebFetchError::TransportFailed
}

fn request_timeout(kind: Option<WebResponseKindV1>) -> RuntimeWebFetchError {
    match kind {
        Some(WebResponseKindV1::AvailabilityProbe) => RuntimeWebFetchError::ProbeRequestTimedOut,
        _ => RuntimeWebFetchError::RuntimeBudgetExceeded,
    }
}

impl WebFetchOwnerTransportV1 for NativeHttpsTransportV1 {
    fn resolve_dns(&mut self, host: &str) -> Result<Vec<IpAddr>, RuntimeWebFetchError> {
        // Refuse a host whose DNS answer contains *any* unsafe IP, even when
        // it also returns a valid public address. Caller re-checks the set.
        // libc resolver calls can otherwise outlive the entire HTTP budget.
        // At most six short-lived lookups are started (initial + redirects).
        let resolver_host = host.to_owned();
        let (send, receive) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let result = (resolver_host.as_str(), 443)
                .to_socket_addrs()
                .map(|addrs| addrs.map(|addr| addr.ip()).collect::<BTreeSet<IpAddr>>());
            let _ = send.send(result);
        });
        let answers = receive
            .recv_timeout(self.time_left(u64::MAX)?)
            .map_err(|_| RuntimeWebFetchError::RuntimeBudgetExceeded)?
            .map_err(|_| RuntimeWebFetchError::MissingDnsAnswer)?;
        if answers.is_empty() {
            return Err(RuntimeWebFetchError::MissingDnsAnswer);
        }
        if answers.iter().any(|ip| !is_public_egress_ip_v1(*ip)) {
            return Err(RuntimeWebFetchError::UnsafeDnsAnswer);
        }
        if self.started.elapsed() >= self.total_timeout {
            return Err(RuntimeWebFetchError::RuntimeBudgetExceeded);
        }
        Ok(answers.into_iter().collect())
    }

    fn fetch_robots_for_pinned_hop(
        &mut self,
        hop: &PinnedWebFetchHopV1,
        remaining_byte_limit: u64,
        remaining_deadline_ms: u64,
    ) -> Result<WebFetchTransportProofV1, RuntimeWebFetchError> {
        let remaining_robots = MAX_ROBOTS_BYTES.saturating_sub(self.total_robots_bytes);
        let limit = remaining_byte_limit.min(remaining_robots);
        if limit == 0 {
            return Err(RuntimeWebFetchError::RuntimeBudgetExceeded);
        }
        let mut robots_url =
            Url::parse(&hop.url).map_err(|_| RuntimeWebFetchError::TransportFailed)?;
        robots_url.set_path("/robots.txt");
        robots_url.set_query(None);
        let client = self.client_for(hop, self.time_left(remaining_deadline_ms)?)?;
        let response = client
            .get(robots_url)
            .header(USER_AGENT, HTTP_AGENT)
            .header(ACCEPT, "text/plain")
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|error| request_failure(&error, None))?;
        self.verified_response(&response, hop)?;
        let status = response.status();
        // robots.txt 404 has the protocol meaning "no robots rules".
        // In particular 401/403, 429, redirects, and 5xx are NOT treated as
        // permission to crawl or followed without an independent hop check.
        let (allowed, evidence) = if status == reqwest::StatusCode::NOT_FOUND {
            (
                true,
                RobotsResponseEvidenceV1 {
                    status_code: 404,
                    body: Vec::new(),
                },
            )
        } else if status.is_success() {
            let bytes = self.read_bounded(response, limit)?;
            let raw_text =
                std::str::from_utf8(&bytes).map_err(|_| RuntimeWebFetchError::RobotsNotAllowed)?;
            let path_url =
                Url::parse(&hop.url).map_err(|_| RuntimeWebFetchError::TransportFailed)?;
            let mut request_target = path_url.path().to_owned();
            if let Some(query) = path_url.query() {
                request_target.push('?');
                request_target.push_str(query);
            }
            (
                robots_allows_v1(raw_text, BOT_AGENT, &request_target)?,
                RobotsResponseEvidenceV1 {
                    status_code: status.as_u16(),
                    body: bytes,
                },
            )
        } else {
            return Err(RuntimeWebFetchError::RobotsNotAllowed);
        };
        self.total_robots_bytes += evidence.body.len() as u64;
        let hash = evidence.digest();
        self.robots_by_url.insert(hop.url.clone(), evidence);
        Ok(WebFetchTransportProofV1 {
            connected_peer_address: hop.pinned_address,
            tls_hostname_verified: true,
            robots_path_allowed: allowed,
            robots_policy_hash: hash,
        })
    }

    fn fetch_response_with_limits(
        &mut self,
        hop: &PinnedWebFetchHopV1,
        kind: WebResponseKindV1,
        remaining_byte_limit: u64,
        remaining_deadline_ms: u64,
    ) -> Result<WebFetchTransportResponseV1, RuntimeWebFetchError> {
        self.final_body_bytes = None;
        let client = self.client_for(hop, self.time_left(remaining_deadline_ms)?)?;
        let response = client
            .get(&hop.url)
            .header(USER_AGENT, HTTP_AGENT)
            .header(
                ACCEPT,
                match kind {
                    WebResponseKindV1::HtmlDocument | WebResponseKindV1::CrawlDocument => {
                        "text/html,application/xhtml+xml"
                    }
                    WebResponseKindV1::BrowserResource | WebResponseKindV1::AvailabilityProbe => {
                        "*/*"
                    }
                },
            )
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|error| request_failure(&error, Some(kind)))?;
        self.verified_response(&response, hop)?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let redirect_location = response
            .headers()
            .get(LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        // A redirect's Location is validated by drive_owner_web_fetch_v1
        // *before* the redirected target is resolved or connected.
        let read_body = match kind {
            WebResponseKindV1::AvailabilityProbe => false,
            WebResponseKindV1::CrawlDocument => {
                crawl_non_page_reason_v2(status, &content_type).is_none()
            }
            _ => (200..=299).contains(&status),
        };
        let bytes = if read_body {
            self.read_bounded(response, remaining_byte_limit)?
        } else {
            Vec::new()
        };
        let received_bytes = bytes.len() as u64;
        // The probe observes headers only. Its internal digest is the empty
        // body digest, not a claim about the unobserved document content.
        let content_hash = if kind == WebResponseKindV1::AvailabilityProbe {
            Some(blake3::hash(b"").to_hex().to_string())
        } else if (200..=299).contains(&status) || kind == WebResponseKindV1::CrawlDocument {
            self.final_body_bytes = Some(bytes);
            self.final_body_bytes
                .as_ref()
                .map(|value| blake3::hash(value).to_hex().to_string())
        } else {
            None
        };
        Ok(WebFetchTransportResponseV1 {
            connected_peer_address: hop.pinned_address,
            tls_hostname_verified: true,
            status_code: status,
            content_type,
            received_bytes,
            decoded_body_bytes: received_bytes,
            total_elapsed_ms: self.elapsed_ms(),
            redirect_location,
            content_hash,
        })
    }
}

/// Minimal conservative REP parser. Unknown directives do not grant access;
/// invalid robots text, malformed group syntax and exotic pattern escapes
/// fail closed. Specific agent groups never inherit looser wildcard rules.
pub fn robots_allows_v1(
    raw: &str,
    user_agent: &str,
    request_target: &str,
) -> Result<bool, RuntimeWebFetchError> {
    if raw.contains('\0')
        || !request_target.starts_with('/')
        || raw.len() > MAX_ROBOTS_BYTES as usize
    {
        return Err(RuntimeWebFetchError::RobotsNotAllowed);
    }
    // RFC 9309 §2.2.2: a percent-escaped *unreserved* URI octet must be
    // decoded before matching robots rules. Without this step, a disallowed
    // `/private` path could be fetched as `/%70rivate` without matching the
    // rule. Preserve reserved escapes (including `%2F`, `%2A` and `%24`) so
    // encoded slash, wildcard and anchor bytes cannot acquire syntax.
    let request_target = normalize_robots_octets_v1(request_target)?;
    let requested_agent = user_agent.to_ascii_lowercase();
    let mut group_agents = Vec::<String>::new();
    let mut current_rules = Vec::<(bool, String)>::new();
    let mut grouped_rules = Vec::<(Vec<String>, Vec<(bool, String)>)>::new();
    let mut in_rules = false;

    fn finish(
        groups: &mut Vec<(Vec<String>, Vec<(bool, String)>)>,
        agents: &mut Vec<String>,
        rules: &mut Vec<(bool, String)>,
        in_rules: &mut bool,
    ) {
        if !agents.is_empty() {
            groups.push((std::mem::take(agents), std::mem::take(rules)));
        }
        *in_rules = false;
    }

    for raw_line in raw.lines() {
        let line = raw_line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(RuntimeWebFetchError::RobotsNotAllowed);
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "user-agent" => {
                if in_rules {
                    finish(
                        &mut grouped_rules,
                        &mut group_agents,
                        &mut current_rules,
                        &mut in_rules,
                    );
                }
                if value.is_empty() || !value.is_ascii() || value.chars().any(char::is_whitespace) {
                    return Err(RuntimeWebFetchError::RobotsNotAllowed);
                }
                group_agents.push(value.to_ascii_lowercase());
            }
            "allow" | "disallow" if !group_agents.is_empty() => {
                in_rules = true;
                if !value.is_empty() {
                    current_rules.push((key == "allow", value.to_owned()));
                }
            }
            _ => {}
        }
    }
    finish(
        &mut grouped_rules,
        &mut group_agents,
        &mut current_rules,
        &mut in_rules,
    );

    let longest_specific = grouped_rules
        .iter()
        .flat_map(|(agents, _)| agents.iter())
        .filter(|agent| agent.as_str() != "*" && requested_agent.starts_with(agent.as_str()))
        .map(|agent| agent.len())
        .max();
    let mut best_rule: Option<(usize, bool)> = None;
    for (agents, rules) in grouped_rules {
        let matching = agents.iter().any(|agent| {
            if let Some(specific_len) = longest_specific {
                agent.as_str() != "*"
                    && agent.len() == specific_len
                    && requested_agent.starts_with(agent)
            } else {
                agent.as_str() == "*"
            }
        });
        if !matching {
            continue;
        }
        for (allow, pattern) in rules {
            let normalized_pattern = normalize_robots_octets_v1(&pattern)?;
            if robots_prefix_pattern_matches_v1(&normalized_pattern, &request_target)? {
                let length = robots_specificity_octets_v1(&normalized_pattern);
                if best_rule.is_none_or(|(existing, existing_allow)| {
                    length > existing || (length == existing && allow && !existing_allow)
                }) {
                    best_rule = Some((length, allow));
                }
            }
        }
    }
    Ok(best_rule.is_none_or(|(_, allow)| allow))
}

fn normalize_robots_octets_v1(input: &str) -> Result<String, RuntimeWebFetchError> {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(bytes.len());
    let mut offset = 0;
    while offset < bytes.len() {
        if bytes[offset] == b'%' {
            let digits = bytes
                .get(offset + 1..offset + 3)
                .ok_or(RuntimeWebFetchError::RobotsNotAllowed)?;
            let upper = digits[0].to_ascii_uppercase();
            let lower = digits[1].to_ascii_uppercase();
            if !upper.is_ascii_hexdigit() || !lower.is_ascii_hexdigit() {
                return Err(RuntimeWebFetchError::RobotsNotAllowed);
            }
            let hex = |byte: u8| {
                if byte.is_ascii_digit() {
                    byte - b'0'
                } else {
                    byte - b'A' + 10
                }
            };
            let decoded = hex(upper) * 16 + hex(lower);
            if decoded.is_ascii_alphanumeric() || b"-._~".contains(&decoded) {
                output.push(char::from(decoded));
            } else {
                output.push('%');
                output.push(char::from(upper));
                output.push(char::from(lower));
            }
            offset += 3;
        } else if !bytes[offset].is_ascii() {
            let byte = bytes[offset];
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            output.push('%');
            output.push(char::from(HEX[usize::from(byte >> 4)]));
            output.push(char::from(HEX[usize::from(byte & 0x0f)]));
            offset += 1;
        } else {
            output.push(char::from(bytes[offset]));
            offset += 1;
        }
    }
    Ok(output)
}

fn robots_specificity_octets_v1(pattern: &str) -> usize {
    let bytes = pattern.as_bytes();
    let mut offset = 0;
    let mut count = 0;
    while offset < bytes.len() {
        match bytes[offset] {
            b'*' | b'$' => offset += 1,
            b'%' => {
                // A valid percent-escaped octet is one logical rule octet.
                offset += 3;
                count += 1;
            }
            _ => {
                offset += 1;
                count += 1;
            }
        }
    }
    count
}

fn robots_prefix_pattern_matches_v1(
    pattern: &str,
    target: &str,
) -> Result<bool, RuntimeWebFetchError> {
    if !pattern.starts_with('/') || pattern.len() > 512 || pattern.contains('\\') {
        return Err(RuntimeWebFetchError::RobotsNotAllowed);
    }
    let anchored = pattern.ends_with('$');
    let without_end = if anchored {
        &pattern[..pattern.len() - 1]
    } else {
        pattern
    };
    if without_end.contains('$') {
        return Err(RuntimeWebFetchError::RobotsNotAllowed);
    }
    let pattern = without_end.as_bytes();
    let target = target.as_bytes();
    // Linear-space, linear-time wildcard matcher. A hostile 64 KiB robots
    // response cannot force a target.len() * pattern.len() DP allocation.
    let mut p = 0;
    let mut t = 0;
    let mut previous_star = None;
    let mut star_consumed_until = 0;
    while t < target.len() {
        if p == pattern.len() && !anchored {
            return Ok(true);
        }
        if p < pattern.len() && pattern[p] == b'*' {
            previous_star = Some(p);
            p += 1;
            star_consumed_until = t;
        } else if p < pattern.len() && pattern[p] == target[t] {
            p += 1;
            t += 1;
        } else if let Some(star) = previous_star {
            star_consumed_until += 1;
            t = star_consumed_until;
            p = star + 1;
        } else {
            return Ok(false);
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    Ok(p == pattern.len())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_timed_out_probe_request_is_a_probe_observation() {
        use RuntimeWebFetchError::*;
        use WebResponseKindV1::*;
        for kind in [None, Some(HtmlDocument), Some(BrowserResource)] {
            assert_eq!(request_timeout(kind), RuntimeBudgetExceeded);
        }
        assert_eq!(
            request_timeout(Some(AvailabilityProbe)),
            ProbeRequestTimedOut
        );
    }

    #[test]
    fn public_pdf_requires_exact_media_type_signature_and_complete_status() {
        let pdf = b"%PDF-1.7\n";
        assert!(validate_pdf_body(200, "application/pdf", pdf).is_ok());
        assert!(validate_pdf_body(200, "Application/PDF; charset=binary", pdf).is_ok());
        for (status, mime, body) in [
            (206, "application/pdf", pdf.as_slice()),
            (204, "application/pdf", pdf.as_slice()),
            (404, "application/pdf", pdf.as_slice()),
            (200, "application/octet-stream", pdf.as_slice()),
            (200, "text/html", pdf.as_slice()),
            (200, "application/pdf", b"<html>not a PDF</html>".as_slice()),
            (200, "application/pdf", b"".as_slice()),
        ] {
            assert_eq!(
                validate_pdf_body(status, mime, body),
                Err(RuntimeWebFetchError::NotResourceSuccess)
            );
        }
    }

    #[test]
    fn browser_resource_session_denies_private_target_before_dns_and_fails_closed() {
        let request = WebFetchRequestV1 {
            tenant_id: "tenant-a".into(),
            source_url: "https://www.example.com/".into(),
            allowed_hosts: BTreeSet::from(["www.example.com".into()]),
            max_response_bytes: 4096,
            max_redirects: 2,
            timeout_seconds: 10,
        };
        let operator = OperatorFetchPolicyV1 {
            authorized_tenant_id: request.tenant_id.clone(),
            allowed_hosts: request.allowed_hosts.clone(),
            max_response_bytes: request.max_response_bytes,
            max_redirects: request.max_redirects,
            timeout_seconds: request.timeout_seconds,
        };
        let mut session = NativeBrowserResourceSessionV1::new(request, operator).unwrap();
        let first = session
            .capture(
                "https://127.0.0.1/private",
                WebResponseKindV1::BrowserResource,
            )
            .unwrap_err();
        assert_eq!(
            session
                .capture(
                    "https://www.example.com/style.css",
                    WebResponseKindV1::BrowserResource
                )
                .unwrap_err(),
            first
        );
    }

    use super::*;

    #[test]
    fn robots_specific_agent_overrides_wildcard_and_obeys_longest_allow() {
        let file = concat!(
            "User-agent: *\nDisallow: /\n\n",
            "User-agent: siteArchitectBot\nDisallow: /private/\nAllow: /private/public/\n",
        );
        assert!(robots_allows_v1(file, BOT_AGENT, "/public/").unwrap());
        assert!(!robots_allows_v1(file, BOT_AGENT, "/private/customer").unwrap());
        assert!(robots_allows_v1(file, BOT_AGENT, "/private/public/index.html").unwrap());
    }

    #[test]
    fn robots_shorter_agent_allow_cannot_override_more_specific_disallow() {
        let file = "User-agent: site\nAllow: /\n\nUser-agent: siteArchitectBot\nDisallow: /\n";
        assert!(!robots_allows_v1(file, BOT_AGENT, "/private").unwrap());
    }

    #[test]
    fn robots_patterns_support_wildcard_and_terminal_anchor() {
        let file = "User-agent: *\nDisallow: /*?token=*\nAllow: /search?token=public$\n";
        assert!(!robots_allows_v1(file, BOT_AGENT, "/search?token=secret").unwrap());
        assert!(robots_allows_v1(file, BOT_AGENT, "/search?token=public").unwrap());
        assert!(robots_allows_v1(file, BOT_AGENT, "/search?other=value").unwrap());
    }

    #[test]
    fn malformed_robots_fails_closed() {
        for text in [
            "User-agent: *\nDisallow: private\n",
            "User-agent: *\nDisallow: /a$b\n",
            "\0",
        ] {
            assert_eq!(
                robots_allows_v1(text, BOT_AGENT, "/a").unwrap_err(),
                RuntimeWebFetchError::RobotsNotAllowed
            );
        }
    }

    #[test]
    fn no_rules_means_allowed() {
        assert!(robots_allows_v1("User-agent: *\nDisallow:\n", BOT_AGENT, "/").unwrap());
    }

    #[test]
    fn percent_encoded_unreserved_uri_and_rules_cannot_bypass_disallow() {
        for (rule, target) in [
            ("/private", "/%70rivate/customer"),
            ("/%70rivate", "/private/customer"),
            ("/private", "/%50rivate/customer"),
            ("/caf\u{00e9}", "/caf%C3%A9/order"),
        ] {
            let robots = format!("User-agent: *\nDisallow: {rule}\n");
            // URI matching stays case-sensitive: `%50` is uppercase P.
            assert_eq!(
                robots_allows_v1(&robots, BOT_AGENT, target).unwrap(),
                rule == "/private" && target == "/%50rivate/customer",
                "{rule} must be evaluated against {target} without decoding reserved syntax",
            );
        }
    }

    #[test]
    fn encoded_reserved_octets_remain_literal_and_malformed_escapes_fail_closed() {
        let robots = "User-agent: *\nDisallow: /file%2A.txt\n";
        assert!(!robots_allows_v1(robots, BOT_AGENT, "/file%2a.txt").unwrap());
        assert!(robots_allows_v1(robots, BOT_AGENT, "/file-name.txt").unwrap());
        let robots = "User-agent: *\nDisallow: /private\n";
        for malformed in ["/priva%", "/priva%2", "/priva%GG"] {
            assert_eq!(
                robots_allows_v1(robots, BOT_AGENT, malformed),
                Err(RuntimeWebFetchError::RobotsNotAllowed)
            );
        }
    }
}
