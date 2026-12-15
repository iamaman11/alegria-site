//! Sealed DataForSEO Google Organic Standard HTTP boundary for the separate
//! V2 paid owner. This module is deliberately NOT invoked by the V1 fixture
//! Activity. The V2 caller must first obtain an independently issued durable
//! paid-POST claim and never retry an ambiguous POST.
//!
//! Endpoint, transport and credential provenance are operator-owned; none of
//! them are accepted from a siteArchitect operation payload.

use super::access::AccessError;
use std::{ffi::OsString, path::Path, time::Duration};

use anyhow::{ensure, Context, Result};
use dataforseo_contracts::demand_wire::{DemandTaskRequest, MAX_DEMAND_RAW_BYTES};
use dataforseo_contracts::research_wire::{ResearchTaskRequest, MAX_RESPONSE_BYTES};
use dataforseo_contracts::{
    validate_discovery_shape_only, DataForSeoGoogleOrganicSearchInputV2,
    DataForSeoGoogleOrganicSearchOutputV2, DataForSeoOrganicHitV1, DataForSeoSourceStatusV1,
    SERP_SCHEMA_REVISION,
};
use reqwest::{
    header::{HeaderValue, AUTHORIZATION},
    Client, Method, RequestBuilder, Url,
};
use serde::Serialize;
#[cfg(test)]
use serde_json::json;
use serde_json::Value;

const PROVIDER_ORIGIN: &str = "https://api.dataforseo.com/";
const POST_PATH: &str = "v3/serp/google/organic/task_post";
const GET_PATH: &str = "v3/serp/google/organic/task_get/advanced/";
const MAX_POST_BYTES: usize = 64 * 1024;
const MAX_GET_BYTES: usize = 2 * 1024 * 1024;

/// Never derive or override this URL from a user-defined URL, proxy, recipe,
/// environment endpoint or HTTP redirection.
fn fixed_provider_origin() -> Result<Url> {
    let url = Url::parse(PROVIDER_ORIGIN)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("api.dataforseo.com")
            && url.port().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "provider origin must be the pinned DataForSEO HTTPS origin"
    );
    Ok(url)
}

#[derive(Clone)]
pub(super) enum LiveCredentials {
    File { login: String, password: String },
    Cloud(HeaderValue),
}

impl std::fmt::Debug for LiveCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveCredentials(<redacted>)")
    }
}

