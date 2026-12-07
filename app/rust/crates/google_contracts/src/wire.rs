//! Exact Google REST request preparation. No credentials, transport,
//! caller-selected endpoints or authority in this provider-owned layer.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialClass {
    SearchConsoleRead,
    SearchConsoleWrite,
    AnalyticsRead,
    PageSpeedKey,
    CruxKey,
}

#[derive(Debug)]
pub struct PreparedGoogleCall {
    method: HttpMethod,
    endpoint: Url,
    body: Option<Vec<u8>>,
    credential: CredentialClass,
}

impl PreparedGoogleCall {
    pub fn method(&self) -> HttpMethod {
        self.method
    }

    pub fn endpoint(&self) -> &Url {
        &self.endpoint
    }

    pub fn body(&self) -> Option<&[u8]> {
        self.body.as_deref()
    }

    pub fn credential_class(&self) -> CredentialClass {
        self.credential
    }
}

fn endpoint(base: &str, path: &[&str]) -> Result<Url, Failure> {
    let mut url = Url::parse(base).map_err(|_| Failure::InvalidInput)?;
    url.path_segments_mut()
        .map_err(|_| Failure::InvalidInput)?
        .pop_if_empty()
        .extend(path.iter().copied());
    Ok(url)
}

fn body<T: Serialize>(value: &T) -> Result<Option<Vec<u8>>, Failure> {
    serde_json::to_vec(value)
        .map(Some)
        .map_err(|_| Failure::InvalidInput)
}

macro_rules! names {
    ($ty:ident, $name:ident, {$($variant:ident => $wire:literal),+ $(,)?}) => {
        pub(super) fn $name(value: $ty) -> &'static str {
            match value {
                $($ty::$variant => $wire),+
            }
        }
    };
}

names!(SearchTypeV1, search_type, {
    Web => "web", Image => "image", Video => "video", News => "news",
    Discover => "discover", GoogleNews => "googleNews"
});
names!(SearchDimensionV1, dimension, {
    Date => "date", Query => "query", Page => "page", Country => "country",
    Device => "device", SearchAppearance => "searchAppearance", Hour => "hour"
});
names!(SearchFilterOperatorV1, filter_operator, {
    Equals => "equals", NotEquals => "notEquals", Contains => "contains",
    NotContains => "notContains", IncludingRegex => "includingRegex",
    ExcludingRegex => "excludingRegex"
});
names!(SearchAggregationV1, aggregation, {
    Auto => "auto", ByPage => "byPage", ByProperty => "byProperty",
    ByNewsShowcasePanel => "byNewsShowcasePanel"
});
names!(SearchDataStateV1, data_state, {
    Final => "final", All => "all", HourlyAll => "hourly_all"
});
names!(PageSpeedStrategyV1, strategy, {Mobile => "mobile", Desktop => "desktop"});
names!(LighthouseCategoryV1, category, {
    Performance => "performance", Accessibility => "accessibility",
    BestPractices => "best-practices", Seo => "seo"
});
names!(CruxFormFactorV1, form_factor, {
    Phone => "PHONE", Desktop => "DESKTOP", Tablet => "TABLET"
});
names!(CruxMetricV1, crux_metric, {
    LargestContentfulPaint => "largest_contentful_paint",
    InteractionToNextPaint => "interaction_to_next_paint",
    CumulativeLayoutShift => "cumulative_layout_shift",
    FirstContentfulPaint => "first_contentful_paint",
    ExperimentalTimeToFirstByte => "experimental_time_to_first_byte"
});

const GSC: &str = "https://www.googleapis.com/webmasters/v3/sites/";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Filter<'a> {
    dimension: &'static str,
    operator: &'static str,
    expression: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FilterGroup<'a> {
    group_type: &'static str,
    filters: Vec<Filter<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceBody<'a> {
    start_date: &'a str,
    end_date: &'a str,
    #[serde(rename = "type")]
    search_type: &'static str,
    dimensions: Vec<&'static str>,
    dimension_filter_groups: Vec<FilterGroup<'a>>,
    aggregation_type: &'static str,
    data_state: &'static str,
    start_row: u32,
    row_limit: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InspectionBody<'a> {
    site_url: String,
    inspection_url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    language_code: Option<&'a str>,
}

