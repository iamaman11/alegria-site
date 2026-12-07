//! Deterministic comparison of explicitly provided monitoring time series.
//! No network, database, inferred samples, or claim of provider authenticity.
use std::fmt;

use editorial_core::owner_pure_operations::pure_contract;
use operation_protocol::{Operation, OperationContract, OwnerPureOperation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Metric identity includes the source and unit, not just a numeric value.
/// Availability values are individual successful (1) or failed (0) probes.
/// CTR and Lighthouse scores use ratios, not percentages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MonitoringMetricV1 {
    HttpProbeAvailability,
    HttpProbeLatencyMs,
    SearchConsoleClicks,
    SearchConsoleImpressions,
    SearchConsoleCtrRatio,
    SearchConsolePosition,
    AnalyticsSessions,
    AnalyticsUsers,
    LighthousePerformanceRatio,
    LighthouseAccessibilityRatio,
    LighthouseSeoRatio,
    CruxLcpMs,
    CruxInpMs,
    CruxCls,
}

impl MonitoringMetricV1 {
    fn accepts(self, value: f64) -> bool {
        if !value.is_finite() || value < 0.0 {
            return false;
        }
        match self {
            Self::HttpProbeAvailability => value == 0.0 || value == 1.0,
            Self::SearchConsoleCtrRatio
            | Self::LighthousePerformanceRatio
            | Self::LighthouseAccessibilityRatio
            | Self::LighthouseSeoRatio => value <= 1.0,
            Self::SearchConsolePosition => value >= 1.0,
            Self::SearchConsoleClicks
            | Self::SearchConsoleImpressions
            | Self::AnalyticsSessions
            | Self::AnalyticsUsers => value.fract() == 0.0,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringSeriesIdentityV1 {
    pub subject: String,
    /// Exact provider dimension/segment identity (including device, when used).
    pub segment: String,
    pub metric: MonitoringMetricV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringSampleV1 {
    pub observed_at_utc_seconds: i64,
    pub value: f64,
}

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

fn valid_label(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

fn summarize(window: &MonitoringSeriesWindowV1) -> Result<MonitoringWindowSummaryV1, Failure> {
    if window.start_utc_seconds >= window.end_utc_seconds {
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
            || !window.identity.metric.accepts(sample.value)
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
        if !valid_label(&identity.subject) || !valid_label(&identity.segment) {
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
