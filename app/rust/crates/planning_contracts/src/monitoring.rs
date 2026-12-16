//! Shared typed measurement vocabulary for the existing PostgreSQL and
//! pure SEO Steps owners. No SQL, provider SDK or Temporal dependency.
use operation_protocol::{
    ArtifactSchema, IdempotencyPolicy, Operation, OperationContract, OperationRef,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
pub use truth_domain::observation_contract::ObservationScopeV1;
use truth_domain::observation_contract::MAX_OBSERVATION_ROWS;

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
    DataForSeoOrganicRank,
    DataForSeoMonthlySearches,
}

impl MonitoringMetricV1 {
    pub fn accepts(self, value: f64) -> bool {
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
            Self::DataForSeoOrganicRank => (1.0..=100.0).contains(&value) && value.fract() == 0.0,
            // Match the exact count bound in Google report projection.
            // Above this limit adjacent JSON integers can round to one f64.
            Self::DataForSeoMonthlySearches
            | Self::SearchConsoleClicks
            | Self::SearchConsoleImpressions
            | Self::AnalyticsSessions
            | Self::AnalyticsUsers => value <= 9_007_199_254_740_991.0 && value.fract() == 0.0,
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

impl MonitoringSampleV1 {
    pub fn valid_for(&self, metric: MonitoringMetricV1) -> bool {
        self.observed_at_utc_seconds > 0 && metric.accepts(self.value)
    }
}

/// A half-open observation interval on the same UTC axis as stored samples.
pub fn valid_observation_window(start_utc_seconds: i64, end_utc_seconds: i64) -> bool {
    start_utc_seconds > 0 && start_utc_seconds < end_utc_seconds
}

fn valid_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

impl MonitoringSeriesIdentityV1 {
    pub fn valid(&self) -> bool {
        valid_label(&self.subject) && valid_label(&self.segment)
    }
}

/// Inclusive provider calendar dates, separate from the retrieval UTC instant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringReportPeriodV1 {
    pub start_date: String,
    pub end_date: String,
}

/// Inclusive duration of valid provider calendar dates, never UTC seconds.
pub fn calendar_period_days(start: &str, end: &str) -> Option<i64> {
    if !valid_calendar_date(start) || !valid_calendar_date(end) || start > end {
        return None;
    }
    let start = chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d").ok()?;
    let end = chrono::NaiveDate::parse_from_str(end, "%Y-%m-%d").ok()?;
    Some((end - start).num_days() + 1)
}

impl MonitoringReportPeriodV1 {
    fn valid(&self) -> bool {
        valid_calendar_date(&self.start_date)
            && valid_calendar_date(&self.end_date)
            && self.start_date <= self.end_date
    }
}

/// Preserve provider metadata exactly. None means unknown, not false.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringAnalyticsCoverageV1 {
    pub time_zone: String,
    pub sampled: Option<bool>,
    pub subject_to_thresholding: Option<bool>,
    pub data_loss_from_other_row: Option<bool>,
}

impl MonitoringAnalyticsCoverageV1 {
    fn valid(&self) -> bool {
        valid_label(&self.time_zone)
            && self.time_zone.len() <= 128
            && self
                .time_zone
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
    }
}

/// A locator is a request to verify an immutable owner receipt, not a claim
/// of authenticity. PostgreSQL resolves it in the same tenant and context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MonitoringProviderSourceV1 {
    HttpProbe {
        run_id: String,
        dispatch_key: String,
        receipt_sha256: String,
    },
    /// The output hash is exposed in the existing Google owner receipt.
    GooglePageSpeed {
        run_id: String,
        dispatch_key: String,
        output_hash: String,
    },
    /// Provider calendar dates, not a UTC sampling interval.
    GoogleCrux {
        run_id: String,
        dispatch_key: String,
        output_hash: String,
        collection_start_date: String,
        collection_end_date: String,
    },
    GoogleSearchConsole {
        run_id: String,
        dispatch_key: String,
        output_hash: String,
        period: MonitoringReportPeriodV1,
    },
    GoogleAnalytics {
        run_id: String,
        dispatch_key: String,
        output_hash: String,
        period: MonitoringReportPeriodV1,
        coverage: MonitoringAnalyticsCoverageV1,
    },
    /// Rank-group evidence in the existing paid SERP ledger.
    DataForSeoSerp {
        run_id: String,
        dispatch_key: String,
        provider_response_hash: String,
    },
    /// A specific provider calendar month, not the report-wide search volume.
    DataForSeoDemand {
        run_id: String,
        dispatch_key: String,
        provider_response_hash: String,
        normalized_hash: String,
        year: u16,
        month: u8,
    },
}

fn valid_calendar_date(value: &str) -> bool {
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .is_ok_and(|date| date.format("%Y-%m-%d").to_string() == value && value.len() == 10)
}