impl LiveCredentials {
    /// Operator-mounted 0400/0600 regular file, one `login:password` line.
    /// The user plan cannot supply credentials or the path.
    fn read_from_file(path: &Path) -> Result<Self> {
        ensure!(
            path.is_absolute(),
            "DataForSEO credential path must be absolute"
        );
        let meta = std::fs::symlink_metadata(path)?;
        ensure!(
            meta.file_type().is_file(),
            "credential file must be regular, not symlink"
        );
        ensure!(
            meta.len() > 2 && meta.len() <= 8 * 1024,
            "credential file is empty or oversized"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                meta.permissions().mode() & 0o077 == 0,
                "DataForSEO credential file must be private (0400/0600)"
            );
        }
        let raw = std::fs::read_to_string(path)?;
        let raw = raw.trim_end_matches(['\r', '\n']);
        let (login, password) = raw
            .split_once(':')
            .context("DataForSEO credential file must contain a login and password")?;
        ensure!(
            !login.is_empty()
                && !password.is_empty()
                && login.len() <= 256
                && password.len() <= 4096
                && login == login.trim()
                && password == password.trim()
                && !raw.chars().any(char::is_control),
            "invalid DataForSEO credential file"
        );
        Ok(Self::File {
            login: login.to_owned(),
            password: password.to_owned(),
        })
    }

    pub(super) fn select(
        file: Option<OsString>,
        cloud: Option<OsString>,
    ) -> Result<Self, AccessError> {
        match (file, cloud) {
            (None, None) => Err(AccessError::Missing),
            (Some(_), Some(_)) => Err(AccessError::Conflict),
            (Some(path), None) => {
                Self::read_from_file(Path::new(&path)).map_err(|_| AccessError::InvalidFile)
            }
            (None, Some(value)) => {
                // A managed proxy can supply an opaque placeholder. Do not
                // decode, re-encode or persist it. Only add the Basic scheme.
                let value = value
                    .to_str()
                    .filter(|v| {
                        (1..=8192).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_graphic())
                    })
                    .ok_or(AccessError::InvalidSecret)?;
                let mut header = HeaderValue::from_str(&format!("Basic {value}"))
                    .map_err(|_| AccessError::InvalidSecret)?;
                header.set_sensitive(true);
                Ok(Self::Cloud(header))
            }
        }
    }

    pub(super) fn cloud(&self) -> bool {
        matches!(self, Self::Cloud(_))
    }

    fn authorize(&self, request: RequestBuilder) -> RequestBuilder {
        match self {
            Self::File { login, password } => request.basic_auth(login, Some(password)),
            Self::Cloud(header) => request.header(AUTHORIZATION, header.clone()),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct PostedTask {
    pub task_id: String,
    pub raw_bytes: Vec<u8>,
    pub reported_cost_usd_micros: u64,
}

#[derive(Debug, Clone)]
pub(super) struct CompletedTask {
    pub raw_bytes: Vec<u8>,
    pub organic_hits: Vec<DataForSeoOrganicHitV1>,
    pub reported_cost_usd_micros: u64,
}

#[derive(Debug, Clone)]
pub(super) enum TaskRead {
    Pending,
    Completed(CompletedTask),
}

fn valid_task_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !value.starts_with("stub-serp-")
}

/// Exact decimal conversion with **round-up** at USD 1e-6 precision. Never
/// silently truncate a reported cost. Supports JSON's exponent spelling.
fn usd_micros(value: &Value) -> Result<u64> {
    let raw = match value {
        Value::Number(number) => number.to_string(),
        Value::String(value) => value.clone(),
        _ => anyhow::bail!("DataForSEO reported a non-numeric cost"),
    };
    dataforseo_contracts::money::usd_micros(&raw).context("invalid DataForSEO cost")
}

fn provider_task(bytes: &[u8], cap: usize) -> Result<Value> {
    ensure!(
        bytes.len() <= cap,
        "DataForSEO raw provider response exceeds cap"
    );
    let parsed: Value = serde_json::from_slice(bytes)?;
    ensure!(
        parsed["status_code"].as_i64() == Some(20000),
        "provider envelope rejected"
    );
    let tasks = parsed["tasks"]
        .as_array()
        .context("DataForSEO tasks missing")?;
    ensure!(
        tasks.len() == 1,
        "DataForSEO response is not exactly one task"
    );
    Ok(tasks[0].clone())
}

fn task_data_matches_query(data: &Value, input: &DataForSeoGoogleOrganicSearchInputV2) -> bool {
    data["keyword"].as_str() == Some(input.keyword.as_str())
        && data["language_code"].as_str() == Some(input.language_code.as_str())
        && data["location_code"].as_i64() == Some(input.location_code)
        && data["depth"].as_u64() == Some(u64::from(input.depth))
        && input
            .target
            .matches_echo(data["device"].as_str(), data["os"].as_str())
}

pub(super) fn parse_post_receipt(
    bytes: &[u8],
    input: &DataForSeoGoogleOrganicSearchInputV2,
) -> Result<PostedTask> {
    let task = provider_task(bytes, MAX_POST_BYTES)?;
    ensure!(
        task["status_code"].as_i64() == Some(20100),
        "DataForSEO task was not created"
    );
    let task_id = task["id"].as_str().context("missing provider task ID")?;
    ensure!(valid_task_id(task_id), "unexpected provider task ID");
    ensure!(
        task_data_matches_query(&task["data"], input),
        "DataForSEO provider task identity differs from requested query"
    );
    let cost = usd_micros(&task["cost"])?;
    ensure!(
        cost <= input.max_cost_usd_micros,
        "DataForSEO task cost exceeds grant cap"
    );
    Ok(PostedTask {
        task_id: task_id.to_owned(),
        raw_bytes: bytes.to_vec(),
        reported_cost_usd_micros: cost,
    })
}

fn parse_organic_hits(
    value: &Value,
    input: &DataForSeoGoogleOrganicSearchInputV2,
) -> Result<Vec<DataForSeoOrganicHitV1>> {
    let depth = input.depth;
    let mut hits = Vec::new();
    let mut ranks = std::collections::BTreeSet::new();
    let results = value["result"]
        .as_array()
        .context("missing completed provider result")?;
    ensure!(!results.is_empty(), "completed provider result is empty");
    if let Some(count) = value.get("result_count") {
        ensure!(
            count.as_u64() == u64::try_from(results.len()).ok(),
            "SERP result count differs from returned results"
        );
    }
    for result in results {
        // Some responses omit task.data. Check every identity field that
        // accompanies the ranked items, even when the task echo matched.
        ensure!(
            result
                .get("keyword")
                .is_none_or(|v| v.as_str() == Some(input.keyword.as_str()))
                && result
                    .get("language_code")
                    .is_none_or(|v| v.as_str() == Some(input.language_code.as_str()))
                && result
                    .get("location_code")
                    .is_none_or(|v| v.as_i64() == Some(input.location_code))
                && result
                    .get("type")
                    .is_none_or(|v| v.as_str() == Some("organic")),
            "DataForSEO result differs from approved organic query"
        );
        let items = result["items"]
            .as_array()
            .context("missing or invalid SERP items")?;
        if let Some(count) = result.get("items_count") {
            ensure!(
                count.as_u64() == u64::try_from(items.len()).ok(),
                "SERP item count differs from returned items"
            );
        }
        for item in items {
            let item_type = item["type"].as_str().context("missing SERP item type")?;
            if item_type != "organic" {
                continue;
            }
            let rank = item["rank_group"]
                .as_u64()
                .and_then(|rank| u32::try_from(rank).ok())
                .context("organic rank_group missing or invalid")?;
            ensure!(
                rank > 0 && rank <= depth && ranks.insert(rank),
                "invalid organic rank"
            );
            let title = item["title"].as_str().context("missing organic title")?;
            let url = item["url"].as_str().context("missing organic source URL")?;
            let source = Url::parse(url)?;
            ensure!(
                source.scheme() == "https"
                    && source.username().is_empty()
                    && source.password().is_none()
                    && source.host_str().is_some()
                    && source.fragment().is_none(),
                "organic discovery URL must be direct HTTPS"
            );
            let snippet = item["description"].as_str().unwrap_or_default();
            let domain = source.host_str().unwrap_or_default().to_ascii_lowercase();
            ensure!(
                title.len() <= 4096
                    && url.len() <= 2048
                    && snippet.len() <= 8192
                    && domain.len() <= 256,
                "organic discovery fields exceed typed bounds"
            );
            hits.push(DataForSeoOrganicHitV1 {
                rank,
                title: title.to_owned(),
                source_url: url.to_owned(),
                domain_norm: domain,
                snippet: snippet.to_owned(),
            });
        }
    }
    ensure!(
        hits.len() <= usize::try_from(depth)?,
        "too many organic results"
    );
    Ok(hits)
}

pub(super) fn parse_get_response(
    bytes: &[u8],
    task_id: &str,
    input: &DataForSeoGoogleOrganicSearchInputV2,
) -> Result<TaskRead> {
    ensure!(valid_task_id(task_id), "invalid paid task id for task_get");
    let task = provider_task(bytes, MAX_GET_BYTES)?;
    ensure!(
        task["id"].as_str() == Some(task_id),
        "DataForSEO GET task ID mismatch"
    );
    // Some provider responses omit echoed task parameters; whenever they
    // exist, enforce the same immutable keyword/location/language/depth as
    // the original approved POST. A known task ID alone is not sufficient
    // to accept a contradictory provider body as the requested SERP result.
    if !task["data"].is_null() {
        ensure!(
            task_data_matches_query(&task["data"], input),
            "DataForSEO GET task parameters differ from approved query"
        );
    }
    let status = task["status_code"]
        .as_i64()
        .context("missing task status")?;
    if status == 40601 || status == 40602 {
        ensure!(
            task["result"].is_null(),
            "queued provider task already has results"
        );
        return Ok(TaskRead::Pending);
    }
    ensure!(
        status == 20000,
        "DataForSEO task_get returned a terminal error"
    );
    let hits = parse_organic_hits(&task, input)?;
    let cost = usd_micros(&task["cost"])?;
    ensure!(
        cost <= input.max_cost_usd_micros,
        "DataForSEO GET cost exceeds cap"
    );
    Ok(TaskRead::Completed(CompletedTask {
        raw_bytes: bytes.to_vec(),
        organic_hits: hits,
        reported_cost_usd_micros: cost,
    }))
}

pub(super) fn validated_output(
    input: &DataForSeoGoogleOrganicSearchInputV2,
    post: &PostedTask,
    get: &CompletedTask,
) -> Result<DataForSeoGoogleOrganicSearchOutputV2> {
    let cost = post
        .reported_cost_usd_micros
        .checked_add(get.reported_cost_usd_micros)
        .context("DataForSEO combined cost overflow")?;
    ensure!(
        cost <= input.max_cost_usd_micros,
        "DataForSEO total cost exceeds grant cap"
    );
    let result = DataForSeoGoogleOrganicSearchOutputV2 {
        schema_revision: SERP_SCHEMA_REVISION,
        target: input.target,
        source_status: DataForSeoSourceStatusV1::SerpDiscoveryOnly,
        provider_task_id: post.task_id.clone(),
        provider_response_hash: blake3::hash(&get.raw_bytes).to_hex().to_string(),
        input_hash: blake3::hash(&serde_json::to_vec(input)?)
            .to_hex()
            .to_string(),
        provider_reported_cost_usd_micros: Some(cost),
        organic_results: get.organic_hits.clone(),
    };
    validate_discovery_shape_only(&result, input)?;
    Ok(result)
}

/// A deployment-owned price ceiling for the fixed Standard/normal request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StandardTariff {
    pub normal_page_ceiling_usd_micros: u64,
}