#[derive(Serialize)]
struct Name<'a> {
    name: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Dates<'a> {
    start_date: &'a str,
    end_date: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AnalyticsBody<'a> {
    date_ranges: [Dates<'a>; 1],
    dimensions: Vec<Name<'a>>,
    metrics: Vec<Name<'a>>,
    // The provider defines these as int64 JSON strings.
    offset: String,
    limit: String,
    return_property_quota: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CruxBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    form_factor: Option<&'static str>,
    metrics: Vec<&'static str>,
}

#[derive(Debug, Clone)]
pub enum GoogleCommand {
    SearchPerformance(SearchPerformanceRequestV1),
    InspectUrl(InspectUrlRequestV1),
    ListSitemaps(ListSitemapsRequestV1),
    SubmitSitemap(SubmitSitemapRequestV1),
    AnalyticsReport(AnalyticsReportRequestV1),
    PageSpeed(PageSpeedRequestV1),
    Crux(CruxRequestV1),
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Failure> {
    if bytes.len() > operation_protocol::DAG_MAX_INPUT_BYTES {
        return Err(Failure::InvalidInput);
    }
    serde_json::from_slice(bytes).map_err(|_| Failure::InvalidInput)
}

impl GoogleCommand {
    /// Decode only the canonical operation ID and revision. The eventual
    /// owner must authenticate these against exact Temporal History.
    pub fn decode(operation: &OperationRef, bytes: &[u8]) -> Result<Self, Failure> {
        if operation.revision != 1 {
            return Err(Failure::InvalidInput);
        }
        let command = match operation.id.as_str() {
            "google.search_console.performance.query" => Self::SearchPerformance(decode(bytes)?),
            "google.search_console.url_inspection.inspect" => Self::InspectUrl(decode(bytes)?),
            "google.search_console.sitemaps.list" => Self::ListSitemaps(decode(bytes)?),
            "google.search_console.sitemap.submit" => Self::SubmitSitemap(decode(bytes)?),
            "google.analytics_data.report.query" => Self::AnalyticsReport(decode(bytes)?),
            "google.pagespeed.audit" => Self::PageSpeed(decode(bytes)?),
            "google.crux.metrics.query" => Self::Crux(decode(bytes)?),
            _ => return Err(Failure::InvalidInput),
        };
        command.validate()?;
        Ok(command)
    }

    pub fn contract(&self) -> OperationContract {
        match self {
            Self::SearchPerformance(_) => SearchPerformanceV1::contract(),
            Self::InspectUrl(_) => InspectUrlV1::contract(),
            Self::ListSitemaps(_) => ListSitemapsV1::contract(),
            Self::SubmitSitemap(_) => SubmitSitemapV1::contract(),
            Self::AnalyticsReport(_) => AnalyticsReportV1::contract(),
            Self::PageSpeed(_) => PageSpeedAuditV1::contract(),
            Self::Crux(_) => CruxMetricsV1::contract(),
        }
    }

    pub fn validate(&self) -> Result<(), Failure> {
        match self {
            Self::SearchPerformance(input) => input.validate(),
            Self::InspectUrl(input) => input.validate(),
            Self::ListSitemaps(input) => input.validate(),
            Self::SubmitSitemap(input) => input.validate(),
            Self::AnalyticsReport(input) => input.validate(),
            Self::PageSpeed(input) => input.validate(),
            Self::Crux(input) => input.validate(),
        }
    }

    pub fn canonical_input(&self) -> Result<Vec<u8>, Failure> {
        let bytes = match self {
            Self::SearchPerformance(input) => serde_json::to_vec(input),
            Self::InspectUrl(input) => serde_json::to_vec(input),
            Self::ListSitemaps(input) => serde_json::to_vec(input),
            Self::SubmitSitemap(input) => serde_json::to_vec(input),
            Self::AnalyticsReport(input) => serde_json::to_vec(input),
            Self::PageSpeed(input) => serde_json::to_vec(input),
            Self::Crux(input) => serde_json::to_vec(input),
        };
        bytes.map_err(|_| Failure::InvalidInput)
    }

