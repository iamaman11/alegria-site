//! Typed projection of the official provider response, at the wire boundary.
//! This is not a trusted observation until the real owner seals its receipt.
use super::wire::{category, crux_metric, form_factor, GoogleCommand};
use super::*;
use serde::de::DeserializeOwned;

pub const MAX_PROVIDER_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

pub use super::wire::GoogleResult;

impl GoogleResult {
    /// Reopen a durable typed observation and bind it to the original input.
    /// This does not re-fetch the provider or promote fixture evidence.
    pub fn decode_observation(
        operation: &OperationRef,
        exact_input: &[u8],
        payload: &[u8],
    ) -> Result<Self, Failure> {
        let command = GoogleCommand::decode(operation, exact_input)?;
        let result = Self::read(command, payload)?;
        let evidence = result.evidence();
        if evidence.input_hash != operation_protocol::owner_content_hash(exact_input)
            || evidence.response_hash.len() != 64
            || !evidence
                .response_hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            || !(200..300).contains(&evidence.http_status)
            || !chrono::DateTime::parse_from_rfc3339(&evidence.observed_at_utc)
                .is_ok_and(|date| date.offset().local_minus_utc() == 0)
        {
            return Err(Failure::InvalidResponse);
        }
        match &result {
            Self::SearchPerformance(value) => {
                validate_performance_rows(&value.request, value.aggregation, &value.rows)?;
            }
            Self::AnalyticsReport(value) => {
                validate_analytics_rows(&value.request, value.row_count, &value.rows)?;
            }
            _ => {}
        }
        result.encode()?;
        Ok(result)
    }
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Failure> {
    serde_json::from_slice(bytes).map_err(|_| Failure::InvalidResponse)
}

fn score(value: Option<f64>) -> bool {
    value.is_none_or(|score| score.is_finite() && (0.0..=1.0).contains(&score))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceResponse {
    #[serde(default)]
    rows: Vec<PerformanceRow>,
    response_aggregation_type: String,
    metadata: Option<PerformanceMetadata>,
}

#[derive(Deserialize)]
struct PerformanceRow {
    #[serde(default)]
    keys: Vec<String>,
    clicks: f64,
    impressions: f64,
    ctr: f64,
    position: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceMetadata {
    #[serde(alias = "first_incomplete_date")]
    first_incomplete_date: Option<String>,
    #[serde(alias = "first_incomplete_hour")]
    first_incomplete_hour: Option<String>,
}

// Provider dates are calendar dates in the provider's reporting timezone.
// Do not reinterpret them as UTC observations.
fn date_in_range(value: &str, format: &str, range: &DateRangeV1) -> bool {
    let Ok(date) = NaiveDate::parse_from_str(value, format) else {
        return false;
    };
    if date.format(format).to_string() != value {
        return false;
    }
    let Ok(start) = NaiveDate::parse_from_str(&range.start_date, "%Y-%m-%d") else {
        return false;
    };
    let Ok(end) = NaiveDate::parse_from_str(&range.end_date, "%Y-%m-%d") else {
        return false;
    };
    (start..=end).contains(&date)
}

fn validate_performance_rows(
    request: &SearchPerformanceRequestV1,
    observed_aggregation: SearchAggregationV1,
    rows: &[SearchPerformanceRowV1],
) -> Result<(), Failure> {
    if rows.len() > request.row_limit as usize
        || (request.aggregation != SearchAggregationV1::Auto
            && observed_aggregation != request.aggregation)
    {
        return Err(Failure::InvalidResponse);
    }
    let mut keys = BTreeSet::new();
    for row in rows {
        if row.keys.len() != request.dimensions.len()
            || !keys.insert(&row.keys)
            || [row.clicks, row.impressions, row.position]
                .iter()
                .any(|value| !value.is_finite() || *value < 0.0)
            || !score(Some(row.ctr))
            || row.clicks > row.impressions
            || request
                .dimensions
                .iter()
                .zip(&row.keys)
                .any(|(dimension, value)| match dimension {
                    SearchDimensionV1::Date => !date_in_range(value, "%Y-%m-%d", &request.dates),
                    SearchDimensionV1::Page => request.property.contains_url(value).is_err(),
                    _ => false,
                })
        {
            return Err(Failure::InvalidResponse);
        }
    }
    Ok(())
}

fn performance(
    request: SearchPerformanceRequestV1,
    evidence: ProviderEvidenceV1,
    bytes: &[u8],
) -> Result<GoogleResult, Failure> {
    let wire: PerformanceResponse = parse(bytes)?;
    // Accept the Search Console discovery enum and the Webmasters v3 spelling.
    let observed_aggregation = match wire.response_aggregation_type.as_str() {
        "auto" | "AUTO" => SearchAggregationV1::Auto,
        "byPage" | "BY_PAGE" => SearchAggregationV1::ByPage,
        "byProperty" | "BY_PROPERTY" => SearchAggregationV1::ByProperty,
        "byNewsShowcasePanel" | "BY_NEWS_SHOWCASE_PANEL" => {
            SearchAggregationV1::ByNewsShowcasePanel
        }
        _ => return Err(Failure::InvalidResponse),
    };
    let rows = wire
        .rows
        .into_iter()
        .map(|row| SearchPerformanceRowV1 {
            keys: row.keys,
            clicks: row.clicks,
            impressions: row.impressions,
            ctr: row.ctr,
            position: row.position,
        })
        .collect::<Vec<_>>();
    validate_performance_rows(&request, observed_aggregation, &rows)?;
    let (first_incomplete_date, first_incomplete_hour) = wire
        .metadata
        .map(|value| (value.first_incomplete_date, value.first_incomplete_hour))
        .unwrap_or_default();
    Ok(GoogleResult::SearchPerformance(
        SearchPerformanceObservationV1 {
            request,
            evidence,
            aggregation: observed_aggregation,
            first_incomplete_date,
            first_incomplete_hour,
            rows,
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectionEnvelope {
    inspection_result: InspectionResult,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectionResult {
    inspection_result_link: Option<String>,
    index_status_result: Option<IndexResult>,
    mobile_usability_result: Option<MobileResult>,
    rich_results_result: Option<RichResult>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexResult {
    verdict: Option<String>,
    coverage_state: Option<String>,
    robots_txt_state: Option<String>,
    indexing_state: Option<String>,
    page_fetch_state: Option<String>,
    last_crawl_time: Option<String>,
    google_canonical: Option<String>,
    user_canonical: Option<String>,
    #[serde(default)]
    referring_urls: Vec<String>,
    #[serde(default)]
    sitemap: Vec<String>,
}

#[derive(Deserialize)]
struct MobileIssue {
    #[serde(rename = "issueType")]
    issue_type: String,
}

#[derive(Deserialize)]
struct MobileResult {
    verdict: Option<String>,
    #[serde(default)]
    issues: Vec<MobileIssue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RichResult {
    verdict: Option<String>,
    #[serde(default)]
    detected_items: Vec<RichItems>,
}

#[derive(Deserialize)]
struct RichItems {
    #[serde(rename = "richResultType")]
    result_type: String,
    #[serde(default)]
    items: Vec<RichItem>,
}

#[derive(Deserialize)]
struct RichItem {
    #[serde(default)]
    issues: Vec<RichIssue>,
}

#[derive(Deserialize)]
struct RichIssue {
    #[serde(rename = "issueMessage")]
    message: String,
}

fn inspection(
    request: InspectUrlRequestV1,
    evidence: ProviderEvidenceV1,
    bytes: &[u8],
) -> Result<GoogleResult, Failure> {
    let result = parse::<InspectionEnvelope>(bytes)?.inspection_result;
    if result.index_status_result.is_none()
        && result.mobile_usability_result.is_none()
        && result.rich_results_result.is_none()
    {
        return Err(Failure::InvalidResponse);
    }
    let index_status = result.index_status_result.map(|value| IndexStatusV1 {
        verdict: value.verdict,
        coverage_state: value.coverage_state,
        robots_txt_state: value.robots_txt_state,
        indexing_state: value.indexing_state,
        page_fetch_state: value.page_fetch_state,
        last_crawl_time: value.last_crawl_time,
        google_canonical: value.google_canonical,
        user_canonical: value.user_canonical,
        referring_urls: value.referring_urls,
        sitemaps: value.sitemap,
    });
    let mobile_usability = result
        .mobile_usability_result
        .map(|value| InspectionVerdictV1 {
            verdict: value.verdict,
            issues: value
                .issues
                .into_iter()
                .map(|issue| issue.issue_type)
                .collect(),
        });
    let rich_results = result.rich_results_result.map(|value| InspectionVerdictV1 {
        verdict: value.verdict,
        issues: value
            .detected_items
            .into_iter()
            .flat_map(|group| {
                group.items.into_iter().flat_map(move |item| {
                    let kind = group.result_type.clone();
                    item.issues
                        .into_iter()
                        .map(move |issue| format!("{kind}: {}", issue.message))
                })
            })
            .collect(),
    });
    Ok(GoogleResult::InspectUrl(InspectUrlObservationV1 {
        request,
        evidence,
        inspection_result_link: result.inspection_result_link,
        index_status,
        mobile_usability,
        rich_results,
    }))
}

#[derive(Deserialize)]
struct SitemapList {
    #[serde(default)]
    sitemap: Vec<SitemapWire>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SitemapWire {
    path: String,
    last_submitted: Option<String>,
    last_downloaded: Option<String>,
    is_pending: bool,
    #[serde(rename = "isSitemapsIndex")]
    is_sitemap_index: bool,
    errors: String,
    warnings: String,
    #[serde(default)]
    contents: Vec<SitemapContentWire>,
}

#[derive(Deserialize)]
struct SitemapContentWire {
    #[serde(rename = "type")]
    content_type: String,
    submitted: Option<String>,
    indexed: Option<String>,
}

fn count(value: &str) -> Result<u64, Failure> {
    value.parse().map_err(|_| Failure::InvalidResponse)
}

fn sitemaps(
    request: ListSitemapsRequestV1,
    evidence: ProviderEvidenceV1,
    bytes: &[u8],
) -> Result<GoogleResult, Failure> {
    let wire: SitemapList = parse(bytes)?;
    let mut entries = Vec::new();
    for item in wire.sitemap {
        public_url(&item.path).map_err(|_| Failure::InvalidResponse)?;
        let mut contents = Vec::new();
        for content in item.contents {
            contents.push(SitemapContentV1 {
                content_type: content.content_type,
                submitted: content.submitted.as_deref().map(count).transpose()?,
                indexed: content.indexed.as_deref().map(count).transpose()?,
            });
        }
        entries.push(SitemapEntryV1 {
            path: item.path,
            last_submitted: item.last_submitted,
            last_downloaded: item.last_downloaded,
            is_pending: item.is_pending,
            is_sitemap_index: item.is_sitemap_index,
            errors: count(&item.errors)?,
            warnings: count(&item.warnings)?,
            contents,
        });
    }
    Ok(GoogleResult::ListSitemaps(ListSitemapsObservationV1 {
        request,
        evidence,
        sitemaps: entries,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnalyticsResponse {
    #[serde(default)]
    dimension_headers: Vec<Header>,
    metric_headers: Vec<MetricHeader>,
    #[serde(default)]
    rows: Vec<AnalyticsWireRow>,
    row_count: u64,
    metadata: Option<AnalyticsMetadata>,
}

#[derive(Deserialize)]
struct Header {
    name: String,
}

#[derive(Deserialize)]
struct MetricHeader {
    name: String,
    #[serde(rename = "type")]
    metric_type: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnalyticsWireRow {
    #[serde(default)]
    dimension_values: Vec<Cell>,
    metric_values: Vec<Cell>,
}

#[derive(Deserialize)]
struct Cell {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnalyticsMetadata {
    subject_to_thresholding: Option<bool>,
    data_loss_from_other_row: Option<bool>,
    sampling_metadatas: Option<Vec<SamplingMetadata>>,
    currency_code: Option<String>,
    time_zone: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SamplingMetadata {
    samples_read_count: String,
    sampling_space_size: String,
}

fn validate_analytics_rows(
    request: &AnalyticsReportRequestV1,
    row_count: u64,
    rows: &[AnalyticsRowV1],
) -> Result<(), Failure> {
    if rows.len() > request.limit as usize
        || (!rows.is_empty() && request.offset.saturating_add(rows.len() as u64) > row_count)
    {
        return Err(Failure::InvalidResponse);
    }
    let mut keys = BTreeSet::new();
    for row in rows {
        if row.dimensions.len() != request.dimensions.len()
            || row.metrics.len() != request.metrics.len()
            || !keys.insert(&row.dimensions)
            || row
                .metrics
                .iter()
                .any(|value| !value.parse::<f64>().is_ok_and(f64::is_finite))
            || request
                .dimensions
                .iter()
                .zip(&row.dimensions)
                .any(|(dimension, value)| {
                    dimension.0 == "date" && !date_in_range(value, "%Y%m%d", &request.dates)
                })
        {
            return Err(Failure::InvalidResponse);
        }
    }
    Ok(())
}

fn analytics(
    request: AnalyticsReportRequestV1,
    evidence: ProviderEvidenceV1,
    bytes: &[u8],
) -> Result<GoogleResult, Failure> {
    let wire: AnalyticsResponse = parse(bytes)?;
    if !wire
        .dimension_headers
        .iter()
        .map(|h| &h.name)
        .eq(request.dimensions.iter().map(|d| &d.0))
        || !wire
            .metric_headers
            .iter()
            .map(|h| &h.name)
            .eq(request.metrics.iter().map(|m| &m.0))
    {
        return Err(Failure::InvalidResponse);
    }
    let mut rows = Vec::new();
    for row in wire.rows {
        rows.push(AnalyticsRowV1 {
            dimensions: row
                .dimension_values
                .into_iter()
                .map(|cell| cell.value)
                .collect(),
            metrics: row
                .metric_values
                .into_iter()
                .map(|cell| cell.value)
                .collect(),
        });
    }
    validate_analytics_rows(&request, wire.row_count, &rows)?;
    let metadata = wire.metadata;
    let sampled = metadata
        .as_ref()
        .and_then(|value| value.sampling_metadatas.as_ref())
        .map(|samples| -> Result<bool, Failure> {
            let mut sampled = false;
            for sample in samples {
                let read = count(&sample.samples_read_count)?;
                let total = count(&sample.sampling_space_size)?;
                if read > total || total == 0 {
                    return Err(Failure::InvalidResponse);
                }
                sampled |= read < total;
            }
            Ok(sampled)
        })
        .transpose()?;
    Ok(GoogleResult::AnalyticsReport(
        AnalyticsReportObservationV1 {
            request,
            evidence,
            dimension_headers: wire
                .dimension_headers
                .into_iter()
                .map(|header| AnalyticsDimensionV1(header.name))
                .collect(),
            metric_headers: wire
                .metric_headers
                .into_iter()
                .map(|header| AnalyticsMetricHeaderV1 {
                    name: AnalyticsMetricV1(header.name),
                    metric_type: header.metric_type,
                })
                .collect(),
            rows,
            row_count: wire.row_count,
            subject_to_thresholding: metadata
                .as_ref()
                .and_then(|value| value.subject_to_thresholding),
            data_loss_from_other_row: metadata
                .as_ref()
                .and_then(|value| value.data_loss_from_other_row),
            sampled,
            currency_code: metadata
                .as_ref()
                .and_then(|value| value.currency_code.clone()),
            time_zone: metadata.and_then(|value| value.time_zone),
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageSpeedEnvelope {
    lighthouse_result: LighthouseResult,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LighthouseResult {
    requested_url: String,
    final_url: String,
    lighthouse_version: String,
    fetch_time: String,
    categories: BTreeMap<String, CategoryWire>,
    audits: BTreeMap<String, AuditWire>,
    runtime_error: Option<RuntimeError>,
}

#[derive(Deserialize)]
struct RuntimeError {
    code: String,
}

#[derive(Deserialize)]
struct CategoryWire {
    score: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuditWire {
    id: String,
    title: String,
    description: String,
    score: Option<f64>,
    score_display_mode: String,
    numeric_value: Option<f64>,
    numeric_unit: Option<String>,
}

fn same_url(a: &str, b: &str) -> bool {
    matches!((public_url(a), public_url(b)), (Ok(a), Ok(b)) if a == b)
}

fn pagespeed(
    request: PageSpeedRequestV1,
    evidence: ProviderEvidenceV1,
    bytes: &[u8],
) -> Result<GoogleResult, Failure> {
    let wire = parse::<PageSpeedEnvelope>(bytes)?.lighthouse_result;
    if wire
        .runtime_error
        .as_ref()
        .is_some_and(|error| error.code != "NO_ERROR")
    {
        return Err(Failure::ProviderRejected);
    }
    if !same_url(&wire.requested_url, &request.url)
        || public_url(&wire.final_url).is_err()
        || wire.lighthouse_version.is_empty()
        || chrono::DateTime::parse_from_rfc3339(&wire.fetch_time).is_err()
    {
        return Err(Failure::InvalidResponse);
    }
    let mut categories = Vec::new();
    for item in &request.categories {
        let value = wire
            .categories
            .get(category(*item))
            .ok_or(Failure::InvalidResponse)?;
        if !score(value.score) {
            return Err(Failure::InvalidResponse);
        }
        categories.push(LighthouseCategoryScoreV1 {
            category: *item,
            score: value.score,
        });
    }
    let mut audits = Vec::new();
    for (id, value) in wire.audits {
        if value.id != id
            || !score(value.score)
            || value
                .numeric_value
                .is_some_and(|number| !number.is_finite())
        {
            return Err(Failure::InvalidResponse);
        }
        audits.push(LighthouseAuditV1 {
            id,
            title: value.title,
            description: value.description,
            score: value.score,
            score_display_mode: value.score_display_mode,
            numeric_value: value.numeric_value,
            numeric_unit: value.numeric_unit,
        });
    }
    Ok(GoogleResult::PageSpeed(PageSpeedObservationV1 {
        request,
        evidence,
        final_url: wire.final_url,
        lighthouse_version: wire.lighthouse_version,
        fetch_time: wire.fetch_time,
        categories,
        audits,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CruxEnvelope {
    record: CruxRecord,
    url_normalization_details: Option<Normalization>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Normalization {
    original_url: String,
    normalized_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CruxRecord {
    key: CruxKey,
    collection_period: CollectionPeriod,
    metrics: BTreeMap<String, CruxWireMetric>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CruxKey {
    url: Option<String>,
    origin: Option<String>,
    form_factor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CollectionPeriod {
    first_date: CalendarDate,
    last_date: CalendarDate,
}

#[derive(Deserialize)]
struct CalendarDate {
    year: i32,
    month: u32,
    day: u32,
}

impl CalendarDate {
    fn format(self) -> Result<String, Failure> {
        NaiveDate::from_ymd_opt(self.year, self.month, self.day)
            .map(|date| date.format("%Y-%m-%d").to_string())
            .ok_or(Failure::InvalidResponse)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MetricNumber {
    Integer(u64),
    Decimal(String),
}

impl MetricNumber {
    fn exact(self) -> Result<String, Failure> {
        match self {
            Self::Integer(value) => Ok(value.to_string()),
            Self::Decimal(value)
                if value
                    .parse::<f64>()
                    .is_ok_and(|n| n.is_finite() && n >= 0.0) =>
            {
                Ok(value)
            }
            _ => Err(Failure::InvalidResponse),
        }
    }
}

#[derive(Deserialize)]
struct CruxWireMetric {
    #[serde(default)]
    histogram: Vec<HistogramBin>,
    percentiles: Option<Percentiles>,
}

#[derive(Deserialize)]
struct HistogramBin {
    start: MetricNumber,
    end: Option<MetricNumber>,
    density: f64,
}

#[derive(Deserialize)]
struct Percentiles {
    p75: Option<MetricNumber>,
}

fn crux(
    request: CruxRequestV1,
    evidence: ProviderEvidenceV1,
    bytes: &[u8],
) -> Result<GoogleResult, Failure> {
    let wire: CruxEnvelope = parse(bytes)?;
    let key = wire.record.key;
    if key.form_factor.as_deref() != request.form_factor.map(form_factor) {
        return Err(Failure::InvalidResponse);
    }
    let observed_target = match (&request.target, key.url, key.origin) {
        (CruxTargetV1::Url { url }, Some(observed), None) => {
            if !same_url(url, &observed)
                && !wire
                    .url_normalization_details
                    .as_ref()
                    .is_some_and(|details| {
                        same_url(url, &details.original_url)
                            && same_url(&observed, &details.normalized_url)
                    })
            {
                return Err(Failure::InvalidResponse);
            }
            CruxTargetV1::Url { url: observed }
        }
        (CruxTargetV1::Origin { origin }, None, Some(observed)) if same_url(origin, &observed) => {
            CruxTargetV1::Origin { origin: observed }
        }
        _ => return Err(Failure::InvalidResponse),
    };
    let collection_period = DateRangeV1 {
        start_date: wire.record.collection_period.first_date.format()?,
        end_date: wire.record.collection_period.last_date.format()?,
    };
    collection_period
        .validate()
        .map_err(|_| Failure::InvalidResponse)?;
    let mut metrics = Vec::new();
    let mut returned = wire.record.metrics;
    for metric in &request.metrics {
        let Some(value) = returned.remove(crux_metric(*metric)) else {
            // Absence is visible from requested vs returned metrics.
            continue;
        };
        let mut histogram = Vec::new();
        for bin in value.histogram {
            if !score(Some(bin.density)) {
                return Err(Failure::InvalidResponse);
            }
            histogram.push(CruxHistogramBinV1 {
                start: bin.start.exact()?,
                end: bin.end.map(MetricNumber::exact).transpose()?,
                density: bin.density,
            });
        }
        let p75 = value
            .percentiles
            .and_then(|p| p.p75)
            .map(MetricNumber::exact)
            .transpose()?;
        metrics.push(CruxMetricObservationV1 {
            metric: *metric,
            p75,
            histogram,
        });
    }
    if !returned.is_empty() || metrics.is_empty() {
        return Err(Failure::InvalidResponse);
    }
    Ok(GoogleResult::Crux(CruxObservationV1 {
        request,
        evidence,
        observed_target,
        collection_period,
        metrics,
    }))
}

/// Inputs and response bytes must come from the actual admitted invocation.
/// No caller-supplied response hash. The eventual owner alone chooses the
/// source classification and observation timestamp.
pub fn decode_response(
    operation: &OperationRef,
    exact_input: &[u8],
    status: u16,
    raw_response: &[u8],
    observed_at: &str,
    source: ProviderSourceV1,
) -> Result<GoogleResult, Failure> {
    let command = GoogleCommand::decode(operation, exact_input)?;
    if !(200..300).contains(&status) {
        return Err(match status {
            401 | 403 => Failure::AdmissionDenied,
            429 => Failure::QuotaExceeded,
            404 if matches!(command, GoogleCommand::Crux(_)) => Failure::NoData,
            500..=599 => Failure::ProviderUnavailable,
            _ => Failure::ProviderRejected,
        });
    }
    if raw_response.len() > MAX_PROVIDER_RESPONSE_BYTES {
        return Err(Failure::ResponseTooLarge);
    }
    if !chrono::DateTime::parse_from_rfc3339(observed_at)
        .is_ok_and(|date| date.offset().local_minus_utc() == 0)
    {
        return Err(Failure::InvalidResponse);
    }
    let evidence = ProviderEvidenceV1 {
        input_hash: operation_protocol::owner_content_hash(exact_input),
        response_hash: operation_protocol::owner_content_hash(raw_response),
        observed_at_utc: observed_at.into(),
        http_status: status,
        source,
    };
    let result = match command {
        GoogleCommand::SearchPerformance(request) => performance(request, evidence, raw_response)?,
        GoogleCommand::InspectUrl(request) => inspection(request, evidence, raw_response)?,
        GoogleCommand::ListSitemaps(request) => sitemaps(request, evidence, raw_response)?,
        GoogleCommand::SubmitSitemap(request) => {
            if !raw_response.is_empty() {
                return Err(Failure::InvalidResponse);
            }
            GoogleResult::SubmitSitemap(SubmitSitemapReceiptV1 { request, evidence })
        }
        GoogleCommand::AnalyticsReport(request) => analytics(request, evidence, raw_response)?,
        GoogleCommand::PageSpeed(request) => pagespeed(request, evidence, raw_response)?,
        GoogleCommand::Crux(request) => crux(request, evidence, raw_response)?,
    };
    result.encode()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHEN: &str = "2026-12-07T00:00:00Z";

    fn decode_fixture(
        command: GoogleCommand,
        status: u16,
        bytes: &[u8],
    ) -> Result<GoogleResult, Failure> {
        let operation = command.contract().reference;
        let input = command.canonical_input().unwrap();
        let result = decode_response(
            &operation,
            &input,
            status,
            bytes,
            WHEN,
            ProviderSourceV1::FixtureOnly,
        )?;
        let encoded = result.encode()?;
        let reopened = GoogleResult::decode_observation(&operation, &input, &encoded)?;
        assert_eq!(reopened.encode()?, encoded);
        assert_eq!(reopened.evidence().source, ProviderSourceV1::FixtureOnly);
        Ok(result)
    }

    fn property() -> SearchPropertyV1 {
        SearchPropertyV1::Domain {
            domain: "example.org".into(),
        }
    }

    fn dates() -> DateRangeV1 {
        DateRangeV1 {
            start_date: "2026-10-01".into(),
            end_date: "2026-10-28".into(),
        }
    }

    #[test]
    fn stored_receipt_rejects_different_request_and_mismatched_evidence() {
        let command = GoogleCommand::SubmitSitemap(SubmitSitemapRequestV1 {
            property: property(),
            sitemap_url: "https://example.org/sitemap.xml".into(),
        });
        let operation = command.contract().reference;
        let input = command.canonical_input().unwrap();
        let result = decode_fixture(command, 204, b"").unwrap();
        let encoded = result.encode().unwrap();
        let changed = GoogleCommand::SubmitSitemap(SubmitSitemapRequestV1 {
            property: property(),
            sitemap_url: "https://example.org/other.xml".into(),
        })
        .canonical_input()
        .unwrap();
        assert!(matches!(
            GoogleResult::decode_observation(&operation, &changed, &encoded),
            Err(Failure::InvalidResponse)
        ));
        let GoogleResult::SubmitSitemap(mut receipt) = result else {
            panic!("wrong result");
        };
        receipt.evidence.input_hash = "0".repeat(64);
        let invalid = serde_json::to_vec(&receipt).unwrap();
        assert!(matches!(
            GoogleResult::decode_observation(&operation, &input, &invalid),
            Err(Failure::InvalidResponse)
        ));
        receipt.evidence.input_hash = operation_protocol::owner_content_hash(&input);
        receipt.evidence.http_status = 403;
        let invalid = serde_json::to_vec(&receipt).unwrap();
        assert!(matches!(
            GoogleResult::decode_observation(&operation, &input, &invalid),
            Err(Failure::InvalidResponse)
        ));
    }

    #[test]
    fn request_dto_cannot_accept_credentials_or_arbitrary_endpoint() {
        let input = r#"{"property":{"kind":"domain","domain":"example.org"},"sitemap_url":"https://example.org/sitemap.xml","access_token":"forged"}"#;
        assert!(serde_json::from_str::<SubmitSitemapRequestV1>(input).is_err());
        let input = r#"{"url":"https://example.org/","strategy":"mobile","categories":["performance"],"locale":null,"endpoint":"https://evil.test"}"#;
        assert!(serde_json::from_str::<PageSpeedRequestV1>(input).is_err());
    }

    #[test]
    fn search_performance_request_and_receipt_match_known_page_metrics() {
        let request = SearchPerformanceRequestV1 {
            property: property(),
            dates: dates(),
            search_type: SearchTypeV1::Web,
            dimensions: vec![SearchDimensionV1::Date, SearchDimensionV1::Page],
            filters: vec![],
            aggregation: SearchAggregationV1::ByPage,
            data_state: SearchDataStateV1::Final,
            start_row: 0,
            row_limit: 10,
        };
        let command = GoogleCommand::SearchPerformance(request.clone());
        let prepared = command.prepare().unwrap();
        assert_eq!(prepared.method(), crate::wire::HttpMethod::Post);
        assert_eq!(
            prepared.endpoint().as_str(),
            "https://www.googleapis.com/webmasters/v3/sites/sc-domain:example.org/searchAnalytics/query"
        );
        let body: serde_json::Value = serde_json::from_slice(prepared.body().unwrap()).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "startDate": "2026-10-01", "endDate": "2026-10-28", "type": "web",
                "dimensions": ["date", "page"], "dimensionFilterGroups": [],
                "aggregationType": "byPage", "dataState": "final", "startRow": 0, "rowLimit": 10
            })
        );
        let raw = br#"{
            "responseAggregationType":"byPage",
            "rows":[
                {"keys":["2026-10-01","https://example.org/cities"],"clicks":2,"impressions":10,"ctr":0.2,"position":3.5},
                {"keys":["2026-10-28","https://example.org/cities"],"clicks":0,"impressions":4,"ctr":0,"position":12}
            ]
        }"#;
        let result = decode_fixture(command.clone(), 200, raw).unwrap();
        let GoogleResult::SearchPerformance(value) = result else {
            panic!("wrong result");
        };
        assert_eq!(value.request, request);
        assert_eq!(value.aggregation, SearchAggregationV1::ByPage);
        assert_eq!(
            value.rows,
            vec![
                SearchPerformanceRowV1 {
                    keys: vec!["2026-10-01".into(), "https://example.org/cities".into()],
                    clicks: 2.0,
                    impressions: 10.0,
                    ctr: 0.2,
                    position: 3.5,
                },
                SearchPerformanceRowV1 {
                    keys: vec!["2026-10-28".into(), "https://example.org/cities".into()],
                    clicks: 0.0,
                    impressions: 4.0,
                    ctr: 0.0,
                    position: 12.0,
                },
            ]
        );
        assert_eq!(value.evidence.source, ProviderSourceV1::FixtureOnly);
        assert_eq!(
            value.evidence.response_hash,
            operation_protocol::owner_content_hash(raw)
        );
        let invalid = br#"{"responseAggregationType":"byPage","rows":[{"keys":["2026-10-01","https://example.org/cities"],"clicks":11,"impressions":10,"ctr":1,"position":1}]}"#;
        assert!(matches!(
            decode_fixture(command, 200, invalid),
            Err(Failure::InvalidResponse)
        ));
    }

    #[test]
    fn search_performance_preserves_incomplete_periods_across_wire_formats() {
        let request = SearchPerformanceRequestV1 {
            property: property(),
            dates: dates(),
            search_type: SearchTypeV1::Web,
            dimensions: vec![SearchDimensionV1::Date],
            filters: vec![],
            aggregation: SearchAggregationV1::ByProperty,
            data_state: SearchDataStateV1::All,
            start_row: 0,
            row_limit: 10,
        };
        let day = "2026-10-28";
        let hour = "2026-10-28T10:00:00-07:00";
        for (aggregation, field, value, hourly) in [
            ("byProperty", "firstIncompleteDate", day, false),
            ("BY_PROPERTY", "firstIncompleteHour", hour, true),
            ("byProperty", "first_incomplete_date", day, false),
            ("byProperty", "first_incomplete_hour", hour, true),
        ] {
            let mut query = request.clone();
            if hourly {
                query.dimensions = vec![SearchDimensionV1::Hour];
                query.data_state = SearchDataStateV1::HourlyAll;
            }
            let raw = serde_json::json!({
                "responseAggregationType": aggregation,
                "metadata": { (field): value },
            });
            let GoogleResult::SearchPerformance(result) = decode_fixture(
                GoogleCommand::SearchPerformance(query),
                200,
                &serde_json::to_vec(&raw).unwrap(),
            )
            .unwrap() else {
                panic!("unexpected report")
            };
            assert_eq!(
                result.first_incomplete_date.as_deref(),
                (!hourly).then_some(day)
            );
            assert_eq!(
                result.first_incomplete_hour.as_deref(),
                hourly.then_some(hour)
            );
        }
        let ambiguous = br#"{"responseAggregationType":"byProperty","metadata":{"firstIncompleteDate":"2026-10-27","first_incomplete_date":"2026-10-28"}}"#;
        assert!(matches!(
            decode_fixture(GoogleCommand::SearchPerformance(request), 200, ambiguous),
            Err(Failure::InvalidResponse)
        ));
    }

    #[test]
    fn search_performance_rejects_foreign_pages_and_out_of_period_dates() {
        let command = GoogleCommand::SearchPerformance(SearchPerformanceRequestV1 {
            property: property(),
            dates: dates(),
            search_type: SearchTypeV1::Web,
            dimensions: vec![SearchDimensionV1::Date, SearchDimensionV1::Page],
            filters: vec![],
            aggregation: SearchAggregationV1::ByPage,
            data_state: SearchDataStateV1::Final,
            start_row: 0,
            row_limit: 10,
        });
        let raw = br#"{"responseAggregationType":"byPage","rows":[{"keys":["2026-10-28","https://www.example.org/page"],"clicks":2,"impressions":10,"ctr":0.2,"position":3.5}]}"#;
        let result = decode_fixture(command.clone(), 200, raw).unwrap();
        let GoogleResult::SearchPerformance(mut value) = result else {
            panic!("wrong result");
        };
        let operation = command.contract().reference;
        let input = command.canonical_input().unwrap();
        for bad_date in ["2026-09-30", "2026-10-29", "2026-10-1"] {
            value.rows[0].keys[0] = bad_date.into();
            let payload = serde_json::to_vec(&value).unwrap();
            assert!(matches!(
                GoogleResult::decode_observation(&operation, &input, &payload),
                Err(Failure::InvalidResponse)
            ));
        }
        value.rows[0].keys[0] = "2026-10-28".into();
        value.rows[0].keys[1] = "https://example.org.other.test/page".into();
        let payload = serde_json::to_vec(&value).unwrap();
        assert!(matches!(
            GoogleResult::decode_observation(&operation, &input, &payload),
            Err(Failure::InvalidResponse)
        ));
        let invalid = br#"{"responseAggregationType":"byPage","rows":[{"keys":["2026-10-28","https://other.test/page"],"clicks":2,"impressions":10,"ctr":0.2,"position":3.5}]}"#;
        assert!(matches!(
            decode_fixture(command.clone(), 200, invalid),
            Err(Failure::InvalidResponse)
        ));
        let empty = br#"{"responseAggregationType":"byPage"}"#;
        let GoogleResult::SearchPerformance(value) = decode_fixture(command, 200, empty).unwrap()
        else {
            panic!("wrong result");
        };
        assert!(value.rows.is_empty());
    }

    #[test]
    fn url_inspection_preserves_missing_subreports_and_rejects_empty_result() {
        let command = GoogleCommand::InspectUrl(InspectUrlRequestV1 {
            property: property(),
            inspection_url: "https://example.org/page".into(),
            language_code: None,
        });
        let raw = br#"{"inspectionResult":{"indexStatusResult":{"verdict":"PASS","coverageState":"Submitted and indexed","googleCanonical":"https://example.org/page"}}}"#;
        let result = decode_fixture(command.clone(), 200, raw).unwrap();
        let GoogleResult::InspectUrl(value) = result else {
            panic!("wrong result");
        };
        assert_eq!(value.index_status.unwrap().verdict.as_deref(), Some("PASS"));
        assert!(value.mobile_usability.is_none());
        assert!(value.rich_results.is_none());
        assert!(matches!(
            decode_fixture(command, 200, br#"{"inspectionResult":{}}"#),
            Err(Failure::InvalidResponse)
        ));
    }

    #[test]
    fn sitemap_list_preserves_provider_counts_and_rejects_invalid_count() {
        let command = GoogleCommand::ListSitemaps(ListSitemapsRequestV1 {
            property: property(),
            sitemap_index: None,
        });
        let raw = br#"{"sitemap":[{"path":"https://example.org/sitemap.xml","isPending":false,"isSitemapsIndex":false,"errors":"0","warnings":"2","contents":[{"type":"web","submitted":"9007199254740993"}]}]}"#;
        let result = decode_fixture(command.clone(), 200, raw).unwrap();
        let GoogleResult::ListSitemaps(value) = result else {
            panic!("wrong result");
        };
        assert_eq!(value.sitemaps[0].warnings, 2);
        assert_eq!(
            value.sitemaps[0].contents[0].submitted,
            Some(9_007_199_254_740_993)
        );
        assert_eq!(value.sitemaps[0].contents[0].indexed, None);
        let invalid = br#"{"sitemap":[{"path":"https://example.org/sitemap.xml","isPending":false,"isSitemapsIndex":false,"errors":"-1","warnings":"0"}]}"#;
        assert!(matches!(
            decode_fixture(command, 200, invalid),
            Err(Failure::InvalidResponse)
        ));
    }

    #[test]
    fn analytics_preserves_decimal_precision_and_requires_matching_headers() {
        let command = GoogleCommand::AnalyticsReport(AnalyticsReportRequestV1 {
            property_id: "123".into(),
            dates: dates(),
            dimensions: vec![AnalyticsDimensionV1("date".into())],
            metrics: vec![AnalyticsMetricV1("totalRevenue".into())],
            offset: 0,
            limit: 10,
        });
        let raw = br#"{"dimensionHeaders":[{"name":"date"}],"metricHeaders":[{"name":"totalRevenue","type":"TYPE_CURRENCY"}],"rows":[{"dimensionValues":[{"value":"20261001"}],"metricValues":[{"value":"123.4500"}]}],"rowCount":1,"metadata":{"subjectToThresholding":true,"samplingMetadatas":[{"samplesReadCount":"10","samplingSpaceSize":"20"}]}}"#;
        let result = decode_fixture(command.clone(), 200, raw).unwrap();
        let GoogleResult::AnalyticsReport(value) = result else {
            panic!("wrong result");
        };
        assert_eq!(value.rows[0].metrics, vec!["123.4500".to_owned()]);
        assert_eq!(value.subject_to_thresholding, Some(true));
        assert_eq!(value.sampled, Some(true));
        let invalid = br#"{"dimensionHeaders":[{"name":"country"}],"metricHeaders":[{"name":"totalRevenue","type":"TYPE_CURRENCY"}],"rowCount":0}"#;
        assert!(matches!(
            decode_fixture(command, 200, invalid),
            Err(Failure::InvalidResponse)
        ));
    }

    #[test]
    fn analytics_rejects_duplicate_dimensions_and_out_of_period_dates() {
        let command = GoogleCommand::AnalyticsReport(AnalyticsReportRequestV1 {
            property_id: "123".into(),
            dates: dates(),
            dimensions: vec![AnalyticsDimensionV1("date".into())],
            metrics: vec![AnalyticsMetricV1("sessions".into())],
            offset: 0,
            limit: 10,
        });
        let raw = br#"{"dimensionHeaders":[{"name":"date"}],"metricHeaders":[{"name":"sessions","type":"TYPE_INTEGER"}],"rows":[{"dimensionValues":[{"value":"20261001"}],"metricValues":[{"value":"0"}]}],"rowCount":1}"#;
        let result = decode_fixture(command.clone(), 200, raw).unwrap();
        let GoogleResult::AnalyticsReport(mut value) = result else {
            panic!("wrong result");
        };
        assert_eq!(value.rows[0].metrics, vec!["0".to_owned()]);
        let operation = command.contract().reference;
        let input = command.canonical_input().unwrap();
        value.rows.push(value.rows[0].clone());
        value.row_count = 2;
        let payload = serde_json::to_vec(&value).unwrap();
        assert!(matches!(
            GoogleResult::decode_observation(&operation, &input, &payload),
            Err(Failure::InvalidResponse)
        ));
        let invalid = br#"{"dimensionHeaders":[{"name":"date"}],"metricHeaders":[{"name":"sessions","type":"TYPE_INTEGER"}],"rows":[{"dimensionValues":[{"value":"20261029"}],"metricValues":[{"value":"5"}]}],"rowCount":1}"#;
        assert!(matches!(
            decode_fixture(command, 200, invalid),
            Err(Failure::InvalidResponse)
        ));
    }

    #[test]
    fn pagespeed_preserves_unmeasured_score_and_rejects_wrong_request_identity() {
        let command = GoogleCommand::PageSpeed(PageSpeedRequestV1 {
            url: "https://example.org/".into(),
            strategy: PageSpeedStrategyV1::Mobile,
            categories: BTreeSet::from([LighthouseCategoryV1::Performance]),
            locale: None,
        });
        let raw = br#"{"lighthouseResult":{"requestedUrl":"https://example.org/","finalUrl":"https://example.org/","lighthouseVersion":"13.0.0","fetchTime":"2026-12-07T00:00:00Z","categories":{"performance":{"score":0.85}},"audits":{"test":{"id":"test","title":"Test","description":"No measurement","score":null,"scoreDisplayMode":"notApplicable"}}}}"#;
        let result = decode_fixture(command.clone(), 200, raw).unwrap();
        let GoogleResult::PageSpeed(value) = result else {
            panic!("wrong result");
        };
        assert_eq!(value.categories[0].score, Some(0.85));
        assert_eq!(value.audits[0].score, None);
        assert_eq!(value.audits[0].numeric_value, None);
        let invalid = br#"{"lighthouseResult":{"requestedUrl":"https://other.example/","finalUrl":"https://example.org/","lighthouseVersion":"13.0.0","fetchTime":"2026-12-07T00:00:00Z","categories":{"performance":{"score":0.85}},"audits":{}}}"#;
        assert!(matches!(
            decode_fixture(command, 200, invalid),
            Err(Failure::InvalidResponse)
        ));
    }

    #[test]
    fn empty_successful_sitemap_put_is_not_an_indexing_observation() {
        let command = GoogleCommand::SubmitSitemap(SubmitSitemapRequestV1 {
            property: SearchPropertyV1::Domain {
                domain: "example.org".into(),
            },
            sitemap_url: "https://example.org/sitemap.xml".into(),
        });
        let result = decode_fixture(command.clone(), 204, b"").unwrap();
        let GoogleResult::SubmitSitemap(receipt) = result else {
            panic!("wrong result");
        };
        assert_eq!(receipt.evidence.http_status, 204);
        assert!(matches!(
            decode_fixture(command.clone(), 200, b"{}"),
            Err(Failure::InvalidResponse)
        ));
        assert!(matches!(
            decode_fixture(command, 429, b"{}"),
            Err(Failure::QuotaExceeded)
        ));
    }

    #[test]
    fn crux_no_data_is_not_zero_and_precision_is_retained() {
        let command = GoogleCommand::Crux(CruxRequestV1 {
            target: CruxTargetV1::Origin {
                origin: "https://example.org".into(),
            },
            form_factor: None,
            metrics: BTreeSet::from([CruxMetricV1::CumulativeLayoutShift]),
        });
        let raw = br#"{"record":{"key":{"origin":"https://example.org"},"collectionPeriod":{"firstDate":{"year":2026,"month":10,"day":1},"lastDate":{"year":2026,"month":10,"day":28}},"metrics":{"cumulative_layout_shift":{"percentiles":{"p75":"0.0420"},"histogram":[{"start":"0.00","end":"0.10","density":0.9},{"start":"0.10","density":0.1}]}}}}"#;
        let result = decode_fixture(command.clone(), 200, raw).unwrap();
        let GoogleResult::Crux(value) = result else {
            panic!("wrong result");
        };
        assert_eq!(value.metrics[0].p75.as_deref(), Some("0.0420"));
        assert_eq!(value.evidence.source, ProviderSourceV1::FixtureOnly);
        assert!(matches!(
            decode_fixture(command, 404, b"{}"),
            Err(Failure::NoData)
        ));
    }
}
