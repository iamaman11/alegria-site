//! Deterministic comparison of explicitly provided monitoring time series.
//! No network, database, inferred samples, or claim of provider authenticity.
use std::{collections::BTreeMap, fmt};

use editorial_core::owner_pure_operations::pure_contract;
use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use planning_contracts::monitoring::{
    valid_observation_window, MonitoringEvidenceBasisV1, MonitoringObservationPageV1,
    MonitoringProviderSourceV1, MonitoringQueryRequestV1, QueryMonitoringObservationsV1,
};
pub use planning_contracts::monitoring::{
    MonitoringMetricV1, MonitoringSampleV1, MonitoringSeriesIdentityV1,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringSeriesWindowV1 {
    pub identity: MonitoringSeriesIdentityV1,
    /// Half-open UTC interval [start, end).
    pub start_utc_seconds: i64,
    pub end_utc_seconds: i64,
    pub samples: Vec<MonitoringSampleV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringSeriesCompareInputV1 {
    pub baseline: MonitoringSeriesWindowV1,
    pub current: MonitoringSeriesWindowV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MonitoringSeriesFailureV1 {
    InvalidIdentity,
    IncompatibleSeries,
    InvalidWindow,
    OverlappingWindows,
    NoSamples,
    InvalidSample,
    DuplicateOrUnorderedTimestamp,
    NumericResultUnavailable,
    InvalidPage,
    IncompletePage,
    IncompatibleScope,
    IncompatibleEvidence,
    IncompatibleReportPeriod,
}

impl operation_protocol::OwnerFailureSchema for MonitoringSeriesFailureV1 {
    const SCHEMA_ID: &'static str = "monitoring.series.compare_failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl fmt::Display for MonitoringSeriesFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "monitoring.series.compare: {self:?}")
    }
}

impl std::error::Error for MonitoringSeriesFailureV1 {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MonitoringComparisonBasisV1 {
    CallerSuppliedObservedSamples,
    /// A descriptive comparison of page samples; source authority is separate.
    ObservationPageSamples,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringWindowSummaryV1 {
    pub start_utc_seconds: i64,
    pub end_utc_seconds: i64,
    pub sample_count: usize,
    pub first_observed_at_utc_seconds: i64,
    pub last_observed_at_utc_seconds: i64,
    pub minimum: f64,
    pub maximum: f64,
    pub sample_mean: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringSeriesAssessmentV1 {
    pub identity: MonitoringSeriesIdentityV1,
    pub evidence_basis: MonitoringComparisonBasisV1,
    pub baseline: MonitoringWindowSummaryV1,
    pub current: MonitoringWindowSummaryV1,
    /// Descriptive sample-mean difference in the metric's native unit.
    pub absolute_change: f64,
    /// Undefined for a zero baseline. Not a percentage or a causal estimate.
    pub relative_change_ratio: Option<f64>,
}

type Failure = MonitoringSeriesFailureV1;

fn summarize(window: &MonitoringSeriesWindowV1) -> Result<MonitoringWindowSummaryV1, Failure> {
    if !valid_observation_window(window.start_utc_seconds, window.end_utc_seconds) {
        return Err(Failure::InvalidWindow);
    }
    let first = window.samples.first().ok_or(Failure::NoSamples)?;
    let mut previous = None;
    let mut mean = 0.0;
    let mut minimum = f64::INFINITY;
    let mut maximum = 0.0_f64;
    for (index, sample) in window.samples.iter().enumerate() {
        let timestamp = sample.observed_at_utc_seconds;
        if !(window.start_utc_seconds..window.end_utc_seconds).contains(&timestamp)
            || !sample.valid_for(window.identity.metric)
        {
            return Err(Failure::InvalidSample);
        }
        if previous.is_some_and(|last| last >= timestamp) {
            return Err(Failure::DuplicateOrUnorderedTimestamp);
        }
        previous = Some(timestamp);
        minimum = minimum.min(sample.value);
        maximum = maximum.max(sample.value);
        // Incremental mean avoids summing large finite measurements into infinity.
        mean += (sample.value - mean) / (index + 1) as f64;
    }
    if !mean.is_finite() {
        return Err(Failure::NumericResultUnavailable);
    }
    Ok(MonitoringWindowSummaryV1 {
        start_utc_seconds: window.start_utc_seconds,
        end_utc_seconds: window.end_utc_seconds,
        sample_count: window.samples.len(),
        first_observed_at_utc_seconds: first.observed_at_utc_seconds,
        last_observed_at_utc_seconds: previous.ok_or(Failure::NoSamples)?,
        minimum,
        maximum,
        sample_mean: mean,
    })
}

pub struct CompareMonitoringSeries;

impl Operation for CompareMonitoringSeries {
    type Input = MonitoringSeriesCompareInputV1;
    type Output = MonitoringSeriesAssessmentV1;
    type Failure = MonitoringSeriesFailureV1;

    fn contract() -> OperationContract {
        pure_contract(
            "monitoring.series.compare",
            "monitoring.series.compare_input",
            "monitoring.series.assessment",
        )
    }
}

impl OwnerPureOperation for CompareMonitoringSeries {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        let identity = &input.baseline.identity;
        if identity != &input.current.identity {
            return Err(Failure::IncompatibleSeries);
        }
        if !identity.valid() {
            return Err(Failure::InvalidIdentity);
        }
        let baseline = summarize(&input.baseline)?;
        let current = summarize(&input.current)?;
        if baseline.end_utc_seconds > current.start_utc_seconds {
            return Err(Failure::OverlappingWindows);
        }
        let absolute_change = current.sample_mean - baseline.sample_mean;
        let relative_change_ratio = if baseline.sample_mean == 0.0 {
            None
        } else {
            let ratio = absolute_change / baseline.sample_mean;
            if !ratio.is_finite() {
                return Err(Failure::NumericResultUnavailable);
            }
            Some(ratio)
        };
        Ok(MonitoringSeriesAssessmentV1 {
            identity: identity.clone(),
            evidence_basis: MonitoringComparisonBasisV1::CallerSuppliedObservedSamples,
            baseline,
            current,
            absolute_change,
            relative_change_ratio,
        })
    }
}

/// Independent typed composition of two complete query results. The owner
/// verifies native History for Produced ports, not this pure calculation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringPageCompareInputV1 {
    pub baseline: MonitoringObservationPageV1,
    pub current: MonitoringObservationPageV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MonitoringPageComparisonKindV1 {
    ObservedSampleMeans,
    DistinctProviderPeriods,
    SameCalendarMonthEstimateRevisions,
}

/// Addressable input lineage, not an independent provider attestation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringObservationLineageV1 {
    pub sample: MonitoringSampleV1,
    pub stored_at_utc_seconds: i64,
    pub first_dispatch_key: String,
    pub declared_source_reference: Option<String>,
    pub provider_source: Option<MonitoringProviderSourceV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringPageLineageV1 {
    pub query: MonitoringQueryRequestV1,
    pub queried_at_utc_seconds: i64,
    pub observations: Vec<MonitoringObservationLineageV1>,
}

impl MonitoringPageLineageV1 {
    fn from_page(page: &MonitoringObservationPageV1) -> Self {
        Self {
            query: page.request.clone(),
            queried_at_utc_seconds: page.observed_at_utc_seconds,
            observations: page
                .observations
                .iter()
                .map(|row| MonitoringObservationLineageV1 {
                    sample: row.measurement.sample.clone(),
                    stored_at_utc_seconds: row.stored_at_utc_seconds,
                    first_dispatch_key: row.first_dispatch_key.clone(),
                    declared_source_reference: row.measurement.declared_source_reference.clone(),
                    provider_source: row.measurement.provider_source.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringPageAssessmentV1 {
    pub assessment: MonitoringSeriesAssessmentV1,
    /// Basis carried by the rows, not a pure-operation source attestation.
    pub row_basis: MonitoringEvidenceBasisV1,
    pub comparison_kind: MonitoringPageComparisonKindV1,
    pub baseline_lineage: MonitoringPageLineageV1,
    pub current_lineage: MonitoringPageLineageV1,
}

pub struct CompareMonitoringPages;

impl Operation for CompareMonitoringPages {
    type Input = MonitoringPageCompareInputV1;
    type Output = MonitoringPageAssessmentV1;
    type Failure = MonitoringSeriesFailureV1;

    fn contract() -> OperationContract {
        let mut contract = pure_contract(
            "monitoring.series.compare_pages",
            "monitoring.observations.page",
            "monitoring.series.page_assessment",
        );
        let schema = QueryMonitoringObservationsV1::contract().outputs
            [&operation_protocol::PortId::from("output")]
            .clone();
        contract.inputs = BTreeMap::from([
            ("baseline".into(), schema.clone()),
            ("current".into(), schema),
        ]);
        contract
    }
}

pub fn validate_complete_page(
    page: &MonitoringObservationPageV1,
) -> Result<MonitoringEvidenceBasisV1, Failure> {
    page.validate_for(&page.request)
        .map_err(|_| Failure::InvalidPage)?;
    if page.request.page.after_utc_seconds.is_some() || page.next_after_utc_seconds.is_some() {
        return Err(Failure::IncompletePage);
    }
    let basis = page
        .observations
        .first()
        .ok_or(Failure::NoSamples)?
        .evidence_basis;
    if page
        .observations
        .iter()
        .any(|row| row.evidence_basis != basis)
    {
        return Err(Failure::IncompatibleEvidence);
    }
    Ok(basis)
}

fn report_period(page: &MonitoringObservationPageV1) -> Result<(&str, &str), Failure> {
    // Averaging repeated or overlapping provider reports is not equivalent
    // to the provider aggregate of the combined period.
    if page.observations.len() != 1 {
        return Err(Failure::IncompatibleReportPeriod);
    }
    match &page.observations[0].measurement.provider_source {
        Some(MonitoringProviderSourceV1::GoogleCrux {
            collection_start_date,
            collection_end_date,
            ..
        }) => Ok((collection_start_date, collection_end_date)),
        Some(
            MonitoringProviderSourceV1::GoogleSearchConsole { period, .. }
            | MonitoringProviderSourceV1::GoogleAnalytics { period, .. },
        ) => Ok((&period.start_date, &period.end_date)),
        _ => Err(Failure::IncompatibleEvidence),
    }
}

impl OwnerPureOperation for CompareMonitoringPages {
    fn evaluate(input: &Self::Input) -> Result<Self::Output, Self::Failure> {
        let baseline = validate_complete_page(&input.baseline)?;
        let current = validate_complete_page(&input.current)?;
        if input.baseline.request.scope != input.current.request.scope {
            return Err(Failure::IncompatibleScope);
        }
        if input.baseline.request.identity != input.current.request.identity {
            return Err(Failure::IncompatibleSeries);
        }
        if baseline != current {
            return Err(Failure::IncompatibleEvidence);
        }
        let comparison_kind = match baseline {
            MonitoringEvidenceBasisV1::ConfirmedGoogleCrux
            | MonitoringEvidenceBasisV1::ConfirmedGoogleSearchConsole
            | MonitoringEvidenceBasisV1::ConfirmedGoogleAnalytics => {
                let (b_start, b_end) = report_period(&input.baseline)?;
                let (c_start, c_end) = report_period(&input.current)?;
                if b_end >= c_start
                    || planning_contracts::monitoring::calendar_period_days(b_start, b_end)
                        != planning_contracts::monitoring::calendar_period_days(c_start, c_end)
                {
                    return Err(Failure::IncompatibleReportPeriod);
                }
                if baseline == MonitoringEvidenceBasisV1::ConfirmedGoogleAnalytics {
                    let baseline_source =
                        &input.baseline.observations[0].measurement.provider_source;
                    let current_source = &input.current.observations[0].measurement.provider_source;
                    match (baseline_source, current_source) {
                        (
                            Some(MonitoringProviderSourceV1::GoogleAnalytics {
                                coverage: baseline_coverage,
                                ..
                            }),
                            Some(MonitoringProviderSourceV1::GoogleAnalytics {
                                coverage: current_coverage,
                                ..
                            }),
                        ) if baseline_coverage == current_coverage => {}
                        _ => return Err(Failure::IncompatibleEvidence),
                    }
                }
                MonitoringPageComparisonKindV1::DistinctProviderPeriods
            }
            MonitoringEvidenceBasisV1::ConfirmedDataForSeoDemand => {
                // A calendar month is part of the series identity. Different
                // retrieval times of one month are estimate revisions.
                if input.baseline.observations.len() != 1 || input.current.observations.len() != 1 {
                    return Err(Failure::IncompatibleReportPeriod);
                }
                let month = |page: &MonitoringObservationPageV1| match &page.observations[0]
                    .measurement
                    .provider_source
                {
                    Some(MonitoringProviderSourceV1::DataForSeoDemand { year, month, .. }) => {
                        Some((*year, *month))
                    }
                    _ => None,
                };
                if month(&input.baseline).is_none()
                    || month(&input.baseline) != month(&input.current)
                {
                    return Err(Failure::IncompatibleReportPeriod);
                }
                MonitoringPageComparisonKindV1::SameCalendarMonthEstimateRevisions
            }
            _ => MonitoringPageComparisonKindV1::ObservedSampleMeans,
        };
        let window = |page: &MonitoringObservationPageV1| MonitoringSeriesWindowV1 {
            identity: page.request.identity.clone(),
            start_utc_seconds: page.request.start_utc_seconds,
            end_utc_seconds: page.request.end_utc_seconds,
            samples: page
                .observations
                .iter()
                .map(|row| row.measurement.sample.clone())
                .collect(),
        };
        let mut assessment = CompareMonitoringSeries::evaluate(&MonitoringSeriesCompareInputV1 {
            baseline: window(&input.baseline),
            current: window(&input.current),
        })?;
        assessment.evidence_basis = MonitoringComparisonBasisV1::ObservationPageSamples;
        Ok(MonitoringPageAssessmentV1 {
            assessment,
            row_basis: baseline,
            comparison_kind,
            baseline_lineage: MonitoringPageLineageV1::from_page(&input.baseline),
            current_lineage: MonitoringPageLineageV1::from_page(&input.current),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> MonitoringSeriesCompareInputV1 {
        let identity = MonitoringSeriesIdentityV1 {
            subject: "https://example.test/".into(),
            segment: "all".into(),
            metric: MonitoringMetricV1::HttpProbeLatencyMs,
        };
        MonitoringSeriesCompareInputV1 {
            baseline: MonitoringSeriesWindowV1 {
                identity: identity.clone(),
                start_utc_seconds: 100,
                end_utc_seconds: 200,
                samples: vec![
                    MonitoringSampleV1 {
                        observed_at_utc_seconds: 110,
                        value: 100.0,
                    },
                    MonitoringSampleV1 {
                        observed_at_utc_seconds: 120,
                        value: 200.0,
                    },
                ],
            },
            current: MonitoringSeriesWindowV1 {
                identity,
                start_utc_seconds: 200,
                end_utc_seconds: 300,
                samples: vec![MonitoringSampleV1 {
                    observed_at_utc_seconds: 210,
                    value: 300.0,
                }],
            },
        }
    }

    fn pages() -> MonitoringPageCompareInputV1 {
        use planning_contracts::monitoring::{
            MonitoringMeasurementV1, MonitoringPageRequestV1, MonitoringQueryRequestV1,
            MonitoringStoredObservationV1,
        };
        let page = |window: MonitoringSeriesWindowV1| MonitoringObservationPageV1 {
            request: MonitoringQueryRequestV1 {
                scope: planning_contracts::monitoring::ObservationScopeV1 {
                    tenant_id: "tenant".into(),
                    context_key: "site".into(),
                },
                identity: window.identity,
                start_utc_seconds: window.start_utc_seconds,
                end_utc_seconds: window.end_utc_seconds,
                page: MonitoringPageRequestV1 {
                    after_utc_seconds: None,
                    limit: 10,
                },
            },
            observed_at_utc_seconds: 400,
            observations: window
                .samples
                .into_iter()
                .map(|sample| MonitoringStoredObservationV1 {
                    measurement: MonitoringMeasurementV1 {
                        sample,
                        declared_source_reference: None,
                        provider_source: None,
                    },
                    evidence_basis: MonitoringEvidenceBasisV1::CallerSupplied,
                    stored_at_utc_seconds: 350,
                    first_dispatch_key: "a".repeat(64),
                })
                .collect(),
            next_after_utc_seconds: None,
        };
        let input = input();
        MonitoringPageCompareInputV1 {
            baseline: page(input.baseline),
            current: page(input.current),
        }
    }

    #[test]
    fn compares_complete_pages_and_rejects_partial_or_foreign_pages() {
        let mut input = pages();
        let result = CompareMonitoringPages::evaluate(&input).unwrap();
        assert_eq!(result.assessment.absolute_change, 150.0);
        assert_eq!(result.row_basis, MonitoringEvidenceBasisV1::CallerSupplied);
        assert_eq!(result.baseline_lineage.query, input.baseline.request);
        assert_eq!(
            result.current_lineage.queried_at_utc_seconds,
            input.current.observed_at_utc_seconds
        );
        assert_eq!(result.baseline_lineage.observations.len(), 2);
        assert_eq!(
            result.baseline_lineage.observations[0].sample,
            input.baseline.observations[0].measurement.sample
        );
        assert_eq!(
            result.current_lineage.observations[0].first_dispatch_key,
            input.current.observations[0].first_dispatch_key
        );
        assert_eq!(result.current_lineage.observations[0].provider_source, None);
        input.current.request.scope.context_key = "foreign".into();
        assert_eq!(
            CompareMonitoringPages::evaluate(&input),
            Err(Failure::IncompatibleScope)
        );
        input = pages();
        input.current.request.page.after_utc_seconds = Some(205);
        assert_eq!(
            CompareMonitoringPages::evaluate(&input),
            Err(Failure::IncompletePage)
        );
    }

    #[test]
    fn compares_only_nonoverlapping_equal_provider_periods() {
        let mut input = pages();
        for (page, start, end) in [
            (&mut input.baseline, "2026-10-01", "2026-10-28"),
            (&mut input.current, "2026-10-15", "2026-11-11"),
        ] {
            page.request.identity.metric = MonitoringMetricV1::CruxLcpMs;
            page.request.identity.segment = "crux:p75:url:phone".into();
            page.observations.truncate(1);
            let row = &mut page.observations[0];
            row.evidence_basis = MonitoringEvidenceBasisV1::ConfirmedGoogleCrux;
            row.measurement.provider_source = Some(MonitoringProviderSourceV1::GoogleCrux {
                run_id: "00000000-0000-0000-0000-000000000001".into(),
                dispatch_key: "b".repeat(64),
                output_hash: "c".repeat(64),
                collection_start_date: start.into(),
                collection_end_date: end.into(),
            });
        }
        assert_eq!(
            CompareMonitoringPages::evaluate(&input),
            Err(Failure::IncompatibleReportPeriod)
        );
        if let Some(MonitoringProviderSourceV1::GoogleCrux {
            collection_start_date,
            collection_end_date,
            ..
        }) = &mut input.current.observations[0].measurement.provider_source
        {
            *collection_start_date = "2026-11-01".into();
            *collection_end_date = "2026-11-28".into();
        }
        let result = CompareMonitoringPages::evaluate(&input).unwrap();
        assert_eq!(
            result.comparison_kind,
            MonitoringPageComparisonKindV1::DistinctProviderPeriods
        );
    }

    #[test]
    fn analytics_comparison_requires_matching_calendar_and_coverage() {
        use planning_contracts::monitoring::{
            MonitoringAnalyticsCoverageV1, MonitoringReportPeriodV1,
        };

        let mut input = pages();
        for (page, start, end) in [
            (&mut input.baseline, "2026-10-01", "2026-10-28"),
            (&mut input.current, "2026-11-01", "2026-11-28"),
        ] {
            page.request.identity.subject = "ga4:123".into();
            page.request.identity.segment = "ga4:total:all".into();
            page.request.identity.metric = MonitoringMetricV1::AnalyticsSessions;
            page.observations.truncate(1);
            let row = &mut page.observations[0];
            row.evidence_basis = MonitoringEvidenceBasisV1::ConfirmedGoogleAnalytics;
            row.measurement.provider_source = Some(MonitoringProviderSourceV1::GoogleAnalytics {
                run_id: "00000000-0000-0000-0000-000000000001".into(),
                dispatch_key: "b".repeat(64),
                output_hash: "c".repeat(64),
                period: MonitoringReportPeriodV1 {
                    start_date: start.into(),
                    end_date: end.into(),
                },
                coverage: MonitoringAnalyticsCoverageV1 {
                    time_zone: "Europe/Warsaw".into(),
                    sampled: Some(false),
                    subject_to_thresholding: Some(false),
                    data_loss_from_other_row: None,
                },
            });
        }
        let result = CompareMonitoringPages::evaluate(&input).unwrap();
        assert_eq!(
            result.comparison_kind,
            MonitoringPageComparisonKindV1::DistinctProviderPeriods
        );
        assert_eq!(result.assessment.absolute_change, 200.0);
        assert_eq!(
            result.baseline_lineage.observations[0].provider_source,
            input.baseline.observations[0].measurement.provider_source
        );
        assert_eq!(
            result.current_lineage.observations[0].provider_source,
            input.current.observations[0].measurement.provider_source
        );

        let baseline = input.clone();
        for coverage in [
            MonitoringAnalyticsCoverageV1 {
                time_zone: "UTC".into(),
                sampled: Some(false),
                subject_to_thresholding: Some(false),
                data_loss_from_other_row: None,
            },
            MonitoringAnalyticsCoverageV1 {
                time_zone: "Europe/Warsaw".into(),
                sampled: Some(true),
                subject_to_thresholding: Some(false),
                data_loss_from_other_row: None,
            },
            MonitoringAnalyticsCoverageV1 {
                time_zone: "Europe/Warsaw".into(),
                sampled: Some(false),
                subject_to_thresholding: Some(false),
                data_loss_from_other_row: Some(false),
            },
            MonitoringAnalyticsCoverageV1 {
                time_zone: "Europe/Warsaw".into(),
                sampled: Some(false),
                subject_to_thresholding: Some(true),
                data_loss_from_other_row: None,
            },
        ] {
            input = baseline.clone();
            if let Some(MonitoringProviderSourceV1::GoogleAnalytics {
                coverage: current_coverage,
                ..
            }) = &mut input.current.observations[0].measurement.provider_source
            {
                *current_coverage = coverage;
            } else {
                panic!("expected GA4 source");
            }
            assert_eq!(
                CompareMonitoringPages::evaluate(&input),
                Err(Failure::IncompatibleEvidence)
            );
        }
    }

    #[test]
    fn compares_observed_means_without_inventing_missing_samples() {
        let result = CompareMonitoringSeries::evaluate(&input()).unwrap();
        assert_eq!(result.baseline.sample_count, 2);
        assert_eq!(result.current.sample_count, 1);
        assert_eq!(result.baseline.sample_mean, 150.0);
        assert_eq!(result.current.sample_mean, 300.0);
        assert_eq!(result.absolute_change, 150.0);
        assert_eq!(result.relative_change_ratio, Some(1.0));
    }

    #[test]
    fn refuses_incompatible_metrics_or_segments_and_overlapping_windows() {
        let mut request = input();
        request.current.identity.metric = MonitoringMetricV1::CruxLcpMs;
        assert_eq!(
            CompareMonitoringSeries::evaluate(&request),
            Err(Failure::IncompatibleSeries)
        );
        request = input();
        request.current.identity.segment = "mobile".into();
        assert_eq!(
            CompareMonitoringSeries::evaluate(&request),
            Err(Failure::IncompatibleSeries)
        );
        request = input();
        request.current.start_utc_seconds = 190;
        assert_eq!(
            CompareMonitoringSeries::evaluate(&request),
            Err(Failure::OverlappingWindows)
        );
    }

    #[test]
    fn refuses_duplicate_missing_out_of_window_and_invalid_samples() {
        let mut request = input();
        request.baseline.samples[1].observed_at_utc_seconds = 110;
        assert_eq!(
            CompareMonitoringSeries::evaluate(&request),
            Err(Failure::DuplicateOrUnorderedTimestamp)
        );
        request = input();
        request.current.samples.clear();
        assert_eq!(
            CompareMonitoringSeries::evaluate(&request),
            Err(Failure::NoSamples)
        );
        request = input();
        request.current.samples[0].observed_at_utc_seconds = 300;
        assert_eq!(
            CompareMonitoringSeries::evaluate(&request),
            Err(Failure::InvalidSample)
        );
        request = input();
        request.current.samples[0].value = f64::NAN;
        assert_eq!(
            CompareMonitoringSeries::evaluate(&request),
            Err(Failure::InvalidSample)
        );
    }

    #[test]
    fn comparison_rejects_nonpositive_utc_windows_and_samples() {
        for timestamp in [-1, 0] {
            let mut request = input();
            request.baseline.start_utc_seconds = timestamp;
            request.baseline.samples[0].observed_at_utc_seconds = timestamp;
            assert_eq!(
                CompareMonitoringSeries::evaluate(&request),
                Err(Failure::InvalidWindow)
            );
            let mut request = input();
            request.baseline.samples[0].observed_at_utc_seconds = timestamp;
            assert_eq!(
                CompareMonitoringSeries::evaluate(&request),
                Err(Failure::InvalidSample)
            );
        }
    }

    #[test]
    fn zero_baseline_does_not_invent_relative_change() {
        let mut request = input();
        request.baseline.identity.metric = MonitoringMetricV1::HttpProbeAvailability;
        request.current.identity.metric = MonitoringMetricV1::HttpProbeAvailability;
        for sample in &mut request.baseline.samples {
            sample.value = 0.0;
        }
        request.current.samples[0].value = 1.0;
        let result = CompareMonitoringSeries::evaluate(&request).unwrap();
        assert_eq!(result.absolute_change, 1.0);
        assert_eq!(result.relative_change_ratio, None);
        request.current.samples[0].value = 0.5;
        assert_eq!(
            CompareMonitoringSeries::evaluate(&request),
            Err(Failure::InvalidSample)
        );
    }
}
