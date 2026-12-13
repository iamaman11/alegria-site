//! Projection of provider-reported aggregate totals. Grouped, incomplete,
//! paginated or undefined measurements never become inferred zeroes.
use super::{
    decode, google_measurement, google_time, projection_contract, MonitoringProjectionSourceIdentityV1,
};
use google_contracts::{
    AnalyticsReportObservationV1, AnalyticsReportV1, GoogleInputV1, SearchAggregationV1,
    SearchDataStateV1, SearchPerformanceObservationV1, SearchPerformanceV1, SearchTypeV1,
};
use operation_protocol::{owner_content_hash, Operation, OperationContract};
use planning_contracts::monitoring::{
    calendar_period_days, MonitoringAnalyticsCoverageV1, MonitoringFailureV1 as Failure,
    MonitoringMetricV1, MonitoringPersistRequestV1, MonitoringProviderSourceV1,
    MonitoringReportPeriodV1, MonitoringSeriesIdentityV1, ObservationScopeV1,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const MAX_EXACT_INTEGER: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SearchConsoleProjectionMetricV1 {
    Clicks,
    Impressions,
    CtrRatio,
    Position,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchConsoleProjectionSelectionV1 {
    pub scope: ObservationScopeV1,
    pub metric: SearchConsoleProjectionMetricV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchConsoleProjectionInputV1 {
    pub selection: SearchConsoleProjectionSelectionV1,
    pub observation: SearchPerformanceObservationV1,
}

pub struct ProjectSearchConsole;

impl Operation for ProjectSearchConsole {
    type Input = SearchConsoleProjectionInputV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        projection_contract(
            "monitoring.projection.search_console",
            "monitoring.projection.search_console_selection",
            SearchPerformanceV1::contract(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnalyticsProjectionMetricV1 {
    Sessions,
    Users,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsProjectionSelectionV1 {
    pub scope: ObservationScopeV1,
    pub metric: AnalyticsProjectionMetricV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsProjectionInputV1 {
    pub selection: AnalyticsProjectionSelectionV1,
    pub observation: AnalyticsReportObservationV1,
}

pub struct ProjectAnalytics;

impl Operation for ProjectAnalytics {
    type Input = AnalyticsProjectionInputV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        projection_contract(
            "monitoring.projection.analytics",
            "monitoring.projection.analytics_selection",
            AnalyticsReportV1::contract(),
        )
    }
}

fn report_period(
    dates: &google_contracts::DateRangeV1,
) -> Result<(MonitoringReportPeriodV1, i64), Failure> {
    let days = calendar_period_days(&dates.start_date, &dates.end_date)
        .ok_or(Failure::EvidenceInvalid)?;
    Ok((
        MonitoringReportPeriodV1 {
            start_date: dates.start_date.clone(),
            end_date: dates.end_date.clone(),
        },
        days,
    ))
}

fn exact_count(value: f64) -> bool {
    (0.0..=MAX_EXACT_INTEGER).contains(&value) && value.fract() == 0.0
}

pub fn project_search_console(
    selection: &SearchConsoleProjectionSelectionV1,
    source: &MonitoringProjectionSourceIdentityV1,
    bytes: &[u8],
) -> Result<MonitoringPersistRequestV1, Failure> {
    let obs: SearchPerformanceObservationV1 = decode(bytes)?;
    obs.request.validate().map_err(|_| Failure::EvidenceInvalid)?;
    let observed = google_time(&obs.evidence, source)?;
    let (period, days) = report_period(&obs.request.dates)?;
    if !obs.request.dimensions.is_empty()
        || !obs.request.filters.is_empty()
        || obs.request.data_state != SearchDataStateV1::Final
        || obs.request.start_row != 0
        || obs.first_incomplete_date.is_some()
        || obs.first_incomplete_hour.is_some()
        || (obs.request.aggregation != SearchAggregationV1::Auto
            && obs.request.aggregation != obs.aggregation)
    {
        return Err(Failure::EvidenceInvalid);
    }
    let aggregation = match obs.aggregation {
        SearchAggregationV1::ByProperty => "by_property",
        SearchAggregationV1::ByPage => "by_page",
        _ => return Err(Failure::EvidenceInvalid),
    };
    let kind = match obs.request.search_type {
        SearchTypeV1::Web => "web",
        SearchTypeV1::Image => "image",
        SearchTypeV1::Video => "video",
        SearchTypeV1::News => "news",
        SearchTypeV1::Discover => "discover",
        SearchTypeV1::GoogleNews => "google_news",
    };
    let [row] = obs.rows.as_slice() else {
        return Err(Failure::EvidenceInvalid);
    };
    if !row.keys.is_empty()
        || !exact_count(row.clicks)
        || !exact_count(row.impressions)
        || row.clicks > row.impressions
    {
        return Err(Failure::EvidenceInvalid);
    }
    let (metric, value) = match selection.metric {
        SearchConsoleProjectionMetricV1::Clicks => {
            (MonitoringMetricV1::SearchConsoleClicks, row.clicks)
        }
        SearchConsoleProjectionMetricV1::Impressions => {
            (MonitoringMetricV1::SearchConsoleImpressions, row.impressions)
        }
        SearchConsoleProjectionMetricV1::CtrRatio
            if row.impressions > 0.0 && (0.0..=1.0).contains(&row.ctr) =>
        {
            (MonitoringMetricV1::SearchConsoleCtrRatio, row.ctr)
        }
        SearchConsoleProjectionMetricV1::Position
            if row.impressions > 0.0 && row.position.is_finite() && row.position >= 1.0 =>
        {
            (MonitoringMetricV1::SearchConsolePosition, row.position)
        }
        _ => return Err(Failure::EvidenceInvalid),
    };
    google_measurement(
        &selection.scope,
        MonitoringSeriesIdentityV1 {
            subject: obs
                .request
                .property
                .provider_id()
                .map_err(|_| Failure::EvidenceInvalid)?,
            segment: format!("gsc:total:{kind}:{aggregation}:days={days}"),
            metric,
        },
        observed.timestamp(),
        value,
        MonitoringProviderSourceV1::GoogleSearchConsole {
            run_id: source.run_id.clone(),
            dispatch_key: source.dispatch_key.clone(),
            output_hash: owner_content_hash(bytes),
            period,
        },
    )
}

fn coverage_label(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "true",
        Some(false) => "false",
        None => "unknown",
    }
}

pub fn project_analytics(
    selection: &AnalyticsProjectionSelectionV1,
    source: &MonitoringProjectionSourceIdentityV1,
    bytes: &[u8],
) -> Result<MonitoringPersistRequestV1, Failure> {
    let obs: AnalyticsReportObservationV1 = decode(bytes)?;
    obs.request.validate().map_err(|_| Failure::EvidenceInvalid)?;
    let observed = google_time(&obs.evidence, source)?;
    let (period, days) = report_period(&obs.request.dates)?;
    let zone = obs.time_zone.as_deref().ok_or(Failure::EvidenceInvalid)?;
    if !obs.request.dimensions.is_empty()
        || !obs.dimension_headers.is_empty()
        || obs.request.offset != 0
        || obs.row_count != 1
        || zone.is_empty()
        || zone.len() > 128
        || !zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
        || obs.metric_headers.len() != obs.request.metrics.len()
        || !obs
            .metric_headers
            .iter()
            .zip(&obs.request.metrics)
            .all(|(header, metric)| &header.name == metric)
    {
        return Err(Failure::EvidenceInvalid);
    }
    let [row] = obs.rows.as_slice() else {
        return Err(Failure::EvidenceInvalid);
    };
    if !row.dimensions.is_empty() || row.metrics.len() != obs.metric_headers.len() {
        return Err(Failure::EvidenceInvalid);
    }
    let (name, metric) = match selection.metric {
        AnalyticsProjectionMetricV1::Sessions => ("sessions", MonitoringMetricV1::AnalyticsSessions),
        AnalyticsProjectionMetricV1::Users => ("totalUsers", MonitoringMetricV1::AnalyticsUsers),
    };
    let mut headers = obs
        .metric_headers
        .iter()
        .enumerate()
        .filter(|(_, header)| header.name.0 == name);
    let (index, header) = headers.next().ok_or(Failure::EvidenceInvalid)?;
    let raw = &row.metrics[index];
    if headers.next().is_some()
        || header.metric_type != "TYPE_INTEGER"
        || raw.is_empty()
        || raw.len() > 16
        || (raw.len() > 1 && raw.starts_with('0'))
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(Failure::EvidenceInvalid);
    }
    let value: u64 = raw.parse().map_err(|_| Failure::EvidenceInvalid)?;
    if value > MAX_EXACT_INTEGER as u64 {
        return Err(Failure::EvidenceInvalid);
    }
    let coverage = MonitoringAnalyticsCoverageV1 {
        time_zone: zone.to_owned(),
        sampled: obs.sampled,
        subject_to_thresholding: obs.subject_to_thresholding,
        data_loss_from_other_row: obs.data_loss_from_other_row,
    };
    let segment = format!(
        "ga4:total:{zone}:days={days}:sampled={}:thresholded={}:other={}",
        coverage_label(coverage.sampled),
        coverage_label(coverage.subject_to_thresholding),
        coverage_label(coverage.data_loss_from_other_row)
    );
    // The existing PG owner additionally verifies the IANA reporting zone
    // and exact source receipt. This conversion creates no provider authority.
    google_measurement(
        &selection.scope,
        MonitoringSeriesIdentityV1 {
            subject: format!("ga4:{}", obs.request.property_id),
            segment,
            metric,
        },
        observed.timestamp(),
        value as f64,
        MonitoringProviderSourceV1::GoogleAnalytics {
            run_id: source.run_id.clone(),
            dispatch_key: source.dispatch_key.clone(),
            output_hash: owner_content_hash(bytes),
            period,
            coverage,
        },
    )
}
