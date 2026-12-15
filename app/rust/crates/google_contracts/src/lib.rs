//! Pure Google provider contracts. No credential, HTTP, SQL or Temporal SDK.
//! These are candidate owner declarations, not installed capability grants.
use chrono::NaiveDate;
use operation_protocol::{
    ArtifactSchema, ArtifactTypeId, EffectId, IdempotencyPolicy, Operation, OperationContract,
    OperationId, OperationOwnerId, OperationRef, PortId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

pub mod response;
pub mod wire;

pub const OWNER_ID: &str = "google";
pub const MAX_ROWS: u32 = 25_000;
const MAX_SEARCH_FILTERS: usize = 32;
const MAX_ANALYTICS_DIMENSIONS: usize = 9;
const MAX_ANALYTICS_METRICS: usize = 10;
const MAX_ANALYTICS_ROWS: u32 = 250_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GoogleFailureV1 {
    InvalidInput,
    AdmissionDenied,
    CredentialUnavailable,
    QuotaExceeded,
    NoData,
    ProviderUnavailable,
    ProviderRejected,
    InvalidResponse,
    ResponseTooLarge,
    OutcomeUnknown,
    LedgerUnavailable,
}

impl operation_protocol::owner_failure_diagnostic::PublicOwnerFailure for GoogleFailureV1 {
    fn public_code(&self) -> &'static str {
        match self {
            Self::InvalidInput => "google.invalid_input",
            Self::AdmissionDenied => "google.admission_denied",
            Self::CredentialUnavailable => "google.credential_unavailable",
            Self::QuotaExceeded => "google.quota_exceeded",
            Self::NoData => "google.no_data",
            Self::ProviderUnavailable => "google.provider_unavailable",
            Self::ProviderRejected => "google.provider_rejected",
            Self::InvalidResponse => "google.invalid_response",
            Self::ResponseTooLarge => "google.response_too_large",
            Self::OutcomeUnknown => "google.outcome_unknown",
            Self::LedgerUnavailable => "google.ledger_unavailable",
        }
    }
}

impl std::fmt::Display for GoogleFailureV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use operation_protocol::owner_failure_diagnostic::PublicOwnerFailure;
        formatter.write_str(self.public_code())
    }
}

impl std::error::Error for GoogleFailureV1 {}

impl operation_protocol::OwnerFailureSchema for GoogleFailureV1 {
    const SCHEMA_ID: &'static str = "google.failure";
    const SCHEMA_REVISION: u32 = 1;
}

type Failure = GoogleFailureV1;

