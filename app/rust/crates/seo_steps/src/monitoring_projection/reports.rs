//! Projection of provider-reported aggregate totals. Grouped, incomplete,
//! paginated or undefined measurements never become inferred zeroes.
use super::{
    decode, google_measurement, google_time, projection_contract,
    MonitoringProjectionSourceIdentityV1,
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

/// Use a final Search Console report from this run with no dimensions
/// or filters and start_row 0. The report must have one total row,
/// no incomplete period and by_property or by_page aggregation.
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

/// Use a GA4 report from this run with no dimensions and offset 0.
/// Request sessions for the sessions metric or totalUsers for users.
/// The report must include its time zone and exactly one total row.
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
    let days =
        calendar_period_days(&dates.start_date, &dates.end_date).ok_or(Failure::EvidenceInvalid)?;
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
    obs.request
        .validate()
        .map_err(|_| Failure::EvidenceInvalid)?;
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
        SearchConsoleProjectionMetricV1::Impressions => (
            MonitoringMetricV1::SearchConsoleImpressions,
            row.impressions,
        ),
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
    obs.request
        .validate()
        .map_err(|_| Failure::EvidenceInvalid)?;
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
        AnalyticsProjectionMetricV1::Sessions => {
            ("sessions", MonitoringMetricV1::AnalyticsSessions)
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use google_contracts::{
        AnalyticsMetricHeaderV1, AnalyticsMetricV1, AnalyticsReportRequestV1, AnalyticsRowV1,
        DateRangeV1, ProviderEvidenceV1, ProviderSourceV1, SearchDimensionV1,
        SearchPerformanceRequestV1, SearchPerformanceRowV1, SearchPropertyV1,
    };

    fn source() -> MonitoringProjectionSourceIdentityV1 {
        MonitoringProjectionSourceIdentityV1 {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
        }
    }

    fn scope() -> ObservationScopeV1 {
        ObservationScopeV1 {
            tenant_id: "tenant-a".into(),
            context_key: "site-a".into(),
        }
    }

    fn dates() -> DateRangeV1 {
        DateRangeV1 {
            start_date: "2026-11-01".into(),
            end_date: "2026-11-30".into(),
        }
    }

    fn evidence() -> ProviderEvidenceV1 {
        ProviderEvidenceV1 {
            input_hash: "b".repeat(64),
            response_hash: "c".repeat(64),
            observed_at_utc: "2026-12-13T10:00:00Z".into(),
            http_status: 200,
            source: ProviderSourceV1::GoogleResponse,
        }
    }

    #[test]
    fn search_console_preserves_report_totals_and_period() {
        let mut obs = SearchPerformanceObservationV1 {
            request: SearchPerformanceRequestV1 {
                property: SearchPropertyV1::Domain {
                    domain: "example.org".into(),
                },
                dates: dates(),
                search_type: SearchTypeV1::Web,
                dimensions: vec![],
                filters: vec![],
                aggregation: SearchAggregationV1::Auto,
                data_state: SearchDataStateV1::Final,
                start_row: 0,
                row_limit: 10,
            },
            evidence: evidence(),
            aggregation: SearchAggregationV1::ByProperty,
            first_incomplete_date: None,
            first_incomplete_hour: None,
            rows: vec![SearchPerformanceRowV1 {
                keys: vec![],
                clicks: 20.0,
                impressions: 100.0,
                ctr: 0.2,
                position: 5.5,
            }],
        };
        let source = source();
        let bytes = serde_json::to_vec(&obs).unwrap();
        for (metric, expected) in [
            (SearchConsoleProjectionMetricV1::Clicks, 20.0),
            (SearchConsoleProjectionMetricV1::Impressions, 100.0),
            (SearchConsoleProjectionMetricV1::CtrRatio, 0.2),
            (SearchConsoleProjectionMetricV1::Position, 5.5),
        ] {
            let selection = SearchConsoleProjectionSelectionV1 {
                scope: scope(),
                metric,
            };
            let output = project_search_console(&selection, &source, &bytes).unwrap();
            super::super::tests::assert_fixture_dispatch(
                ProjectSearchConsole::contract(),
                SearchPerformanceV1::contract(),
                &selection,
                &source,
                &bytes,
                &output,
            );
            assert_eq!(output.identity.subject, "sc-domain:example.org");
            assert_eq!(output.identity.segment, "gsc:total:web:by_property:days=30");
            assert_eq!(output.measurements[0].sample.value, expected);
            assert_eq!(
                output.measurements[0].provider_source,
                Some(MonitoringProviderSourceV1::GoogleSearchConsole {
                    run_id: source.run_id.clone(),
                    dispatch_key: source.dispatch_key.clone(),
                    output_hash: owner_content_hash(&bytes),
                    period: MonitoringReportPeriodV1 {
                        start_date: "2026-11-01".into(),
                        end_date: "2026-11-30".into(),
                    },
                })
            );
        }
        let mut selection = SearchConsoleProjectionSelectionV1 {
            scope: scope(),
            metric: SearchConsoleProjectionMetricV1::Clicks,
        };
        obs.rows[0].clicks = 0.0;
        obs.rows[0].impressions = 0.0;
        let zero = serde_json::to_vec(&obs).unwrap();
        assert_eq!(
            project_search_console(&selection, &source, &zero)
                .unwrap()
                .measurements[0]
                .sample
                .value,
            0.0
        );
        selection.metric = SearchConsoleProjectionMetricV1::CtrRatio;
        assert!(project_search_console(&selection, &source, &zero).is_err());
        selection.metric = SearchConsoleProjectionMetricV1::Position;
        assert!(project_search_console(&selection, &source, &zero).is_err());
        selection.metric = SearchConsoleProjectionMetricV1::Clicks;
        obs.rows.clear();
        let empty = serde_json::to_vec(&obs).unwrap();
        assert!(project_search_console(&selection, &source, &empty).is_err());
        obs.rows.push(SearchPerformanceRowV1 {
            keys: vec!["page".into()],
            clicks: 0.0,
            impressions: 1.0,
            ctr: 0.0,
            position: 1.0,
        });
        obs.request.dimensions.push(SearchDimensionV1::Page);
        let grouped = serde_json::to_vec(&obs).unwrap();
        assert!(project_search_console(&selection, &source, &grouped).is_err());
    }

    #[test]
    fn analytics_preserves_coverage_and_rejects_noncanonical_counts() {
        let metrics = vec![
            AnalyticsMetricV1("sessions".into()),
            AnalyticsMetricV1("totalUsers".into()),
        ];
        let mut obs = AnalyticsReportObservationV1 {
            request: AnalyticsReportRequestV1 {
                property_id: "123".into(),
                dates: dates(),
                dimensions: vec![],
                metrics: metrics.clone(),
                offset: 0,
                limit: 10,
            },
            evidence: evidence(),
            dimension_headers: vec![],
            metric_headers: metrics
                .into_iter()
                .map(|name| AnalyticsMetricHeaderV1 {
                    name,
                    metric_type: "TYPE_INTEGER".into(),
                })
                .collect(),
            rows: vec![AnalyticsRowV1 {
                dimensions: vec![],
                metrics: vec!["42".into(), "0".into()],
            }],
            row_count: 1,
            subject_to_thresholding: Some(false),
            data_loss_from_other_row: None,
            sampled: Some(true),
            currency_code: None,
            time_zone: Some("Europe/Warsaw".into()),
        };
        let source = source();
        let bytes = serde_json::to_vec(&obs).unwrap();
        for (metric, expected) in [
            (AnalyticsProjectionMetricV1::Sessions, 42.0),
            (AnalyticsProjectionMetricV1::Users, 0.0),
        ] {
            let selection = AnalyticsProjectionSelectionV1 {
                scope: scope(),
                metric,
            };
            let output = project_analytics(&selection, &source, &bytes).unwrap();
            super::super::tests::assert_fixture_dispatch(
                ProjectAnalytics::contract(),
                AnalyticsReportV1::contract(),
                &selection,
                &source,
                &bytes,
                &output,
            );
            assert_eq!(output.identity.subject, "ga4:123");
            assert_eq!(
                output.identity.segment,
                "ga4:total:Europe/Warsaw:days=30:sampled=true:thresholded=false:other=unknown"
            );
            assert_eq!(output.measurements[0].sample.value, expected);
            assert_eq!(
                output.measurements[0].provider_source,
                Some(MonitoringProviderSourceV1::GoogleAnalytics {
                    run_id: source.run_id.clone(),
                    dispatch_key: source.dispatch_key.clone(),
                    output_hash: owner_content_hash(&bytes),
                    period: MonitoringReportPeriodV1 {
                        start_date: "2026-11-01".into(),
                        end_date: "2026-11-30".into(),
                    },
                    coverage: MonitoringAnalyticsCoverageV1 {
                        time_zone: "Europe/Warsaw".into(),
                        sampled: Some(true),
                        subject_to_thresholding: Some(false),
                        data_loss_from_other_row: None,
                    },
                })
            );
        }
        let selection = AnalyticsProjectionSelectionV1 {
            scope: scope(),
            metric: AnalyticsProjectionMetricV1::Sessions,
        };
        for invalid in ["", "-1", "01", "1.5", "9007199254740992"] {
            obs.rows[0].metrics[0] = invalid.into();
            let bytes = serde_json::to_vec(&obs).unwrap();
            assert!(project_analytics(&selection, &source, &bytes).is_err());
        }
        obs.rows[0].metrics[0] = "42".into();
        obs.metric_headers.swap(0, 1);
        let swapped = serde_json::to_vec(&obs).unwrap();
        assert!(project_analytics(&selection, &source, &swapped).is_err());
        obs.metric_headers.swap(0, 1);
        obs.request.offset = 1;
        let paginated = serde_json::to_vec(&obs).unwrap();
        assert!(project_analytics(&selection, &source, &paginated).is_err());
    }
}