impl MonitoringProviderSourceV1 {
    fn valid_for(&self, identity: &MonitoringSeriesIdentityV1) -> bool {
        match self {
            Self::HttpProbe {
                run_id,
                dispatch_key,
                receipt_sha256,
            } => {
                valid_label(run_id)
                    && run_id.len() == 36
                    && hash(dispatch_key)
                    && hash(receipt_sha256)
                    && identity.segment == "https_probe"
                    && matches!(
                        identity.metric,
                        MonitoringMetricV1::HttpProbeAvailability
                            | MonitoringMetricV1::HttpProbeLatencyMs
                    )
            }
            Self::GooglePageSpeed {
                run_id,
                dispatch_key,
                output_hash,
            } => {
                valid_label(run_id)
                    && run_id.len() == 36
                    && hash(dispatch_key)
                    && hash(output_hash)
                    && identity.segment.starts_with("lighthouse:")
                    && matches!(
                        identity.metric,
                        MonitoringMetricV1::LighthousePerformanceRatio
                            | MonitoringMetricV1::LighthouseAccessibilityRatio
                            | MonitoringMetricV1::LighthouseSeoRatio
                    )
            }
            Self::GoogleCrux {
                run_id,
                dispatch_key,
                output_hash,
                collection_start_date,
                collection_end_date,
            } => {
                valid_label(run_id)
                    && run_id.len() == 36
                    && hash(dispatch_key)
                    && hash(output_hash)
                    && valid_calendar_date(collection_start_date)
                    && valid_calendar_date(collection_end_date)
                    && collection_start_date <= collection_end_date
                    && matches!(
                        identity.segment.as_str(),
                        "crux:p75:url:all"
                            | "crux:p75:url:phone"
                            | "crux:p75:url:desktop"
                            | "crux:p75:url:tablet"
                            | "crux:p75:origin:all"
                            | "crux:p75:origin:phone"
                            | "crux:p75:origin:desktop"
                            | "crux:p75:origin:tablet"
                    )
                    && matches!(
                        identity.metric,
                        MonitoringMetricV1::CruxLcpMs
                            | MonitoringMetricV1::CruxInpMs
                            | MonitoringMetricV1::CruxCls
                    )
            }
            Self::GoogleSearchConsole {
                run_id,
                dispatch_key,
                output_hash,
                period,
            } => {
                valid_label(run_id)
                    && run_id.len() == 36
                    && hash(dispatch_key)
                    && hash(output_hash)
                    && period.valid()
                    && identity.segment.starts_with("gsc:total:")
                    && matches!(
                        identity.metric,
                        MonitoringMetricV1::SearchConsoleClicks
                            | MonitoringMetricV1::SearchConsoleImpressions
                            | MonitoringMetricV1::SearchConsoleCtrRatio
                            | MonitoringMetricV1::SearchConsolePosition
                    )
            }
            Self::GoogleAnalytics {
                run_id,
                dispatch_key,
                output_hash,
                period,
                coverage,
            } => {
                valid_label(run_id)
                    && run_id.len() == 36
                    && hash(dispatch_key)
                    && hash(output_hash)
                    && period.valid()
                    && coverage.valid()
                    && identity.subject.starts_with("ga4:")
                    && identity.segment.starts_with("ga4:total:")
                    && matches!(
                        identity.metric,
                        MonitoringMetricV1::AnalyticsSessions | MonitoringMetricV1::AnalyticsUsers
                    )
            }
            Self::DataForSeoSerp {
                run_id,
                dispatch_key,
                provider_response_hash,
            } => {
                valid_label(run_id)
                    && run_id.len() == 36
                    && hash(dispatch_key)
                    && hash(provider_response_hash)
                    && identity.subject.starts_with("https://")
                    && identity.segment.starts_with("dataforseo:organic:")
                    && identity.metric == MonitoringMetricV1::DataForSeoOrganicRank
            }
            Self::DataForSeoDemand {
                run_id,
                dispatch_key,
                provider_response_hash,
                normalized_hash,
                year,
                month,
            } => {
                valid_label(run_id)
                    && run_id.len() == 36
                    && hash(dispatch_key)
                    && hash(provider_response_hash)
                    && hash(normalized_hash)
                    && *year >= 2000
                    && (1..=12).contains(month)
                    && identity.segment.starts_with("dataforseo:demand:")
                    && identity.metric == MonitoringMetricV1::DataForSeoMonthlySearches
            }
        }
    }