/// The exact typed provider wire request. The number of potentially billed
/// pages is bounded at the provider, not only after receiving its receipt.
#[derive(Debug, Serialize)]
struct StandardPostRequest<'a> {
    keyword: &'a str,
    language_code: &'a str,
    location_code: i64,
    depth: u32,
    device: &'static str,
    os: &'static str,
    max_crawl_pages: u32,
    priority: u8,
}

pub(super) struct PreparedStandardPost<'a> {
    input: &'a DataForSeoGoogleOrganicSearchInputV2,
    wire: StandardPostRequest<'a>,
    pub maximum_quoted_cost_usd_micros: u64,
}

impl<'a> PreparedStandardPost<'a> {
    pub(super) fn prepare(
        input: &'a DataForSeoGoogleOrganicSearchInputV2,
        tariff: StandardTariff,
    ) -> Result<Self> {
        dataforseo_contracts::validate_parameters_only(input, &input.scope)?;
        // Provider pricing (checked 2026-12-04):
        // https://dataforseo.com/pricing/google-serp/google-organic-serp-api
        // Standard queue: $0.0006/page; documented Google search operators
        // increase the price. Use a conservative full-price page ceiling
        // and a multiplicative bound for each recognized operator, never
        // assume discounts or refunds. The operator must independently
        // verify the installed account tariff before enabling live calls.
        ensure!(
            tariff.normal_page_ceiling_usd_micros >= 600,
            "DataForSEO verified Standard tariff missing or below documented base"
        );
        let pages = input.depth.div_ceil(10);
        let keyword = input.keyword.to_ascii_lowercase();
        let operator_names = [
            "site:",
            "inurl:",
            "intitle:",
            "intext:",
            "filetype:",
            "link:",
            "define:",
            "id:",
            "info:",
            "inanchor:",
            "allinurl:",
            "allintitle:",
            "allintext:",
            "allinanchor:",
        ];
        // Count each colon ending a recognized operator, even if preceded
        // by punctuation. This is intentionally conservative about quoted
        // operators; the same colon cannot count twice (e.g. allinurl:).
        let operator_count = keyword
            .match_indices(':')
            .filter(|(index, _)| {
                let prefix = &keyword[..=*index];
                operator_names.iter().any(|name| prefix.ends_with(*name))
            })
            .count();
        let multiplier = (0..operator_count).try_fold(1_u64, |cost, _| {
            cost.checked_mul(5)
                .context("DataForSEO keyword operator quote overflow")
        })?;
        let maximum_quoted_cost_usd_micros = tariff
            .normal_page_ceiling_usd_micros
            .checked_mul(u64::from(pages))
            .and_then(|amount| amount.checked_mul(multiplier))
            .context("DataForSEO maximum quote overflow")?;
        ensure!(
            maximum_quoted_cost_usd_micros <= input.max_cost_usd_micros,
            "DataForSEO maximum quoted charge exceeds approved cap"
        );
        Ok(Self {
            input,
            wire: StandardPostRequest {
                keyword: &input.keyword,
                language_code: &input.language_code,
                location_code: input.location_code,
                depth: input.depth,
                device: input.target.device(),
                os: input.target.os(),
                max_crawl_pages: pages,
                priority: 1,
            },
            maximum_quoted_cost_usd_micros,
        })
    }
}