    /// Does not grant admission, select credentials or execute a request.
    pub fn prepare(&self) -> Result<PreparedGoogleCall, Failure> {
        self.validate()?;
        let (method, endpoint, body, credential) = match self {
            Self::SearchPerformance(input) => {
                let filters = input
                    .filters
                    .iter()
                    .map(|filter| Filter {
                        dimension: dimension(filter.dimension),
                        operator: filter_operator(filter.operator),
                        expression: &filter.expression,
                    })
                    .collect::<Vec<_>>();
                let groups = if filters.is_empty() {
                    Vec::new()
                } else {
                    vec![FilterGroup {
                        group_type: "and",
                        filters,
                    }]
                };
                (
                    HttpMethod::Post,
                    endpoint(
                        GSC,
                        &[&input.property.provider_id()?, "searchAnalytics", "query"],
                    )?,
                    body(&PerformanceBody {
                        start_date: &input.dates.start_date,
                        end_date: &input.dates.end_date,
                        search_type: search_type(input.search_type),
                        dimensions: input.dimensions.iter().copied().map(dimension).collect(),
                        dimension_filter_groups: groups,
                        aggregation_type: aggregation(input.aggregation),
                        data_state: data_state(input.data_state),
                        start_row: input.start_row,
                        row_limit: input.row_limit,
                    })?,
                    CredentialClass::SearchConsoleRead,
                )
            }
            Self::InspectUrl(input) => (
                HttpMethod::Post,
                endpoint(
                    "https://searchconsole.googleapis.com/v1/",
                    &["urlInspection", "index:inspect"],
                )?,
                body(&InspectionBody {
                    site_url: input.property.provider_id()?,
                    inspection_url: &input.inspection_url,
                    language_code: input.language_code.as_deref(),
                })?,
                CredentialClass::SearchConsoleRead,
            ),
            Self::ListSitemaps(input) => {
                let mut url = endpoint(GSC, &[&input.property.provider_id()?, "sitemaps"])?;
                if let Some(index) = &input.sitemap_index {
                    url.query_pairs_mut().append_pair("sitemapIndex", index);
                }
                (
                    HttpMethod::Get,
                    url,
                    None,
                    CredentialClass::SearchConsoleRead,
                )
            }
            Self::SubmitSitemap(input) => (
                HttpMethod::Put,
                endpoint(
                    GSC,
                    &[
                        &input.property.provider_id()?,
                        "sitemaps",
                        &input.sitemap_url,
                    ],
                )?,
                None,
                CredentialClass::SearchConsoleWrite,
            ),
            Self::AnalyticsReport(input) => (
                HttpMethod::Post,
                endpoint(
                    "https://analyticsdata.googleapis.com/v1beta/properties/",
                    &[&format!("{}:runReport", input.property_id)],
                )?,
                body(&AnalyticsBody {
                    date_ranges: [Dates {
                        start_date: &input.dates.start_date,
                        end_date: &input.dates.end_date,
                    }],
                    dimensions: input
                        .dimensions
                        .iter()
                        .map(|d| Name { name: &d.0 })
                        .collect(),
                    metrics: input.metrics.iter().map(|m| Name { name: &m.0 }).collect(),
                    offset: input.offset.to_string(),
                    limit: input.limit.to_string(),
                    return_property_quota: true,
                })?,
                CredentialClass::AnalyticsRead,
            ),
            Self::PageSpeed(input) => {
                let mut url = endpoint(
                    "https://www.googleapis.com/pagespeedonline/v5/",
                    &["runPagespeed"],
                )?;
                {
                    let mut query = url.query_pairs_mut();
                    query.append_pair("url", &input.url);
                    query.append_pair("strategy", strategy(input.strategy));
                    for item in &input.categories {
                        query.append_pair("category", category(*item));
                    }
                    if let Some(locale) = &input.locale {
                        query.append_pair("locale", locale);
                    }
                }
                (HttpMethod::Get, url, None, CredentialClass::PageSpeedKey)
            }
            Self::Crux(input) => {
                let (origin, url) = match &input.target {
                    CruxTargetV1::Url { url } => (None, Some(url.as_str())),
                    CruxTargetV1::Origin { origin } => (Some(origin.as_str()), None),
                };
                (
                    HttpMethod::Post,
                    endpoint(
                        "https://chromeuxreport.googleapis.com/v1/",
                        &["records:queryRecord"],
                    )?,
                    body(&CruxBody {
                        origin,
                        url,
                        form_factor: input.form_factor.map(form_factor),
                        metrics: input.metrics.iter().copied().map(crux_metric).collect(),
                    })?,
                    CredentialClass::CruxKey,
                )
            }
        };
        Ok(PreparedGoogleCall {
            method,
            endpoint,
            body,
            credential,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn property() -> SearchPropertyV1 {
        SearchPropertyV1::UrlPrefix {
            url: "https://example.org/store/".into(),
        }
    }

    #[test]
    fn sitemap_mutation_is_exact_empty_put_and_separately_credentialed() {
        let command = GoogleCommand::SubmitSitemap(SubmitSitemapRequestV1 {
            property: property(),
            sitemap_url: "https://example.org/store/sitemap.xml".into(),
        });
        let call = command.prepare().unwrap();
        assert_eq!(call.method(), HttpMethod::Put);
        assert_eq!(call.credential_class(), CredentialClass::SearchConsoleWrite);
        assert_eq!(call.endpoint().host_str(), Some("www.googleapis.com"));
        assert_eq!(
            call.endpoint().path(),
            "/webmasters/v3/sites/https:%2F%2Fexample.org%2Fstore%2F/sitemaps/https:%2F%2Fexample.org%2Fstore%2Fsitemap.xml"
        );
        assert!(call.endpoint().query().is_none());
        assert!(call.body().is_none());
        let command = GoogleCommand::ListSitemaps(ListSitemapsRequestV1 {
            property: property(),
            sitemap_index: None,
        });
        let call = command.prepare().unwrap();
        assert_eq!(call.method(), HttpMethod::Get);
        assert_eq!(call.credential_class(), CredentialClass::SearchConsoleRead);
        assert!(call.body().is_none());
    }

    #[test]
    fn crux_uses_provider_names_not_contract_enum_serialization() {
        let command = GoogleCommand::Crux(CruxRequestV1 {
            target: CruxTargetV1::Origin {
                origin: "https://example.org".into(),
            },
            form_factor: Some(CruxFormFactorV1::Phone),
            metrics: BTreeSet::from([CruxMetricV1::LargestContentfulPaint]),
        });
        let call = command.prepare().unwrap();
        assert_eq!(call.method(), HttpMethod::Post);
        assert_eq!(call.credential_class(), CredentialClass::CruxKey);
        assert_eq!(
            call.endpoint().as_str(),
            "https://chromeuxreport.googleapis.com/v1/records:queryRecord"
        );
        assert_eq!(
            call.body().unwrap(),
            br#"{"origin":"https://example.org","formFactor":"PHONE","metrics":["largest_contentful_paint"]}"#
        );
        let encoded = command.canonical_input().unwrap();
        let decoded = GoogleCommand::decode(&command.contract().reference, &encoded).unwrap();
        assert_eq!(decoded.canonical_input().unwrap(), encoded);
    }

    #[test]
    fn page_speed_query_cannot_inject_provider_parameters() {
        let call = GoogleCommand::PageSpeed(PageSpeedRequestV1 {
            url: "https://example.org/?key=not-a-provider-key&strategy=desktop".into(),
            strategy: PageSpeedStrategyV1::Mobile,
            categories: BTreeSet::from([LighthouseCategoryV1::Performance]),
            locale: None,
        })
        .prepare()
        .unwrap();
        let query = call.endpoint().query_pairs().collect::<BTreeMap<_, _>>();
        assert_eq!(query.get("strategy").map(|s| s.as_ref()), Some("mobile"));
        assert!(!query.contains_key("key"));
        assert_eq!(query.len(), 3);
    }
}