    fn evidence_basis(&self) -> MonitoringEvidenceBasisV1 {
        match self {
            Self::HttpProbe { .. } => MonitoringEvidenceBasisV1::ConfirmedHttpProbe,
            Self::GooglePageSpeed { .. } => MonitoringEvidenceBasisV1::ConfirmedGooglePageSpeed,
            Self::GoogleCrux { .. } => MonitoringEvidenceBasisV1::ConfirmedGoogleCrux,
            Self::GoogleSearchConsole { .. } => {
                MonitoringEvidenceBasisV1::ConfirmedGoogleSearchConsole
            }
            Self::GoogleAnalytics { .. } => MonitoringEvidenceBasisV1::ConfirmedGoogleAnalytics,
            Self::DataForSeoSerp { .. } => MonitoringEvidenceBasisV1::ConfirmedDataForSeoSerp,
            Self::DataForSeoDemand { .. } => MonitoringEvidenceBasisV1::ConfirmedDataForSeoDemand,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringMeasurementV1 {
    pub sample: MonitoringSampleV1,
    /// Optional caller assertion; never authenticated provider provenance.
    pub declared_source_reference: Option<String>,
    /// Independently checked by the persistence owner; never caller attested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_source: Option<MonitoringProviderSourceV1>,
}

impl MonitoringMeasurementV1 {
    pub fn valid_for(&self, identity: &MonitoringSeriesIdentityV1) -> bool {
        self.sample.valid_for(identity.metric)
            && self
                .declared_source_reference
                .as_deref()
                .is_none_or(valid_label)
            && self.provider_source.as_ref().is_none_or(|source| {
                self.declared_source_reference.is_none() && source.valid_for(identity)
            })
    }

    fn expected_evidence_basis(&self) -> MonitoringEvidenceBasisV1 {
        self.provider_source
            .as_ref()
            .map_or(MonitoringEvidenceBasisV1::CallerSupplied, |source| {
                source.evidence_basis()
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MonitoringEvidenceBasisV1 {
    CallerSupplied,
    /// Exact immutable Web owner receipt, not a continuous uptime claim.
    ConfirmedHttpProbe,
    /// Exact immutable PageSpeed owner receipt; a lab score, not CrUX field data.
    ConfirmedGooglePageSpeed,
    /// Field p75 with the provider collection dates preserved in the locator.
    ConfirmedGoogleCrux,
    /// Exact provider-reported final aggregate; not a claim of exhaustive coverage.
    ConfirmedGoogleSearchConsole,
    /// Exact provider-reported total with explicit coverage metadata.
    ConfirmedGoogleAnalytics,
    /// Exact paid SERP rank_group, not Google Search Console average position.
    ConfirmedDataForSeoSerp,
    /// Provider-estimated monthly keyword searches, not observed site traffic.
    ConfirmedDataForSeoDemand,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringPersistRequestV1 {
    pub scope: ObservationScopeV1,
    pub identity: MonitoringSeriesIdentityV1,
    /// An atomic batch of strictly timestamp-ordered distinct measurements.
    pub measurements: Vec<MonitoringMeasurementV1>,
}

impl MonitoringPersistRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), MonitoringFailureV1> {
        if !self.scope.valid_for(tenant)
            || !self.identity.valid()
            || self.measurements.is_empty()
            || self.measurements.len() > usize::from(MAX_OBSERVATION_ROWS)
            || self
                .measurements
                .iter()
                .any(|row| !row.valid_for(&self.identity))
            || self.measurements.windows(2).any(|pair| {
                pair[0].sample.observed_at_utc_seconds >= pair[1].sample.observed_at_utc_seconds
            })
        {
            return Err(MonitoringFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringStoredObservationV1 {
    pub measurement: MonitoringMeasurementV1,
    pub evidence_basis: MonitoringEvidenceBasisV1,
    pub stored_at_utc_seconds: i64,
    pub first_dispatch_key: String,
}

fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl MonitoringStoredObservationV1 {
    fn valid_for(&self, identity: &MonitoringSeriesIdentityV1) -> bool {
        self.measurement.valid_for(identity)
            && self.evidence_basis == self.measurement.expected_evidence_basis()
            && self.stored_at_utc_seconds > 0
            && hash(&self.first_dispatch_key)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringPersistReceiptV1 {
    pub request: MonitoringPersistRequestV1,
    pub dispatch_key: String,
    pub newly_inserted: u16,
    pub observations: Vec<MonitoringStoredObservationV1>,
}

impl MonitoringPersistReceiptV1 {
    pub fn validate_for(
        &self,
        request: &MonitoringPersistRequestV1,
        dispatch_key: &str,
    ) -> Result<(), MonitoringFailureV1> {
        request.validate(&request.scope.tenant_id)?;
        if &self.request != request
            || self.dispatch_key != dispatch_key
            || !hash(dispatch_key)
            || self.observations.len() != request.measurements.len()
            || usize::from(self.newly_inserted)
                != self
                    .observations
                    .iter()
                    .filter(|row| row.first_dispatch_key == dispatch_key)
                    .count()
            || self
                .observations
                .iter()
                .zip(&request.measurements)
                .any(|(stored, input)| {
                    &stored.measurement != input || !stored.valid_for(&request.identity)
                })
        {
            return Err(MonitoringFailureV1::EvidenceInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringPageRequestV1 {
    pub after_utc_seconds: Option<i64>,
    #[schemars(range(min = 1, max = MAX_OBSERVATION_ROWS))]
    pub limit: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringQueryRequestV1 {
    pub scope: ObservationScopeV1,
    pub identity: MonitoringSeriesIdentityV1,
    /// Half-open UTC interval [start, end).
    pub start_utc_seconds: i64,
    pub end_utc_seconds: i64,
    pub page: MonitoringPageRequestV1,
}

impl MonitoringQueryRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), MonitoringFailureV1> {
        if !self.scope.valid_for(tenant)
            || !self.identity.valid()
            || !valid_observation_window(self.start_utc_seconds, self.end_utc_seconds)
            || !(1..=MAX_OBSERVATION_ROWS).contains(&self.page.limit)
            || self.page.after_utc_seconds.is_some_and(|after| {
                !(self.start_utc_seconds..self.end_utc_seconds).contains(&after)
            })
        {
            return Err(MonitoringFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringObservationPageV1 {
    pub request: MonitoringQueryRequestV1,
    pub observed_at_utc_seconds: i64,
    pub observations: Vec<MonitoringStoredObservationV1>,
    pub next_after_utc_seconds: Option<i64>,
}

impl MonitoringObservationPageV1 {
    pub fn validate_for(
        &self,
        request: &MonitoringQueryRequestV1,
    ) -> Result<(), MonitoringFailureV1> {
        request.validate(&request.scope.tenant_id)?;
        if &self.request != request
            || self.observed_at_utc_seconds <= 0
            || self.observations.len() > usize::from(request.page.limit)
        {
            return Err(MonitoringFailureV1::EvidenceInvalid);
        }
        let mut previous = request.page.after_utc_seconds;
        for row in &self.observations {
            let time = row.measurement.sample.observed_at_utc_seconds;
            if !row.valid_for(&request.identity)
                || !(request.start_utc_seconds..request.end_utc_seconds).contains(&time)
                || previous.is_some_and(|last| last >= time)
            {
                return Err(MonitoringFailureV1::EvidenceInvalid);
            }
            previous = Some(time);
        }
        if self.next_after_utc_seconds.is_some_and(|next| {
            self.observations.len() != usize::from(request.page.limit) || Some(next) != previous
        }) {
            return Err(MonitoringFailureV1::EvidenceInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MonitoringFailureV1 {
    InvalidInput,
    WireInvalid,
    AdmissionDenied,
    GovernancePending,
    ConflictingMeasurement,
    DatabaseUnavailable,
    EvidenceInvalid,
    ResultTooLarge,
    OwnerNotInstalled,
}

impl operation_protocol::OwnerFailureSchema for MonitoringFailureV1 {
    const SCHEMA_ID: &'static str = "monitoring.failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl MonitoringFailureV1 {
    pub fn retryable(self) -> bool {
        matches!(self, Self::GovernancePending | Self::DatabaseUnavailable)
    }
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for MonitoringFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidInput => "monitoring.invalid_input",
            Self::WireInvalid => "monitoring.wire_invalid",
            Self::AdmissionDenied => "monitoring.admission_denied",
            Self::GovernancePending => "monitoring.governance_pending",
            Self::ConflictingMeasurement => "monitoring.conflicting_measurement",
            Self::DatabaseUnavailable => "monitoring.database_unavailable",
            Self::EvidenceInvalid => "monitoring.evidence_invalid",
            Self::ResultTooLarge => "monitoring.result_too_large",
            Self::OwnerNotInstalled => "monitoring.owner_not_installed",
        }
    }
}

impl fmt::Display for MonitoringFailureV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
        f.write_str(self.public_code())
    }
}

impl std::error::Error for MonitoringFailureV1 {}

fn contract(operation: &str, input: &str, output: &str, effect: &str) -> OperationContract {
    OperationContract {
        reference: OperationRef {
            id: operation.into(),
            revision: 1,
        },
        owner: "postgres_store".into(),
        inputs: BTreeMap::from([(
            "input".into(),
            ArtifactSchema {
                id: input.into(),
                revision: 1,
            },
        )]),
        outputs: BTreeMap::from([(
            "output".into(),
            ArtifactSchema {
                id: output.into(),
                revision: 1,
            },
        )]),
        invalidates: BTreeSet::new(),
        effects: BTreeSet::from([effect.into()]),
        idempotency: IdempotencyPolicy::AtMostOnce,
    }
}

/// Read an immutable paid receipt in the same site context. No provider
/// parameters, credentials, measurement value or observation time are supplied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DataForSeoProjectionRequestV1 {
    pub scope: ObservationScopeV1,
    pub source_run_id: String,
    pub source_dispatch_key: String,
    pub selection: DataForSeoProjectionSelectionV1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DataForSeoProjectionSelectionV1 {
    OrganicRank {
        #[schemars(regex(pattern = "^https://"))]
        url: String,
    },
    MonthlyDemand {
        #[schemars(length(min = 1))]
        keyword: String,
        #[schemars(range(min = 2000))]
        year: u16,
        #[schemars(range(min = 1, max = 12))]
        month: u8,
    },
}

impl DataForSeoProjectionSelectionV1 {
    pub fn valid(&self) -> bool {
        match self {
            Self::OrganicRank { url } => valid_label(url) && url.starts_with("https://"),
            Self::MonthlyDemand {
                keyword,
                year,
                month,
            } => valid_label(keyword) && *year >= 2000 && (1..=12).contains(month),
        }
    }
}

impl DataForSeoProjectionRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), MonitoringFailureV1> {
        if !self.scope.valid_for(tenant) {
            return Err(MonitoringFailureV1::AdmissionDenied);
        }
        let run = &self.source_run_id;
        if run.len() != 36
            || run == "00000000-0000-0000-0000-000000000000"
            || !run.bytes().enumerate().all(|(index, byte)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    byte == b'-'
                } else {
                    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
                }
            })
            || !hash(&self.source_dispatch_key)
        {
            return Err(MonitoringFailureV1::InvalidInput);
        }
        if !self.selection.valid() {
            return Err(MonitoringFailureV1::InvalidInput);
        }
        Ok(())
    }

    pub fn validate_output(
        &self,
        output: &MonitoringPersistRequestV1,
    ) -> Result<(), MonitoringFailureV1> {
        output.validate(&self.scope.tenant_id)?;
        if output.scope != self.scope || output.measurements.len() != 1 {
            return Err(MonitoringFailureV1::EvidenceInvalid);
        }
        let locator = output.measurements[0].provider_source.as_ref();
        let valid = match (&self.selection, locator) {
            (
                DataForSeoProjectionSelectionV1::OrganicRank { url },
                Some(MonitoringProviderSourceV1::DataForSeoSerp {
                    run_id,
                    dispatch_key,
                    ..
                }),
            ) => {
                &output.identity.subject == url
                    && output.identity.metric == MonitoringMetricV1::DataForSeoOrganicRank
                    && run_id == &self.source_run_id
                    && dispatch_key == &self.source_dispatch_key
            }
            (
                DataForSeoProjectionSelectionV1::MonthlyDemand {
                    keyword,
                    year,
                    month,
                },
                Some(MonitoringProviderSourceV1::DataForSeoDemand {
                    run_id,
                    dispatch_key,
                    year: source_year,
                    month: source_month,
                    ..
                }),
            ) => {
                &output.identity.subject == keyword
                    && output.identity.metric == MonitoringMetricV1::DataForSeoMonthlySearches
                    && run_id == &self.source_run_id
                    && dispatch_key == &self.source_dispatch_key
                    && source_year == year
                    && source_month == month
            }
            _ => false,
        };
        if !valid {
            return Err(MonitoringFailureV1::EvidenceInvalid);
        }
        Ok(())
    }
}

pub struct ProjectDataForSeoReceiptV1;

impl Operation for ProjectDataForSeoReceiptV1 {
    type Input = DataForSeoProjectionRequestV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = MonitoringFailureV1;

    fn contract() -> OperationContract {
        contract(
            "monitoring.projection.dataforseo_receipt",
            "monitoring.projection.dataforseo_request",
            "monitoring.observations.persist_request",
            "postgres.monitoring.project_dataforseo",
        )
    }
}

/// Resolve one stored sample against the immutable verified publication
/// history, not the current editable CMS revision. A match is a temporal
/// association, never proof that the revision caused a metric change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringRevisionRequestV1 {
    pub scope: ObservationScopeV1,
    pub identity: MonitoringSeriesIdentityV1,
    pub observed_at_utc_seconds: i64,
}

impl MonitoringRevisionRequestV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), MonitoringFailureV1> {
        if !self.scope.valid_for(tenant)
            || !self.identity.valid()
            || self.observed_at_utc_seconds <= 0
        {
            return Err(MonitoringFailureV1::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MonitoringRevisionAssociationV1 {
    UnconfirmedObservation,
    NotPageInstant,
    PageNotInRelease,
    NoConfirmedRelease,
    UncertainTransition,
    Associated {
        origin: String,
        canonical_url_path: String,
        page_node_key: String,
        revision_id: String,
        delivery_key: String,
        verification_key: String,
        candidate_hash: String,
        html_sha256: String,
        confirmed_from_utc_seconds: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MonitoringRevisionObservationV1 {
    pub request: MonitoringRevisionRequestV1,
    pub observation: MonitoringStoredObservationV1,
    pub association: MonitoringRevisionAssociationV1,
}

impl MonitoringRevisionObservationV1 {
    pub fn validate_for(
        &self,
        request: &MonitoringRevisionRequestV1,
    ) -> Result<(), MonitoringFailureV1> {
        request.validate(&request.scope.tenant_id)?;
        if &self.request != request
            || !self.observation.valid_for(&request.identity)
            || self.observation.measurement.sample.observed_at_utc_seconds
                != request.observed_at_utc_seconds
        {
            return Err(MonitoringFailureV1::EvidenceInvalid);
        }
        let direct_page = matches!(
            self.observation.evidence_basis,
            MonitoringEvidenceBasisV1::ConfirmedHttpProbe
                | MonitoringEvidenceBasisV1::ConfirmedGooglePageSpeed
        );
        let valid = match &self.association {
            MonitoringRevisionAssociationV1::UnconfirmedObservation => {
                self.observation.evidence_basis == MonitoringEvidenceBasisV1::CallerSupplied
            }
            MonitoringRevisionAssociationV1::NotPageInstant => {
                !direct_page
                    && self.observation.evidence_basis != MonitoringEvidenceBasisV1::CallerSupplied
            }
            MonitoringRevisionAssociationV1::Associated {
                origin,
                canonical_url_path,
                page_node_key,
                revision_id,
                delivery_key,
                verification_key,
                candidate_hash,
                html_sha256,
                confirmed_from_utc_seconds,
            } => {
                direct_page
                    && origin.starts_with("https://")
                    && !origin.ends_with('/')
                    && canonical_url_path.starts_with('/')
                    && !canonical_url_path.starts_with("//")
                    && format!("{origin}{canonical_url_path}") == request.identity.subject
                    && valid_label(page_node_key)
                    && valid_label(revision_id)
                    && [delivery_key, verification_key, candidate_hash, html_sha256]
                        .iter()
                        .all(|value| hash(value))
                    && *confirmed_from_utc_seconds > 0
                    && *confirmed_from_utc_seconds <= request.observed_at_utc_seconds
            }
            _ => direct_page,
        };
        if !valid {
            return Err(MonitoringFailureV1::EvidenceInvalid);
        }
        Ok(())
    }
}

pub struct ResolveMonitoringRevisionV1;

impl Operation for ResolveMonitoringRevisionV1 {
    type Input = MonitoringRevisionRequestV1;
    type Output = MonitoringRevisionObservationV1;
    type Failure = MonitoringFailureV1;

    fn contract() -> OperationContract {
        contract(
            "monitoring.revision.resolve",
            "monitoring.revision.request",
            "monitoring.revision.observation",
            "postgres.monitoring.query",
        )
    }
}

pub struct PersistMonitoringObservationsV1;

impl Operation for PersistMonitoringObservationsV1 {
    type Input = MonitoringPersistRequestV1;
    type Output = MonitoringPersistReceiptV1;
    type Failure = MonitoringFailureV1;

    fn contract() -> OperationContract {
        contract(
            "monitoring.observations.persist",
            "monitoring.observations.persist_request",
            "monitoring.observations.persist_receipt",
            "postgres.monitoring.persist",
        )
    }
}

pub struct QueryMonitoringObservationsV1;

impl Operation for QueryMonitoringObservationsV1 {
    type Input = MonitoringQueryRequestV1;
    type Output = MonitoringObservationPageV1;
    type Failure = MonitoringFailureV1;

    fn contract() -> OperationContract {
        contract(
            "monitoring.observations.query",
            "monitoring.observations.query_request",
            "monitoring.observations.page",
            "postgres.monitoring.query",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_require_a_safe_integer_in_storage_and_series() {
        use MonitoringMetricV1::*;
        for metric in [
            SearchConsoleClicks,
            SearchConsoleImpressions,
            AnalyticsSessions,
            AnalyticsUsers,
            DataForSeoMonthlySearches,
        ] {
            assert!(metric.accepts(9_007_199_254_740_991.0));
            assert!(!metric.accepts(9_007_199_254_740_992.0));
            assert!(!metric.accepts(3.5));
            assert!(metric.accepts(0.0));
        }
        assert!(SearchConsolePosition.accepts(2.5));
    }

    #[test]
    fn monitoring_failure_diagnostics_preserve_public_codes() {
        use operation_protocol::owner_failure_diagnostic::{
            OwnerFailureDiagnosticV1, PublicOwnerFailure,
        };

        for (failure, code) in [
            (
                MonitoringFailureV1::InvalidInput,
                "monitoring.invalid_input",
            ),
            (MonitoringFailureV1::WireInvalid, "monitoring.wire_invalid"),
            (
                MonitoringFailureV1::AdmissionDenied,
                "monitoring.admission_denied",
            ),
            (
                MonitoringFailureV1::GovernancePending,
                "monitoring.governance_pending",
            ),
            (
                MonitoringFailureV1::ConflictingMeasurement,
                "monitoring.conflicting_measurement",
            ),
            (
                MonitoringFailureV1::DatabaseUnavailable,
                "monitoring.database_unavailable",
            ),
            (
                MonitoringFailureV1::EvidenceInvalid,
                "monitoring.evidence_invalid",
            ),
            (
                MonitoringFailureV1::ResultTooLarge,
                "monitoring.result_too_large",
            ),
            (
                MonitoringFailureV1::OwnerNotInstalled,
                "monitoring.owner_not_installed",
            ),
        ] {
            assert_eq!(failure.to_string(), code);
            let diagnostic =
                OwnerFailureDiagnosticV1::from_temporal_message(&failure.temporal_message())
                    .unwrap();
            assert_eq!(diagnostic.code, code);
            assert_eq!(diagnostic.item_index, None);
        }
    }

    fn request() -> MonitoringPersistRequestV1 {
        MonitoringPersistRequestV1 {
            scope: ObservationScopeV1 {
                tenant_id: "tenant".into(),
                context_key: "context".into(),
            },
            identity: MonitoringSeriesIdentityV1 {
                subject: "https://example.test/".into(),
                segment: "all".into(),
                metric: MonitoringMetricV1::SearchConsolePosition,
            },
            measurements: vec![MonitoringMeasurementV1 {
                sample: MonitoringSampleV1 {
                    observed_at_utc_seconds: 100,
                    value: 3.5,
                },
                declared_source_reference: None,
                provider_source: None,
            }],
        }
    }

    #[test]
    fn paid_projection_requires_exact_locator_and_month() {
        let mut input = DataForSeoProjectionRequestV1 {
            scope: request().scope,
            source_run_id: "00000000-0000-0000-0000-000000000001".into(),
            source_dispatch_key: "a".repeat(64),
            selection: DataForSeoProjectionSelectionV1::MonthlyDemand {
                keyword: "kitchen".into(),
                year: 2026,
                month: 10,
            },
        };
        assert!(input.validate("tenant").is_ok());
        assert!(input.validate("foreign").is_err());
        input.source_run_id = "x".repeat(36);
        assert!(input.validate("tenant").is_err());
        input.source_run_id = "00000000-0000-0000-0000-000000000001".into();
        input.selection = DataForSeoProjectionSelectionV1::MonthlyDemand {
            keyword: "kitchen".into(),
            year: 2026,
            month: 13,
        };
        assert!(input.validate("tenant").is_err());
        assert!(input.validate_output(&request()).is_err());
    }

    #[test]
    fn revision_association_requires_direct_provider_sample_and_exact_page() {
        let mut input = request();
        input.identity.metric = MonitoringMetricV1::HttpProbeAvailability;
        input.identity.segment = "https_probe".into();
        input.measurements[0].sample.value = 1.0;
        input.measurements[0].provider_source = Some(MonitoringProviderSourceV1::HttpProbe {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
            receipt_sha256: "b".repeat(64),
        });
        let request = MonitoringRevisionRequestV1 {
            scope: input.scope,
            identity: input.identity,
            observed_at_utc_seconds: 100,
        };
        let association = MonitoringRevisionAssociationV1::Associated {
            origin: "https://example.test".into(),
            canonical_url_path: "/".into(),
            page_node_key: "page".into(),
            revision_id: "revision".into(),
            delivery_key: "c".repeat(64),
            verification_key: "d".repeat(64),
            candidate_hash: "e".repeat(64),
            html_sha256: "f".repeat(64),
            confirmed_from_utc_seconds: 90,
        };
        let mut result = MonitoringRevisionObservationV1 {
            request: request.clone(),
            observation: MonitoringStoredObservationV1 {
                measurement: input.measurements.remove(0),
                evidence_basis: MonitoringEvidenceBasisV1::ConfirmedHttpProbe,
                stored_at_utc_seconds: 200,
                first_dispatch_key: "a".repeat(64),
            },
            association: association.clone(),
        };
        assert!(result.validate_for(&request).is_ok());
        if let MonitoringRevisionAssociationV1::Associated {
            canonical_url_path, ..
        } = &mut result.association
        {
            *canonical_url_path = "/other".into();
        }
        assert!(result.validate_for(&request).is_err());
        result.association = association.clone();
        if let MonitoringRevisionAssociationV1::Associated {
            confirmed_from_utc_seconds,
            ..
        } = &mut result.association
        {
            *confirmed_from_utc_seconds = 101;
        }
        assert!(result.validate_for(&request).is_err());
        result.association = MonitoringRevisionAssociationV1::UncertainTransition;
        assert!(result.validate_for(&request).is_ok());
        result.observation.measurement.provider_source = None;
        result.observation.evidence_basis = MonitoringEvidenceBasisV1::CallerSupplied;
        result.association = association;
        assert!(result.validate_for(&request).is_err());
        result.association = MonitoringRevisionAssociationV1::UnconfirmedObservation;
        assert!(result.validate_for(&request).is_ok());
    }

    #[test]
    fn exact_scope_and_metric_rules_for_storage() {
        let mut input = request();
        assert!(input.validate("tenant").is_ok());
        assert!(input.validate("foreign").is_err());
        input.measurements[0].sample.value = 0.5;
        assert!(input.validate("tenant").is_err());
        input.measurements[0].sample.value = 3.5;
        input.measurements.push(input.measurements[0].clone());
        assert!(input.validate("tenant").is_err());
        assert_ne!(
            PersistMonitoringObservationsV1::contract().effects,
            QueryMonitoringObservationsV1::contract().effects,
        );
    }

    #[test]
    fn provider_locator_is_typed_and_cannot_relabel_caller_evidence() {
        let mut input = request();
        input.identity.metric = MonitoringMetricV1::HttpProbeAvailability;
        input.identity.segment = "https_probe".into();
        input.measurements[0].sample.value = 0.0;
        input.measurements[0].provider_source = Some(MonitoringProviderSourceV1::HttpProbe {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
            receipt_sha256: "b".repeat(64),
        });
        assert!(input.validate("tenant").is_ok());
        let mut row = MonitoringStoredObservationV1 {
            measurement: input.measurements[0].clone(),
            evidence_basis: MonitoringEvidenceBasisV1::CallerSupplied,
            stored_at_utc_seconds: 200,
            first_dispatch_key: "c".repeat(64),
        };
        assert!(!row.valid_for(&input.identity));
        row.evidence_basis = MonitoringEvidenceBasisV1::ConfirmedHttpProbe;
        assert!(row.valid_for(&input.identity));
        row.measurement.provider_source = None;
        assert!(!row.valid_for(&input.identity));
        input.measurements[0].declared_source_reference = Some("untrusted".into());
        assert!(input.validate("tenant").is_err());
        input.measurements[0].declared_source_reference = None;
        input.identity.segment = "all".into();
        assert!(input.validate("tenant").is_err());
        input.identity.segment = "https_probe".into();
        input.identity.metric = MonitoringMetricV1::SearchConsoleClicks;
        assert!(input.validate("tenant").is_err());
    }

    #[test]
    fn pagespeed_source_requires_a_lighthouse_metric_and_segment() {
        let mut input = request();
        input.identity.metric = MonitoringMetricV1::LighthousePerformanceRatio;
        input.identity.segment = "lighthouse:mobile:13.0.0:locale=".into();
        input.measurements[0].sample.value = 0.0;
        input.measurements[0].provider_source = Some(MonitoringProviderSourceV1::GooglePageSpeed {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
            output_hash: "b".repeat(64),
        });
        assert!(input.validate("tenant").is_ok());
        let row = &input.measurements[0];
        assert_eq!(
            row.expected_evidence_basis(),
            MonitoringEvidenceBasisV1::ConfirmedGooglePageSpeed
        );
        input.identity.metric = MonitoringMetricV1::CruxLcpMs;
        assert!(input.validate("tenant").is_err());
        input.identity.metric = MonitoringMetricV1::LighthousePerformanceRatio;
        input.identity.segment = "https_probe".into();
        assert!(input.validate("tenant").is_err());
    }

    #[test]
    fn crux_source_requires_valid_calendar_period_and_field_metric() {
        let mut input = request();
        input.identity.metric = MonitoringMetricV1::CruxCls;
        input.identity.segment = "crux:p75:origin:phone".into();
        input.measurements[0].sample.value = 0.042;
        let source = |start: &str, end: &str| MonitoringProviderSourceV1::GoogleCrux {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
            output_hash: "b".repeat(64),
            collection_start_date: start.into(),
            collection_end_date: end.into(),
        };
        input.measurements[0].provider_source = Some(source("2028-02-29", "2028-03-27"));
        assert!(input.validate("tenant").is_ok());
        assert_eq!(
            input.measurements[0].expected_evidence_basis(),
            MonitoringEvidenceBasisV1::ConfirmedGoogleCrux
        );
        for (start, end) in [
            ("2026-02-29", "2026-03-27"),
            ("2026-11-31", "2026-12-27"),
            ("2026-12-01", "2026-11-30"),
            ("2026-1-01", "2026-01-28"),
        ] {
            input.measurements[0].provider_source = Some(source(start, end));
            assert!(input.validate("tenant").is_err());
        }
        input.measurements[0].provider_source = Some(source("2026-10-01", "2026-10-28"));
        input.identity.segment = "lighthouse:mobile:13.0.0:locale=".into();
        assert!(input.validate("tenant").is_err());
    }

    #[test]
    fn google_report_locators_preserve_calendar_period_and_coverage() {
        let mut input = request();
        input.identity.segment = "gsc:total:web:by_property:days=7".into();
        let period = MonitoringReportPeriodV1 {
            start_date: "2026-10-01".into(),
            end_date: "2026-10-07".into(),
        };
        let row = &mut input.measurements[0];
        row.provider_source = Some(MonitoringProviderSourceV1::GoogleSearchConsole {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
            output_hash: "b".repeat(64),
            period: period.clone(),
        });
        assert!(input.validate("tenant").is_ok());
        input.identity.subject = "ga4:123".into();
        input.identity.segment =
            "ga4:total:Europe/Warsaw:days=7:sampled=unknown:thresholded=false:other=unknown".into();
        input.identity.metric = MonitoringMetricV1::AnalyticsUsers;
        input.measurements[0].sample.value = 42.0;
        input.measurements[0].provider_source = Some(MonitoringProviderSourceV1::GoogleAnalytics {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
            output_hash: "b".repeat(64),
            period,
            coverage: MonitoringAnalyticsCoverageV1 {
                time_zone: "Europe/Warsaw".into(),
                sampled: None,
                subject_to_thresholding: Some(false),
                data_loss_from_other_row: None,
            },
        });
        assert!(input.validate("tenant").is_ok());
        assert_eq!(
            input.measurements[0].expected_evidence_basis(),
            MonitoringEvidenceBasisV1::ConfirmedGoogleAnalytics
        );
        input.identity.metric = MonitoringMetricV1::SearchConsoleClicks;
        assert!(input.validate("tenant").is_err());
    }

    #[test]
    fn dataforseo_rank_is_not_an_average_or_missing_rank() {
        let mut input = request();
        input.identity.metric = MonitoringMetricV1::DataForSeoOrganicRank;
        input.identity.segment = "dataforseo:organic:2840:en:depth=10:keyword=kitchen".into();
        input.measurements[0].provider_source = Some(MonitoringProviderSourceV1::DataForSeoSerp {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
            provider_response_hash: "b".repeat(64),
        });
        for value in [0.0, 1.5, 101.0] {
            input.measurements[0].sample.value = value;
            assert!(input.validate("tenant").is_err());
        }
        input.measurements[0].sample.value = 1.0;
        assert!(input.validate("tenant").is_ok());
        assert_eq!(
            input.measurements[0].expected_evidence_basis(),
            MonitoringEvidenceBasisV1::ConfirmedDataForSeoSerp
        );
        input.identity.metric = MonitoringMetricV1::SearchConsolePosition;
        assert!(input.validate("tenant").is_err());
    }

    #[test]
    fn demand_month_preserves_zero_and_rejects_fractional_counts() {
        let mut input = request();
        input.identity.subject = "kitchen".into();
        input.identity.segment = "dataforseo:demand:2840:en:partners=false:2026-10".into();
        input.identity.metric = MonitoringMetricV1::DataForSeoMonthlySearches;
        let row = &mut input.measurements[0];
        row.provider_source = Some(MonitoringProviderSourceV1::DataForSeoDemand {
            run_id: "00000000-0000-0000-0000-000000000001".into(),
            dispatch_key: "a".repeat(64),
            provider_response_hash: "b".repeat(64),
            normalized_hash: "c".repeat(64),
            year: 2026,
            month: 10,
        });
        row.sample.value = 0.0;
        assert!(input.validate("tenant").is_ok());
        assert_eq!(
            input.measurements[0].expected_evidence_basis(),
            MonitoringEvidenceBasisV1::ConfirmedDataForSeoDemand
        );
        input.measurements[0].sample.value = 1.5;
        assert!(input.validate("tenant").is_err());
        input.measurements[0].sample.value = 9_007_199_254_740_992.0;
        assert!(input.validate("tenant").is_err());
    }

    #[test]
    fn sample_and_window_share_positive_utc_invariant() {
        let mut input = request();
        for timestamp in [-1, 0] {
            input.measurements[0].sample.observed_at_utc_seconds = timestamp;
            assert!(!input.measurements[0]
                .sample
                .valid_for(input.identity.metric));
            assert!(input.validate("tenant").is_err());
            assert!(!valid_observation_window(timestamp, 200));
        }
        assert!(!valid_observation_window(200, 200));
        assert!(valid_observation_window(1, 200));
    }

    #[test]
    fn receipt_and_pagination_reject_forged_records() {
        let input = request();
        let key = "a".repeat(64);
        let row = MonitoringStoredObservationV1 {
            measurement: input.measurements[0].clone(),
            evidence_basis: MonitoringEvidenceBasisV1::CallerSupplied,
            stored_at_utc_seconds: 200,
            first_dispatch_key: key.clone(),
        };
        let mut receipt = MonitoringPersistReceiptV1 {
            request: input.clone(),
            dispatch_key: key.clone(),
            newly_inserted: 1,
            observations: vec![row.clone()],
        };
        assert!(receipt.validate_for(&input, &key).is_ok());
        receipt.newly_inserted = 0;
        assert!(receipt.validate_for(&input, &key).is_err());
        let query = MonitoringQueryRequestV1 {
            scope: input.scope,
            identity: input.identity,
            start_utc_seconds: 1,
            end_utc_seconds: 200,
            page: MonitoringPageRequestV1 {
                after_utc_seconds: None,
                limit: 1,
            },
        };
        let mut page = MonitoringObservationPageV1 {
            request: query.clone(),
            observed_at_utc_seconds: 300,
            observations: vec![row],
            next_after_utc_seconds: Some(100),
        };
        assert!(page.validate_for(&query).is_ok());
        page.next_after_utc_seconds = Some(99);
        assert!(page.validate_for(&query).is_err());
    }
}