/// All paid calls use the V2 ledger. The only standalone call is the
/// free, read-only account check. No operation may supply an origin.
pub(super) struct LiveDataForSeoHttp {
    client: Client,
    credentials: LiveCredentials,
    origin: Url,
}

impl LiveDataForSeoHttp {
    pub(super) fn new(credentials: LiveCredentials) -> Result<Self> {
        let builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(18));
        let builder = if credentials.cloud() {
            builder
        } else {
            builder.no_proxy()
        };
        Ok(Self {
            client: builder.build().map_err(|_| AccessError::Network)?,
            credentials,
            origin: fixed_provider_origin()?,
        })
    }

    fn request(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        let url = self.origin.join(path)?;
        ensure!(
            path.starts_with("v3/")
                && url.origin() == self.origin.origin()
                && url.path().starts_with("/v3/")
                && url.query().is_none()
                && url.fragment().is_none(),
            "unexpected DataForSEO route"
        );
        Ok(self.credentials.authorize(self.client.request(method, url)))
    }

    pub(super) async fn balance(&self) -> Result<serde_json::Number, AccessError> {
        let response = self
            .request(Method::GET, "v3/appendix/user_data")
            .map_err(|_| AccessError::Network)?
            .send()
            .await
            .map_err(|_| AccessError::Network)?;
        if !response.status().is_success() {
            return Err(AccessError::from_status(response.status().as_u16().into()));
        }
        let body = read_bounded(response, 2 * 1024 * 1024)
            .await
            .map_err(|error| {
                if error.is::<reqwest::Error>() {
                    AccessError::Network
                } else {
                    AccessError::InvalidResponse
                }
            })?;
        account_balance(&body)
    }

    /// A paid POST is at-most-once: never call this again when receipt is lost.
    /// The owner caller, not this HTTP primitive, owns durable SQL fencing.
    pub(super) async fn post_once(
        &self,
        prepared: &PreparedStandardPost<'_>,
    ) -> Result<PostedTask> {
        let body = serde_json::to_vec(&[&prepared.wire])?;
        let bytes = self
            .post_bytes(POST_PATH, body, MAX_POST_BYTES, Duration::from_secs(18))
            .await?;
        let posted = parse_post_receipt(&bytes, prepared.input)?;
        ensure!(
            posted.reported_cost_usd_micros <= prepared.maximum_quoted_cost_usd_micros,
            "DataForSEO provider charge exceeds verified tariff quote"
        );
        Ok(posted)
    }

    /// Safe GET-only continuation after a durable provider task ID exists.
    pub(super) async fn get_posted(
        &self,
        task_id: &str,
        input: &DataForSeoGoogleOrganicSearchInputV2,
    ) -> Result<TaskRead> {
        ensure!(valid_task_id(task_id), "invalid saved provider task ID");
        let bytes = self
            .get_bytes(&format!("{GET_PATH}{task_id}"), MAX_GET_BYTES)
            .await?;
        parse_get_response(&bytes, task_id, input)
    }

    // Only the shared runtime may call these after the committed paid claim.
    pub(super) async fn post_demand_once(
        &self,
        request: &DemandTaskRequest,
        quote: u64,
    ) -> Result<PostedTask> {
        let timeout = match request.mode() {
            dataforseo_contracts::demand::DemandModeV1::Standard => Duration::from_secs(18),
            dataforseo_contracts::demand::DemandModeV1::Live => Duration::from_secs(90),
        };
        let raw_bytes = self
            .post_bytes(
                request.post_path(),
                request.post_body()?,
                request.post_response_limit(),
                timeout,
            )
            .await?;
        let receipt = request.parse_post(&raw_bytes)?;
        ensure!(
            receipt.cost_usd_micros() <= quote,
            "DataForSEO demand charge exceeds verified tariff quote"
        );
        Ok(PostedTask {
            task_id: receipt.task_id().to_string(),
            raw_bytes,
            reported_cost_usd_micros: receipt.cost_usd_micros(),
        })
    }

    pub(super) async fn get_demand_posted(
        &self,
        request: &DemandTaskRequest,
        post: &PostedTask,
    ) -> Result<Vec<u8>> {
        let receipt = request.parse_post(&post.raw_bytes)?;
        ensure!(
            receipt.task_id().to_string() == post.task_id
                && receipt.cost_usd_micros() == post.reported_cost_usd_micros,
            "DataForSEO demand POST evidence mismatch"
        );
        let path = request.get_path(&receipt)?;
        self.get_bytes(&path, MAX_DEMAND_RAW_BYTES).await
    }

    /// Same pinned, non-retrying HTTP boundary as SERP and Demand.
    /// The caller must first commit the existing SQL paid claim.
    pub(super) async fn post_research_once(
        &self,
        request: &ResearchTaskRequest,
        quote: u64,
    ) -> Result<PostedTask> {
        let body = request.prepare(request.scope(), quote)?;
        let raw_bytes = self
            .post_bytes(
                request.post_path(),
                body,
                MAX_RESPONSE_BYTES,
                Duration::from_secs(90),
            )
            .await?;
        let output = request.decode(&raw_bytes, request.scope())?;
        let evidence = output.evidence();
        ensure!(
            evidence.provider_reported_cost_usd_micros <= quote,
            "DataForSEO research charge exceeds verified tariff quote"
        );
        Ok(PostedTask {
            task_id: evidence.provider_task_id.to_string(),
            raw_bytes,
            reported_cost_usd_micros: evidence.provider_reported_cost_usd_micros,
        })
    }

    async fn post_bytes(
        &self,
        path: &str,
        body: Vec<u8>,
        cap: usize,
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        let response = self
            .request(Method::POST, path)?
            .timeout(timeout)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await?
            .error_for_status()?;
        read_bounded(response, cap).await
    }

    async fn get_bytes(&self, path: &str, cap: usize) -> Result<Vec<u8>> {
        let response = self
            .request(Method::GET, path)?
            .send()
            .await?
            .error_for_status()?;
        read_bounded(response, cap).await
    }
}