macro_rules! dto {
    ($name:ident { $($(#[$attr:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $($(#[$attr])* pub $field: $ty),* }
    };
}

dto!(DateRangeV1 {
    start_date: String,
    end_date: String,
});

impl DateRangeV1 {
    pub fn validate(&self) -> Result<(), Failure> {
        fn date(value: &str) -> Option<NaiveDate> {
            let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
            (date.format("%Y-%m-%d").to_string() == value).then_some(date)
        }
        let start = date(&self.start_date).ok_or(Failure::InvalidInput)?;
        let end = date(&self.end_date).ok_or(Failure::InvalidInput)?;
        if start > end {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SearchPropertyV1 {
    Domain { domain: String },
    UrlPrefix { url: String },
}

fn public_url(value: &str) -> Result<Url, Failure> {
    let url = Url::parse(value).map_err(|_| Failure::InvalidInput)?;
    if !matches!(url.scheme(), "http" | "https")
        || !matches!(url.host(), Some(url::Host::Domain(_)))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port().is_some()
        || value.len() > 4096
        || value.chars().any(char::is_control)
    {
        return Err(Failure::InvalidInput);
    }
    Ok(url)
}

impl SearchPropertyV1 {
    pub fn provider_id(&self) -> Result<String, Failure> {
        match self {
            Self::Domain { domain } => {
                let url = public_url(&format!("https://{domain}/"))?;
                if url.host_str() != Some(domain.as_str())
                    || !domain.contains('.')
                    || url.path() != "/"
                    || url.query().is_some()
                {
                    return Err(Failure::InvalidInput);
                }
                Ok(format!("sc-domain:{domain}"))
            }
            Self::UrlPrefix { url } => {
                let parsed = public_url(url)?;
                if parsed.query().is_some() || parsed.as_str() != url {
                    return Err(Failure::InvalidInput);
                }
                Ok(url.clone())
            }
        }
    }

    pub fn contains_url(&self, value: &str) -> Result<(), Failure> {
        self.provider_id()?;
        let target = public_url(value)?;
        let allowed = match self {
            Self::Domain { domain } => target
                .host_str()
                .is_some_and(|host| host == domain || host.ends_with(&format!(".{domain}"))),
            Self::UrlPrefix { url } => {
                let prefix = public_url(url)?;
                target.origin() == prefix.origin() && target.as_str().starts_with(url)
            }
        };
        if !allowed {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

macro_rules! choice {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
    };
}

choice!(SearchTypeV1 {
    Web,
    Image,
    Video,
    News,
    Discover,
    GoogleNews
});
choice!(SearchDimensionV1 {
    Date,
    Query,
    Page,
    Country,
    Device,
    SearchAppearance,
    Hour
});
choice!(SearchFilterOperatorV1 {
    Equals,
    NotEquals,
    Contains,
    NotContains,
    IncludingRegex,
    ExcludingRegex
});
choice!(SearchAggregationV1 {
    Auto,
    ByPage,
    ByProperty,
    ByNewsShowcasePanel
});
choice!(SearchDataStateV1 {
    Final,
    All,
    HourlyAll
});

dto!(SearchFilterV1 {
    dimension: SearchDimensionV1,
    operator: SearchFilterOperatorV1,
    expression: String,
});
dto!(SearchPerformanceRequestV1 {
    property: SearchPropertyV1,
    dates: DateRangeV1,
    search_type: SearchTypeV1,
    #[schemars(extend("uniqueItems" = true))]
    dimensions: Vec<SearchDimensionV1>,
    #[schemars(length(max = MAX_SEARCH_FILTERS))]
    filters: Vec<SearchFilterV1>,
    aggregation: SearchAggregationV1,
    data_state: SearchDataStateV1,
    start_row: u32,
    #[schemars(range(min = 1, max = MAX_ROWS))]
    row_limit: u32,
});
dto!(SearchPerformanceRowV1 {
    keys: Vec<String>,
    clicks: f64,
    impressions: f64,
    ctr: f64,
    position: f64,
});
dto!(ProviderEvidenceV1 {
    input_hash: String,
    response_hash: String,
    observed_at_utc: String,
    http_status: u16,
    source: ProviderSourceV1,
});
choice!(ProviderSourceV1 {
    GoogleResponse,
    FixtureOnly
});

dto!(SearchPerformanceObservationV1 {
    request: SearchPerformanceRequestV1,
    evidence: ProviderEvidenceV1,
    aggregation: SearchAggregationV1,
    first_incomplete_date: Option<String>,
    first_incomplete_hour: Option<String>,
    rows: Vec<SearchPerformanceRowV1>,
});

dto!(InspectUrlRequestV1 {
    property: SearchPropertyV1,
    inspection_url: String,
    language_code: Option<String>,
});
dto!(InspectUrlObservationV1 {
    request: InspectUrlRequestV1,
    evidence: ProviderEvidenceV1,
    inspection_result_link: Option<String>,
    index_status: Option<IndexStatusV1>,
    mobile_usability: Option<InspectionVerdictV1>,
    rich_results: Option<InspectionVerdictV1>,
});
dto!(InspectionVerdictV1 {
    verdict: Option<String>,
    issues: Vec<String>,
});
dto!(IndexStatusV1 {
    verdict: Option<String>,
    coverage_state: Option<String>,
    robots_txt_state: Option<String>,
    indexing_state: Option<String>,
    page_fetch_state: Option<String>,
    last_crawl_time: Option<String>,
    google_canonical: Option<String>,
    user_canonical: Option<String>,
    referring_urls: Vec<String>,
    sitemaps: Vec<String>,
});

dto!(ListSitemapsRequestV1 {
    property: SearchPropertyV1,
    sitemap_index: Option<String>,
});
dto!(SitemapContentV1 {
    content_type: String,
    submitted: Option<u64>,
    indexed: Option<u64>,
});
dto!(SitemapEntryV1 {
    path: String,
    last_submitted: Option<String>,
    last_downloaded: Option<String>,
    is_pending: bool,
    is_sitemap_index: bool,
    errors: u64,
    warnings: u64,
    contents: Vec<SitemapContentV1>,
});
dto!(ListSitemapsObservationV1 {
    request: ListSitemapsRequestV1,
    evidence: ProviderEvidenceV1,
    sitemaps: Vec<SitemapEntryV1>,
});
dto!(SubmitSitemapRequestV1 {
    property: SearchPropertyV1,
    sitemap_url: String,
});
/// A successful submission is NOT evidence that Google indexed the sitemap.
dto!(SubmitSitemapReceiptV1 {
    request: SubmitSitemapRequestV1,
    evidence: ProviderEvidenceV1,
});

/// Google publishes an extensible metric/dimension catalog including custom
/// definitions. Keep names typed and validate syntax; the provider validates
/// availability and compatibility for the admitted property.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct AnalyticsDimensionV1(pub String);
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct AnalyticsMetricV1(pub String);

dto!(AnalyticsReportRequestV1 {
    #[schemars(regex(pattern = "^[1-9][0-9]*$"))]
    property_id: String,
    dates: DateRangeV1,
    #[schemars(length(max = MAX_ANALYTICS_DIMENSIONS), extend("uniqueItems" = true))]
    dimensions: Vec<AnalyticsDimensionV1>,
    #[schemars(length(min = 1, max = MAX_ANALYTICS_METRICS), extend("uniqueItems" = true))]
    metrics: Vec<AnalyticsMetricV1>,
    offset: u64,
    #[schemars(range(min = 1, max = MAX_ANALYTICS_ROWS))]
    limit: u32,
});
dto!(AnalyticsMetricHeaderV1 {
    name: AnalyticsMetricV1,
    metric_type: String,
});
dto!(AnalyticsRowV1 {
    dimensions: Vec<String>,
    // Exact provider decimal strings, not lossy float conversion.
    metrics: Vec<String>,
});
dto!(AnalyticsReportObservationV1 {
    request: AnalyticsReportRequestV1,
    evidence: ProviderEvidenceV1,
    dimension_headers: Vec<AnalyticsDimensionV1>,
    metric_headers: Vec<AnalyticsMetricHeaderV1>,
    rows: Vec<AnalyticsRowV1>,
    row_count: u64,
    subject_to_thresholding: Option<bool>,
    data_loss_from_other_row: Option<bool>,
    sampled: Option<bool>,
    currency_code: Option<String>,
    time_zone: Option<String>,
});

choice!(PageSpeedStrategyV1 { Mobile, Desktop });
choice!(LighthouseCategoryV1 {
    Performance,
    Accessibility,
    BestPractices,
    Seo
});
dto!(PageSpeedRequestV1 {
    url: String,
    strategy: PageSpeedStrategyV1,
    #[schemars(length(min = 1))]
    categories: BTreeSet<LighthouseCategoryV1>,
    locale: Option<String>,
});
dto!(LighthouseCategoryScoreV1 {
    category: LighthouseCategoryV1,
    score: Option<f64>,
});
dto!(LighthouseAuditV1 {
    id: String,
    title: String,
    description: String,
    score: Option<f64>,
    score_display_mode: String,
    numeric_value: Option<f64>,
    numeric_unit: Option<String>,
});
dto!(PageSpeedObservationV1 {
    request: PageSpeedRequestV1,
    evidence: ProviderEvidenceV1,
    final_url: String,
    lighthouse_version: String,
    fetch_time: String,
    categories: Vec<LighthouseCategoryScoreV1>,
    audits: Vec<LighthouseAuditV1>,
});

choice!(CruxFormFactorV1 {
    Phone,
    Desktop,
    Tablet
});
choice!(CruxMetricV1 {
    LargestContentfulPaint,
    InteractionToNextPaint,
    CumulativeLayoutShift,
    FirstContentfulPaint,
    ExperimentalTimeToFirstByte
});
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CruxTargetV1 {
    Url { url: String },
    Origin { origin: String },
}
dto!(CruxRequestV1 {
    target: CruxTargetV1,
    form_factor: Option<CruxFormFactorV1>,
    #[schemars(length(min = 1))]
    metrics: BTreeSet<CruxMetricV1>,
});
dto!(CruxHistogramBinV1 {
    start: String,
    end: Option<String>,
    density: f64,
});
dto!(CruxMetricObservationV1 {
    metric: CruxMetricV1,
    // Preserve exact provider decimal precision (CLS may be a string).
    p75: Option<String>,
    histogram: Vec<CruxHistogramBinV1>,
});
dto!(CruxObservationV1 {
    request: CruxRequestV1,
    evidence: ProviderEvidenceV1,
    observed_target: CruxTargetV1,
    collection_period: DateRangeV1,
    metrics: Vec<CruxMetricObservationV1>,
});

fn bounded_text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn distinct<T: Ord>(values: &[T]) -> bool {
    values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

pub trait GoogleInputV1 {
    fn validate(&self) -> Result<(), Failure>;
}

impl GoogleInputV1 for SearchPerformanceRequestV1 {
    fn validate(&self) -> Result<(), Failure> {
        self.property.provider_id()?;
        self.dates.validate()?;
        if !(1..=MAX_ROWS).contains(&self.row_limit)
            || self.start_row.checked_add(self.row_limit).is_none()
            || !distinct(&self.dimensions)
            || self
                .filters
                .iter()
                .any(|f| !bounded_text(&f.expression, 4096))
            || self.filters.len() > MAX_SEARCH_FILTERS
            || (self.data_state == SearchDataStateV1::HourlyAll)
                != self.dimensions.contains(&SearchDimensionV1::Hour)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

impl GoogleInputV1 for InspectUrlRequestV1 {
    fn validate(&self) -> Result<(), Failure> {
        self.property.contains_url(&self.inspection_url)?;
        if self
            .language_code
            .as_ref()
            .is_some_and(|s| !bounded_text(s, 32))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

impl GoogleInputV1 for ListSitemapsRequestV1 {
    fn validate(&self) -> Result<(), Failure> {
        self.property.provider_id()?;
        if let Some(index) = &self.sitemap_index {
            self.property.contains_url(index)?;
        }
        Ok(())
    }
}

impl GoogleInputV1 for SubmitSitemapRequestV1 {
    fn validate(&self) -> Result<(), Failure> {
        self.property.contains_url(&self.sitemap_url)
    }
}

fn analytics_name(value: &str) -> bool {
    bounded_text(value, 256)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.'))
}

impl GoogleInputV1 for AnalyticsReportRequestV1 {
    fn validate(&self) -> Result<(), Failure> {
        self.dates.validate()?;
        if !self
            .property_id
            .parse::<u64>()
            .is_ok_and(|n| n > 0 && n.to_string() == self.property_id)
            || self.dimensions.len() > MAX_ANALYTICS_DIMENSIONS
            || !(1..=MAX_ANALYTICS_METRICS).contains(&self.metrics.len())
            || !distinct(&self.dimensions)
            || !distinct(&self.metrics)
            || self.dimensions.iter().any(|d| !analytics_name(&d.0))
            || self.metrics.iter().any(|m| !analytics_name(&m.0))
            || !(1..=MAX_ANALYTICS_ROWS).contains(&self.limit)
            || self.offset.checked_add(u64::from(self.limit)).is_none()
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

impl GoogleInputV1 for PageSpeedRequestV1 {
    fn validate(&self) -> Result<(), Failure> {
        public_url(&self.url)?;
        if self.categories.is_empty() || self.locale.as_ref().is_some_and(|s| !bounded_text(s, 32))
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

impl GoogleInputV1 for CruxRequestV1 {
    fn validate(&self) -> Result<(), Failure> {
        match &self.target {
            CruxTargetV1::Url { url } => {
                public_url(url)?;
            }
            CruxTargetV1::Origin { origin } => {
                let url = public_url(origin)?;
                if url.path() != "/" || url.query().is_some() {
                    return Err(Failure::InvalidInput);
                }
            }
        }
        if self.metrics.is_empty() {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

fn contract(operation: &str, input: &str, output: &str, effect: &str) -> OperationContract {
    OperationContract {
        reference: OperationRef {
            id: OperationId::from(operation),
            revision: 1,
        },
        owner: OperationOwnerId::from(OWNER_ID),
        inputs: BTreeMap::from([(
            PortId::from("input"),
            ArtifactSchema {
                id: ArtifactTypeId::from(input),
                revision: 1,
            },
        )]),
        outputs: BTreeMap::from([(
            PortId::from("output"),
            ArtifactSchema {
                id: ArtifactTypeId::from(output),
                revision: 1,
            },
        )]),
        invalidates: BTreeSet::new(),
        effects: BTreeSet::from([EffectId::from(effect)]),
        // No automatic resend until an exact durable provider receipt is
        // proven. The read operations also consume external API quota.
        idempotency: IdempotencyPolicy::AtMostOnce,
    }
}

pub struct SearchPerformanceV1;

impl Operation for SearchPerformanceV1 {
    type Input = SearchPerformanceRequestV1;
    type Output = SearchPerformanceObservationV1;
    type Failure = GoogleFailureV1;

    fn contract() -> OperationContract {
        contract(
            "google.search_console.performance.query",
            "google.search_console.performance.request",
            "google.search_console.performance.observation",
            "google.search_console.performance.read",
        )
    }
}

pub struct InspectUrlV1;

impl Operation for InspectUrlV1 {
    type Input = InspectUrlRequestV1;
    type Output = InspectUrlObservationV1;
    type Failure = GoogleFailureV1;

    fn contract() -> OperationContract {
        contract(
            "google.search_console.url_inspection.inspect",
            "google.search_console.url_inspection.request",
            "google.search_console.url_inspection.observation",
            "google.search_console.url_inspection.read",
        )
    }
}

pub struct ListSitemapsV1;

impl Operation for ListSitemapsV1 {
    type Input = ListSitemapsRequestV1;
    type Output = ListSitemapsObservationV1;
    type Failure = GoogleFailureV1;

    fn contract() -> OperationContract {
        contract(
            "google.search_console.sitemaps.list",
            "google.search_console.sitemaps.request",
            "google.search_console.sitemaps.observation",
            "google.search_console.sitemaps.read",
        )
    }
}

pub struct SubmitSitemapV1;

impl Operation for SubmitSitemapV1 {
    type Input = SubmitSitemapRequestV1;
    type Output = SubmitSitemapReceiptV1;
    type Failure = GoogleFailureV1;

    fn contract() -> OperationContract {
        contract(
            "google.search_console.sitemap.submit",
            "google.search_console.sitemap.submit_request",
            "google.search_console.sitemap.submit_receipt",
            "google.search_console.sitemap.submit",
        )
    }
}

pub struct AnalyticsReportV1;

impl Operation for AnalyticsReportV1 {
    type Input = AnalyticsReportRequestV1;
    type Output = AnalyticsReportObservationV1;
    type Failure = GoogleFailureV1;

    fn contract() -> OperationContract {
        contract(
            "google.analytics_data.report.query",
            "google.analytics_data.report.request",
            "google.analytics_data.report.observation",
            "google.analytics_data.report.read",
        )
    }
}

pub struct PageSpeedAuditV1;

impl Operation for PageSpeedAuditV1 {
    type Input = PageSpeedRequestV1;
    type Output = PageSpeedObservationV1;
    type Failure = GoogleFailureV1;

    fn contract() -> OperationContract {
        contract(
            "google.pagespeed.audit",
            "google.pagespeed.request",
            "google.pagespeed.observation",
            "google.pagespeed.audit",
        )
    }
}

pub struct CruxMetricsV1;

impl Operation for CruxMetricsV1 {
    type Input = CruxRequestV1;
    type Output = CruxObservationV1;
    type Failure = GoogleFailureV1;

    fn contract() -> OperationContract {
        contract(
            "google.crux.metrics.query",
            "google.crux.metrics.request",
            "google.crux.metrics.observation",
            "google.crux.metrics.read",
        )
    }
}

pub use wire::{candidate_catalog, candidate_contracts, candidate_schemas};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_property_scope_and_calendar_dates() {
        let domain = SearchPropertyV1::Domain {
            domain: "example.org".into(),
        };
        assert_eq!(domain.provider_id().unwrap(), "sc-domain:example.org");
        assert!(domain.contains_url("https://www.example.org/page").is_ok());
        assert!(domain.contains_url("https://notexample.org/page").is_err());
        assert!(domain
            .contains_url("https://example.org.evil.test/page")
            .is_err());
        assert!(domain
            .contains_url("https://user@example.org/page")
            .is_err());
        let prefix = SearchPropertyV1::UrlPrefix {
            url: "https://example.org/store/".into(),
        };
        assert!(prefix
            .contains_url("https://example.org/store/product")
            .is_ok());
        assert!(prefix
            .contains_url("https://example.org/stores/product")
            .is_err());
        assert!(prefix
            .contains_url("http://example.org/store/product")
            .is_err());
        assert!(DateRangeV1 {
            start_date: "2026-02-29".into(),
            end_date: "2026-03-01".into()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn report_and_measurement_schemas_expose_collection_limits() {
        let analytics = schemars::schema_for!(AnalyticsReportRequestV1);
        let fields = &analytics.as_value()["properties"];
        assert_eq!(fields["metrics"]["minItems"], 1);
        assert_eq!(fields["metrics"]["maxItems"], MAX_ANALYTICS_METRICS);
        assert_eq!(fields["dimensions"]["maxItems"], MAX_ANALYTICS_DIMENSIONS);
        assert_eq!(fields["dimensions"]["uniqueItems"], true);
        let search = schemars::schema_for!(SearchPerformanceRequestV1);
        assert_eq!(
            search.as_value()["properties"]["filters"]["maxItems"],
            MAX_SEARCH_FILTERS
        );
        let speed = schemars::schema_for!(PageSpeedRequestV1);
        let crux = schemars::schema_for!(CruxRequestV1);
        assert_eq!(speed.as_value()["properties"]["categories"]["minItems"], 1);
        assert_eq!(crux.as_value()["properties"]["metrics"]["minItems"], 1);
    }

    #[test]
    fn every_operation_has_distinct_ports_and_schema() {
        let entries = candidate_catalog().unwrap();
        assert_eq!(entries.len(), 7);
        let contracts = candidate_contracts();
        let schemas = candidate_schemas().unwrap();
        assert_eq!(
            entries,
            contracts.into_iter().zip(schemas).collect::<Vec<_>>()
        );
        for (contract, schema) in entries {
            assert_eq!(contract.owner.as_str(), OWNER_ID);
            assert_eq!(contract.idempotency, IdempotencyPolicy::AtMostOnce);
            schema.validate(&contract).unwrap();
            assert_eq!(
                wire::GoogleOperation::lookup(&contract.reference)
                    .unwrap()
                    .contract(),
                &contract
            );
            let mut unknown = contract.reference;
            unknown.revision += 1;
            assert!(matches!(
                wire::GoogleOperation::lookup(&unknown),
                Err(Failure::InvalidInput)
            ));
        }
    }
}
