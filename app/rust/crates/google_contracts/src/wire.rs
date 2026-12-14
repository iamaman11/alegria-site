//! Exact Google REST request preparation. No credentials, transport,
//! caller-selected endpoints or authority in this provider-owned layer.
use super::*;
use operation_protocol::{
    owner_schema_json::typed_owner_schema, OwnerSchemaErrorV3, PinnedOwnerOperationSchemaV3,
};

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

/// A single binding drives both catalog export and dispatch. No separate
/// strings for operation IDs, revisions, ports, or request/response types.
pub struct GoogleOperation {
    contract: OperationContract,
    schema: fn() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>,
    decode: fn(&[u8]) -> Result<GoogleCommand, Failure>,
}

impl GoogleOperation {
    pub fn lookup(operation: &OperationRef) -> Result<&'static Self, Failure> {
        let mut matches = OPERATIONS
            .iter()
            .filter(|entry| entry.contract.reference == *operation);
        let entry = matches.next().ok_or(Failure::InvalidInput)?;
        if matches.next().is_some() {
            return Err(Failure::InvalidInput);
        }
        Ok(entry)
    }

    pub fn contract(&self) -> &OperationContract {
        &self.contract
    }

    pub fn decode(&self, bytes: &[u8]) -> Result<GoogleCommand, Failure> {
        if bytes.len() > operation_protocol::DAG_MAX_INPUT_BYTES {
            return Err(Failure::InvalidInput);
        }
        let command = (self.decode)(bytes)?;
        command.validate()?;
        Ok(command)
    }
}

fn encode_result<T: Serialize>(value: &T) -> Result<Vec<u8>, Failure> {
    operation_protocol::enforce_json_budget(
        value,
        operation_protocol::DAG_MAX_RESULT_BYTES,
        "Google result",
    )
    .map_err(|_| Failure::ResponseTooLarge)?;
    serde_json::to_vec(value).map_err(|_| Failure::InvalidResponse)
}

macro_rules! google_operations {
    ($($variant:ident => $op:ty),+ $(,)?) => {
        #[derive(Debug, Clone)]
        pub enum GoogleCommand {
            $($variant(<$op as Operation>::Input)),+
        }

        #[derive(Debug)]
        pub enum GoogleResult {
            $($variant(<$op as Operation>::Output)),+
        }

        const COUNT: usize = [$(stringify!($variant)),+].len();
        static OPERATIONS: std::sync::LazyLock<[GoogleOperation; COUNT]> =
            std::sync::LazyLock::new(|| [$(GoogleOperation {
                contract: <$op>::contract(),
                schema: typed_owner_schema::<$op>,
                decode: |bytes| serde_json::from_slice(bytes)
                    .map(GoogleCommand::$variant).map_err(|_| Failure::InvalidInput),
            }),+]);

        impl GoogleCommand {
            pub fn contract(&self) -> OperationContract {
                match self { $(Self::$variant(_) => <$op>::contract()),+ }
            }

            pub fn validate(&self) -> Result<(), Failure> {
                match self { $(Self::$variant(input) => input.validate()),+ }
            }

            pub fn canonical_input(&self) -> Result<Vec<u8>, Failure> {
                match self { $(Self::$variant(input) => serde_json::to_vec(input)),+ }
                    .map_err(|_| Failure::InvalidInput)
            }
        }

        impl GoogleResult {
            pub fn encode(&self) -> Result<Vec<u8>, Failure> {
                match self { $(Self::$variant(value) => encode_result(value)),+ }
            }

            pub fn evidence(&self) -> &ProviderEvidenceV1 {
                match self { $(Self::$variant(value) => &value.evidence),+ }
            }

            pub(super) fn read(command: GoogleCommand, payload: &[u8]) -> Result<Self, Failure> {
                match command {
                    $(GoogleCommand::$variant(request) => {
                        let value: <$op as Operation>::Output = serde_json::from_slice(payload)
                            .map_err(|_| Failure::InvalidResponse)?;
                        if value.request != request {
                            return Err(Failure::InvalidResponse);
                        }
                        Ok(Self::$variant(value))
                    }),+
                }
            }
        }
    };
}

google_operations! {
    SearchPerformance => SearchPerformanceV1,
    InspectUrl => InspectUrlV1,
    ListSitemaps => ListSitemapsV1,
    SubmitSitemap => SubmitSitemapV1,
    AnalyticsReport => AnalyticsReportV1,
    PageSpeed => PageSpeedAuditV1,
    Crux => CruxMetricsV1,
}

pub fn candidate_contracts() -> [OperationContract; COUNT] {
    OPERATIONS.each_ref().map(|entry| entry.contract.clone())
}

pub fn candidate_schemas() -> Result<Vec<PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    OPERATIONS.iter().map(|entry| (entry.schema)()).collect()
}

pub fn candidate_catalog(
) -> Result<Vec<(OperationContract, PinnedOwnerOperationSchemaV3)>, OwnerSchemaErrorV3> {
    let mut catalog = operation_protocol::ContractCatalog::default();
    OPERATIONS
        .iter()
        .map(|entry| {
            catalog.register_contract(entry.contract.clone())?;
            let schema = (entry.schema)()?;
            schema.validate(&entry.contract)?;
            Ok((entry.contract.clone(), schema))
        })
        .collect()
}

impl GoogleCommand {
    pub fn decode(operation: &OperationRef, bytes: &[u8]) -> Result<Self, Failure> {
        GoogleOperation::lookup(operation)?.decode(bytes)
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