/// Deserialize only the account fields needed for the diagnostic.
/// Provider messages, account identifiers and usage history stay out
/// of the report. A balance can be negative and is never a spend permit.
fn account_balance(bytes: &[u8]) -> Result<serde_json::Number, AccessError> {
    use serde::Deserialize;
    #[derive(Deserialize)]
    struct Account {
        money: Money,
    }
    #[derive(Deserialize)]
    struct Money {
        balance: serde_json::Number,
    }
    #[derive(Deserialize)]
    struct Task {
        status_code: u32,
        cost: Option<serde_json::Number>,
        result: Option<Vec<Account>>,
    }
    #[derive(Deserialize)]
    struct Envelope {
        status_code: u32,
        cost: Option<serde_json::Number>,
        tasks: Option<Vec<Task>>,
    }
    let response: Envelope =
        serde_json::from_slice(bytes).map_err(|_| AccessError::InvalidResponse)?;
    if response.status_code != 20000 {
        return Err(AccessError::from_status(response.status_code));
    }
    let [task]: [Task; 1] = response
        .tasks
        .and_then(|tasks| tasks.try_into().ok())
        .ok_or(AccessError::InvalidResponse)?;
    if task.status_code != 20000 {
        return Err(AccessError::from_status(task.status_code));
    }
    for cost in [response.cost, task.cost] {
        if cost.and_then(|v| v.as_f64()) != Some(0.0) {
            return Err(AccessError::InvalidResponse);
        }
    }
    let [account]: [Account; 1] = task
        .result
        .and_then(|rows| rows.try_into().ok())
        .ok_or(AccessError::InvalidResponse)?;
    Ok(account.money.balance)
}

async fn read_bounded(mut response: reqwest::Response, cap: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= cap.saturating_sub(bytes.len()),
            "DataForSEO response exceeds cap"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dataforseo_contracts::serp_target::{DesktopOs, MobileOs, SerpTarget};
    use operation_protocol::RunScope;

    fn query() -> DataForSeoGoogleOrganicSearchInputV2 {
        DataForSeoGoogleOrganicSearchInputV2 {
            schema_revision: SERP_SCHEMA_REVISION,
            scope: RunScope {
                tenant_id: "tenant-a".into(),
                run_id: "123e4567-e89b-42d3-a456-426614174000".into(),
            },
            keyword: "custom kitchens".into(),
            language_code: "en".into(),
            location_code: 2840,
            depth: 10,
            target: SerpTarget::Desktop(DesktopOs::Windows),
            max_cost_usd_micros: 10_000,
        }
    }

    fn post() -> Vec<u8> {
        br#"{"status_code":20000,"tasks":[{"status_code":20100,"id":"11151548-1307-0066-0000-aecf8c56ea58","cost":0.0006,"data":{"keyword":"custom kitchens","language_code":"en","location_code":2840,"depth":10,"device":"desktop","os":"windows"}}]}"#
            .to_vec()
    }

    fn get() -> Vec<u8> {
        br#"{"status_code":20000,"tasks":[{"status_code":20000,"id":"11151548-1307-0066-0000-aecf8c56ea58","cost":0,"result":[{"items":[{"type":"organic","rank_group":1,"rank_absolute":3,"title":"Kitchens","url":"https://example.com/kitchens","description":"Sample"}]}]}]}"#
            .to_vec()
    }

    #[test]
    fn standard_quote_bounds_provider_pages_and_search_operators_before_post() {
        let mut input = query();
        let tariff = StandardTariff {
            normal_page_ceiling_usd_micros: 600,
        };
        input.depth = 11;
        input.max_cost_usd_micros = 1199;
        assert!(PreparedStandardPost::prepare(&input, tariff).is_err());
        input.max_cost_usd_micros = 1200;
        let prepared = PreparedStandardPost::prepare(&input, tariff).unwrap();
        assert_eq!(prepared.maximum_quoted_cost_usd_micros, 1200);
        let wire = serde_json::to_value(&prepared.wire).unwrap();
        assert_eq!(wire["max_crawl_pages"], 2);
        assert_eq!(wire["depth"], 11);
        assert_eq!(wire["priority"], 1);
        assert_eq!(wire["device"], "desktop");
        assert_eq!(wire["os"], "windows");
        assert_eq!(wire.as_object().unwrap().len(), 8);

        input.keyword = "[SITE:example.org] (allintitle:kitchens)".into();
        input.max_cost_usd_micros = 29999;
        assert!(PreparedStandardPost::prepare(&input, tariff).is_err());
        input.max_cost_usd_micros = 30000;
        assert_eq!(
            PreparedStandardPost::prepare(&input, tariff)
                .unwrap()
                .maximum_quoted_cost_usd_micros,
            30000
        );
        assert!(PreparedStandardPost::prepare(
            &input,
            StandardTariff {
                normal_page_ceiling_usd_micros: 0
            },
        )
        .is_err());
    }

    #[test]
    fn valid_paid_post_get_bytes_produce_discovery_only_not_truth() {
        let input = query();
        let posted = parse_post_receipt(&post(), &input).unwrap();
        assert_eq!(posted.reported_cost_usd_micros, 600);
        assert_eq!(posted.raw_bytes, post());
        let read = parse_get_response(&get(), &posted.task_id, &input).unwrap();
        let TaskRead::Completed(complete) = read else {
            panic!("expected complete")
        };
        assert_eq!(complete.organic_hits[0].rank, 1);
        let output = validated_output(&input, &posted, &complete).unwrap();
        assert_eq!(
            output.source_status,
            DataForSeoSourceStatusV1::SerpDiscoveryOnly
        );
        assert_eq!(output.provider_reported_cost_usd_micros, Some(600));
        assert_eq!(
            output.provider_response_hash,
            blake3::hash(&get()).to_hex().to_string()
        );
    }

    #[test]
    fn completed_serp_must_match_query_even_without_task_echo() {
        let input = query();
        let posted = parse_post_receipt(&post(), &input).unwrap();
        let mut response: Value = serde_json::from_slice(&get()).unwrap();
        let task = &mut response["tasks"][0];
        task["result_count"] = json!(1);
        let result = &mut task["result"][0];
        result["keyword"] = json!(input.keyword);
        result["location_code"] = json!(input.location_code);
        result["language_code"] = json!(input.language_code);
        result["type"] = json!("organic");
        let read = |response: &Value| {
            parse_get_response(
                &serde_json::to_vec(response).unwrap(),
                &posted.task_id,
                &input,
            )
        };
        assert!(matches!(read(&response), Ok(TaskRead::Completed(_))));
        for (field, wrong) in [
            ("keyword", json!("unrelated search")),
            ("location_code", json!(2124)),
            ("language_code", json!("fr")),
            ("type", json!("images")),
            ("location_code", Value::Null),
        ] {
            let mut changed = response.clone();
            changed["tasks"][0]["result"][0][field] = wrong;
            assert!(read(&changed).is_err(), "accepted conflicting {field}");
        }
        response["tasks"][0]["result_count"] = json!(2);
        assert!(read(&response).is_err());
    }

    #[test]
    fn exact_target_is_shared_by_provider_wire_and_both_receipts() {
        let mut input = query();
        let tariff = StandardTariff {
            normal_page_ceiling_usd_micros: 600,
        };
        let targets = [
            SerpTarget::Desktop(DesktopOs::Windows),
            SerpTarget::Desktop(DesktopOs::Macos),
            SerpTarget::Mobile(MobileOs::Android),
            SerpTarget::Mobile(MobileOs::Ios),
        ];
        for target in targets {
            input.target = target;
            let prepared = PreparedStandardPost::prepare(&input, tariff).unwrap();
            let wire = serde_json::to_value(&prepared.wire).unwrap();
            assert_eq!(wire["device"], target.device());
            assert_eq!(wire["os"], target.os());

            let mut posted: Value = serde_json::from_slice(&post()).unwrap();
            posted["tasks"][0]["data"]["device"] = json!(target.device());
            posted["tasks"][0]["data"]["os"] = json!(target.os());
            let mut completed: Value = serde_json::from_slice(&get()).unwrap();
            completed["tasks"][0]["data"] = posted["tasks"][0]["data"].clone();
            let post_bytes = serde_json::to_vec(&posted).unwrap();
            let get_bytes = serde_json::to_vec(&completed).unwrap();
            let task_id = posted["tasks"][0]["id"].as_str().unwrap();
            for expected in targets {
                input.target = expected;
                assert_eq!(
                    parse_post_receipt(&post_bytes, &input).is_ok(),
                    target == expected
                );
                assert_eq!(
                    parse_get_response(&get_bytes, task_id, &input).is_ok(),
                    target == expected
                );
            }
        }
    }

    #[test]
    fn immutable_task_provenance_and_cost_fail_closed() {
        let input = query();
        for (old, bad) in [
            ("custom kitchens", "different query"),
            ("2840", "2203"),
            ("20100", "40501"),
            ("0.0006", "0.6"),
            ("desktop", "mobile"),
            ("windows", "macos"),
        ] {
            let modified = String::from_utf8(post()).unwrap().replace(old, bad);
            assert!(parse_post_receipt(modified.as_bytes(), &input).is_err());
        }
        assert!(parse_get_response(&get(), "wrong-task-id", &input).is_err());
        let tampered = String::from_utf8(get())
            .unwrap()
            .replace("https://example.com/", "http://127.0.0.1/");
        assert!(parse_get_response(
            tampered.as_bytes(),
            "11151548-1307-0066-0000-aecf8c56ea58",
            &input
        )
        .is_err());
    }

    #[test]
    fn completed_get_echo_must_not_substitute_a_different_approved_query() {
        let input = query();
        let task_id = "11151548-1307-0066-0000-aecf8c56ea58";
        let mut echoed: Value = serde_json::from_slice(&get()).unwrap();
        echoed["tasks"][0]["data"] = json!({
            "keyword": input.keyword.clone(),
            "language_code": input.language_code.clone(),
            "location_code": input.location_code,
            "depth": input.depth,
            "device": input.target.device(),
            "os": input.target.os(),
        });
        assert!(matches!(
            parse_get_response(&serde_json::to_vec(&echoed).unwrap(), task_id, &input),
            Ok(TaskRead::Completed(_))
        ));
        for (field, altered) in [
            ("keyword", json!("unapproved query")),
            ("language_code", json!("de")),
            ("location_code", json!(2203)),
            ("depth", json!(100)),
            ("device", json!("mobile")),
            ("os", json!("macos")),
        ] {
            let mut tampered = echoed.clone();
            tampered["tasks"][0]["data"][field] = altered;
            assert!(
                parse_get_response(&serde_json::to_vec(&tampered).unwrap(), task_id, &input)
                    .is_err(),
                "{field}: GET cannot relabel an approved query"
            );
        }
    }

    #[test]
    fn absolute_position_cannot_substitute_organic_group_rank() {
        let input = query();
        let task_id = "11151548-1307-0066-0000-aecf8c56ea58";
        let mut response: Value = serde_json::from_slice(&get()).unwrap();
        let item = &mut response["tasks"][0]["result"][0]["items"][0];
        item.as_object_mut().unwrap().remove("rank_group");
        assert!(
            parse_get_response(&serde_json::to_vec(&response).unwrap(), task_id, &input).is_err()
        );
    }

    #[test]
    fn malformed_serp_is_not_a_confirmed_empty_organic_result() {
        let input = query();
        let task_id = "11151548-1307-0066-0000-aecf8c56ea58";
        let original: Value = serde_json::from_slice(&get()).unwrap();
        for malformed in [
            json!([]),
            json!([{}]),
            json!([{"items": null}]),
            json!([{"items": {}}]),
            json!([{"items": [{}]}]),
            json!([{"items": [{"type": null}]}]),
            json!([{"items_count": 1, "items": []}]),
        ] {
            let mut response = original.clone();
            response["tasks"][0]["result"] = malformed;
            let bytes = serde_json::to_vec(&response).unwrap();
            assert!(parse_get_response(&bytes, task_id, &input).is_err());
        }

        for valid in [
            json!([{"items_count": 0, "items": []}]),
            json!([{"items_count": 1, "items": [{"type": "paid"}]}]),
        ] {
            let mut response = original.clone();
            response["tasks"][0]["result"] = valid;
            let bytes = serde_json::to_vec(&response).unwrap();
            let TaskRead::Completed(result) = parse_get_response(&bytes, task_id, &input).unwrap()
            else {
                panic!("expected complete");
            };
            assert!(result.organic_hits.is_empty());
        }
    }

    #[test]
    fn pending_is_explicit_and_cannot_be_claimed_as_result() {
        let queued = br#"{"status_code":20000,"tasks":[{"status_code":40602,"id":"11151548-1307-0066-0000-aecf8c56ea58","result":null}]}"#;
        assert!(matches!(
            parse_get_response(queued, "11151548-1307-0066-0000-aecf8c56ea58", &query()).unwrap(),
            TaskRead::Pending
        ));
        let broken = br#"{"status_code":20000,"tasks":[{"status_code":40401,"id":"11151548-1307-0066-0000-aecf8c56ea58","result":null}]}"#;
        assert!(
            parse_get_response(broken, "11151548-1307-0066-0000-aecf8c56ea58", &query()).is_err()
        );
    }

    #[test]
    fn cost_conversion_rounds_up_and_denies_overflow() {
        for (sample, expected) in [
            ("0.0000001", 1_u64),
            ("0.0006", 600),
            ("1e-6", 1),
            ("0", 0),
            ("0.00000000000000000000001", 1),
        ] {
            let value: Value = serde_json::from_str(sample).unwrap();
            assert_eq!(usd_micros(&value).unwrap(), expected);
        }
        for sample in ["-1", "1e30", "1e-2147483648"] {
            let value = Value::String(sample.to_owned());
            assert!(usd_micros(&value).is_err());
        }
    }

    #[test]
    fn both_sources_produce_the_same_sensitive_basic_header_only_for_pinned_routes() {
        let file = LiveCredentials::File {
            login: "test".into(),
            password: "test".into(),
        };
        let cloud = LiveCredentials::select(None, Some("dGVzdDp0ZXN0".into())).unwrap();
        for credentials in [file, cloud] {
            assert!(!format!("{credentials:?}").contains("dGVzd"));
            let provider = LiveDataForSeoHttp::new(credentials).unwrap();
            for method in [Method::GET, Method::POST] {
                let request = provider
                    .request(method, POST_PATH)
                    .unwrap()
                    .build()
                    .unwrap();
                assert_eq!(request.headers()[AUTHORIZATION], "Basic dGVzdDp0ZXN0");
                assert!(request.headers()[AUTHORIZATION].is_sensitive());
                assert!(!format!("{request:?}").contains("dGVzd"));
            }
            for bad in [
                "https://example.org/",
                "//example.org/",
                "v3/../other",
                "v3/post?x=1",
            ] {
                assert!(provider.request(Method::GET, bad).is_err());
            }
        }
    }

    #[tokio::test]
    async fn account_check_sends_one_get_rejects_redirects_and_never_posts() {
        use std::{io::Write, net::TcpListener};
        for (status, expected) in [
            (200, Ok("-12.25")),
            (401, Err(AccessError::Unauthorized)),
            (429, Err(AccessError::RateLimited)),
            (302, Err(AccessError::Rejected)),
        ] {
            let socket = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = Url::parse(&format!("http://{}/", socket.local_addr().unwrap())).unwrap();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = socket.accept().unwrap();
                let request = crate::tests::read_fixture_request(&mut stream);
                assert!(request.starts_with("GET /v3/appendix/user_data HTTP/1.1"));
                assert!(request
                    .lines()
                    .any(|line| line == "authorization: Basic opaque_test_binding"));
                let body = r#"{"status_code":20000,"cost":0,"tasks":[{"status_code":20000,"cost":0,"result":[{"login":"private","money":{"balance":-12.25}}]}]}"#;
                write!(stream,"HTTP/1.1 {status} test\r\nLocation: /wrong\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            });
            let secret = LiveCredentials::select(None, Some("opaque_test_binding".into())).unwrap();
            let mut provider = LiveDataForSeoHttp::new(secret).unwrap();
            provider.origin = origin;
            let response = provider.balance().await.map(|balance| balance.to_string());
            assert_eq!(response.as_deref().map_err(|e| *e), expected);
            server.join().unwrap();
        }
    }

    #[test]
    fn account_response_requires_one_free_success_and_never_reflects_provider_text() {
        assert_eq!(
            account_balance(br#"{"status_code":40100,"status_message":"private","tasks":[]}"#),
            Err(AccessError::Unauthorized)
        );
        assert_eq!(
            account_balance(
                br#"{"status_code":20000,"tasks":[{"status_code":40203,"result":[]}]}"#
            ),
            Err(AccessError::LimitReached)
        );
        for body in [
            r#"{"status_code":20000,"cost":0,"tasks":[]}"#,
            r#"{"status_code":20000,"cost":1,"tasks":[{"status_code":20000,"cost":0,"result":[{"money":{"balance":1}}]}]}"#,
            r#"{"status_code":20000,"cost":0,"tasks":[{"status_code":20000,"cost":0,"result":[{"money":{"balance":"private"}}]}]}"#,
        ] {
            assert_eq!(
                account_balance(body.as_bytes()),
                Err(AccessError::InvalidResponse)
            );
        }
    }

    #[test]
    fn provider_origin_is_pinned_and_credentials_debug_redacted() {
        let url = fixed_provider_origin().unwrap();
        assert_eq!(url.as_str(), PROVIDER_ORIGIN);
        let credentials = LiveCredentials::File {
            login: "secret-login".into(),
            password: "secret-password".into(),
        };
        assert!(!format!("{credentials:?}").contains("secret"));
        let client = LiveDataForSeoHttp::new(credentials).unwrap();
        assert_eq!(client.origin, url);
    }

    #[cfg(unix)]
    #[test]
    fn private_operator_credential_file_required_without_secret_leakage() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let root = std::env::temp_dir().join(format!(
            "dataforseo-private-credential-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&root).unwrap();
        let secret = root.join("provider-login");
        std::fs::write(&secret, "login-example:password-example\n").unwrap();

        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        let verified = LiveCredentials::read_from_file(&secret).unwrap();
        assert!(
            matches!(verified, LiveCredentials::File { login, password } if login == "login-example" && password == "password-example")
        );

        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o644)).unwrap();
        let world_readable = LiveCredentials::read_from_file(&secret)
            .expect_err("world-readable provider credentials must be rejected");
        assert!(!world_readable.to_string().contains("password-example"));
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();

        let symlink_path = root.join("linked-provider-login");
        symlink(&secret, &symlink_path).unwrap();
        assert!(LiveCredentials::read_from_file(&symlink_path).is_err());
        assert!(LiveCredentials::read_from_file(Path::new("relative-secret")).is_err());

        std::fs::remove_file(&symlink_path).unwrap();
        std::fs::remove_file(&secret).unwrap();
        std::fs::remove_dir(&root).unwrap();
    }
}
