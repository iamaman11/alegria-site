//! Deterministic conversion of an exact Web probe result into the existing
//! monitoring persistence contract. A locator is not provider authority:
//! the PostgreSQL owner must still verify the immutable Web receipt.
use editorial_core::owner_pure_operations::pure_contract;
use google_contracts::{
    CruxFormFactorV1, CruxMetricV1, CruxMetricsV1, CruxObservationV1, CruxTargetV1, GoogleInputV1,
    LighthouseCategoryV1, PageSpeedAuditV1, PageSpeedObservationV1, PageSpeedStrategyV1,
    ProviderEvidenceV1, ProviderSourceV1,
};
use operation_protocol::{
    decode_unique_schema_json, owner_content_hash, Operation, OperationContract, OperationRef,
    PortId, DAG_MAX_INPUT_BYTES,
};
use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use web_fetch_contracts::availability::{
    AvailabilityObservationV1, AvailabilityStatusV1, ObserveAvailabilityV1,
};

use planning_contracts::monitoring::{
    MonitoringFailureV1 as Failure, MonitoringMeasurementV1, MonitoringMetricV1,
    MonitoringPersistRequestV1, MonitoringProviderSourceV1, MonitoringSampleV1,
    MonitoringSeriesIdentityV1, ObservationScopeV1, PersistMonitoringObservationsV1,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HttpProbeMetricV1 {
    Availability,
    LatencyMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HttpProbeProjectionSelectionV1 {
    pub scope: ObservationScopeV1,
    pub metric: HttpProbeMetricV1,
}

/// The observation port must be Produced by the installed Web operation.
/// The selection is caller-authored; the receipt locator is not a port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HttpProbeProjectionInputV1 {
    pub selection: HttpProbeProjectionSelectionV1,
    pub observation: AvailabilityObservationV1,
}

pub struct ProjectHttpProbe;

impl Operation for ProjectHttpProbe {
    type Input = HttpProbeProjectionInputV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = pure_contract(
            "monitoring.projection.http_probe",
            "monitoring.projection.http_probe_selection",
            "monitoring.observations.persist_request",
        );
        let selection = contract.inputs[&PortId::from("input")].clone();
        let observation =
            ObserveAvailabilityV1::contract().outputs[&PortId::from("output")].clone();
        contract.inputs = BTreeMap::from([
            ("selection".into(), selection),
            ("observation".into(), observation),
        ]);
        contract.outputs = BTreeMap::from([(
            "output".into(),
            PersistMonitoringObservationsV1::contract().inputs[&PortId::from("input")].clone(),
        )]);
        contract
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageSpeedProjectionMetricV1 {
    Performance,
    Accessibility,
    Seo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageSpeedProjectionSelectionV1 {
    pub scope: ObservationScopeV1,
    pub metric: PageSpeedProjectionMetricV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageSpeedProjectionInputV1 {
    pub selection: PageSpeedProjectionSelectionV1,
    pub observation: PageSpeedObservationV1,
}

pub struct ProjectPageSpeed;

impl Operation for ProjectPageSpeed {
    type Input = PageSpeedProjectionInputV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = ProjectHttpProbe::contract();
        contract.reference.id = "monitoring.projection.page_speed".into();
        contract.inputs.get_mut(&PortId::from("selection")).unwrap().id =
            "monitoring.projection.page_speed_selection".into();
        contract.inputs.insert(
            "observation".into(),
            PageSpeedAuditV1::contract().outputs[&PortId::from("output")].clone(),
        );
        contract
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CruxProjectionMetricV1 {
    LcpMs,
    InpMs,
    Cls,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CruxProjectionSelectionV1 {
    pub scope: ObservationScopeV1,
    pub metric: CruxProjectionMetricV1,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CruxProjectionInputV1 {
    pub selection: CruxProjectionSelectionV1,
    pub observation: CruxObservationV1,
}

pub struct ProjectCrux;

impl Operation for ProjectCrux {
    type Input = CruxProjectionInputV1;
    type Output = MonitoringPersistRequestV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut contract = ProjectHttpProbe::contract();
        contract.reference.id = "monitoring.projection.crux".into();
        contract.inputs.get_mut(&PortId::from("selection")).unwrap().id =
            "monitoring.projection.crux_selection".into();
        contract.inputs.insert(
            "observation".into(),
            CruxMetricsV1::contract().outputs[&PortId::from("output")].clone(),
        );
        contract
    }
}

pub fn projection_producer(operation: &OperationRef) -> Option<OperationRef> {
    if operation == &ProjectHttpProbe::contract().reference {
        Some(ObserveAvailabilityV1::contract().reference)
    } else if operation == &ProjectPageSpeed::contract().reference {
        Some(PageSpeedAuditV1::contract().reference)
    } else if operation == &ProjectCrux::contract().reference {
        Some(CruxMetricsV1::contract().reference)
    } else {
        None
    }
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Failure> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::InvalidInput);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    T::deserialize(value).map_err(|_| Failure::WireInvalid)
}

pub fn validate_projection_selection(
    operation: &OperationRef,
    bytes: &[u8],
    tenant: &str,
) -> Result<(), Failure> {
    let scope = if operation == &ProjectHttpProbe::contract().reference {
        decode::<HttpProbeProjectionSelectionV1>(bytes)?.scope
    } else if operation == &ProjectPageSpeed::contract().reference {
        decode::<PageSpeedProjectionSelectionV1>(bytes)?.scope
    } else if operation == &ProjectCrux::contract().reference {
        decode::<CruxProjectionSelectionV1>(bytes)?.scope
    } else {
        return Err(Failure::InvalidInput);
    };
    if !scope.valid_for(tenant) {
        return Err(Failure::AdmissionDenied);
    }
    Ok(())
}

pub fn execute_projection(
    operation: &OperationRef,
    selection: &[u8],
    tenant: &str,
    source: &HttpProbeSourceIdentityV1,
    observation: &[u8],
) -> Result<MonitoringPersistRequestV1, Failure> {
    validate_projection_selection(operation, selection, tenant)?;
    if operation == &ProjectHttpProbe::contract().reference {
        project_http_probe(&decode(selection)?, source, observation)
    } else if operation == &ProjectPageSpeed::contract().reference {
        project_page_speed(&decode(selection)?, source, observation)
    } else if operation == &ProjectCrux::contract().reference {
        project_crux(&decode(selection)?, source, observation)
    } else {
        Err(Failure::InvalidInput)
    }
}

fn google_time(
    evidence: &ProviderEvidenceV1,
    source: &HttpProbeSourceIdentityV1,
) -> Result<chrono::DateTime<chrono::FixedOffset>, Failure> {
    if !source.valid()
        || evidence.source != ProviderSourceV1::GoogleResponse
        || !(200..300).contains(&evidence.http_status)
        || [&evidence.input_hash, &evidence.response_hash]
            .iter()
            .any(|hash| hash.len() != 64 || !hash.bytes().all(lowercase_hex))
    {
        return Err(Failure::EvidenceInvalid);
    }
    let time = chrono::DateTime::parse_from_rfc3339(&evidence.observed_at_utc)
        .map_err(|_| Failure::EvidenceInvalid)?;
    if time.offset().local_minus_utc() != 0 || time.timestamp() <= 0 {
        return Err(Failure::EvidenceInvalid);
    }
    Ok(time)
}

fn google_measurement(
    scope: &ObservationScopeV1,
    identity: MonitoringSeriesIdentityV1,
    time: i64,
    value: f64,
    provider: MonitoringProviderSourceV1,
) -> Result<MonitoringPersistRequestV1, Failure> {
    let request = MonitoringPersistRequestV1 {
        scope: scope.clone(),
        identity,
        measurements: vec![MonitoringMeasurementV1 {
            sample: MonitoringSampleV1 {
                observed_at_utc_seconds: time,
                value,
            },
            declared_source_reference: None,
            provider_source: Some(provider),
        }],
    };
    request.validate(&scope.tenant_id)?;
    Ok(request)
}

pub fn project_page_speed(
    selection: &PageSpeedProjectionSelectionV1,
    source: &HttpProbeSourceIdentityV1,
    bytes: &[u8],
) -> Result<MonitoringPersistRequestV1, Failure> {
    let obs: PageSpeedObservationV1 = decode(bytes)?;
    obs.request.validate().map_err(|_| Failure::EvidenceInvalid)?;
    let observed = google_time(&obs.evidence, source)?;
    let fetched = chrono::DateTime::parse_from_rfc3339(&obs.fetch_time)
        .map_err(|_| Failure::EvidenceInvalid)?;
    let locale = obs.request.locale.as_deref().unwrap_or("");
    if obs.final_url != obs.request.url
        || fetched.timestamp() <= 0
        || fetched > observed
        || obs.lighthouse_version.is_empty()
        || obs.lighthouse_version.len() > 64
        || !obs.lighthouse_version.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        || locale.len() > 32
        || !locale.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(Failure::EvidenceInvalid);
    }
    let (category, metric) = match selection.metric {
        PageSpeedProjectionMetricV1::Performance => (
            LighthouseCategoryV1::Performance,
            MonitoringMetricV1::LighthousePerformanceRatio,
        ),
        PageSpeedProjectionMetricV1::Accessibility => (
            LighthouseCategoryV1::Accessibility,
            MonitoringMetricV1::LighthouseAccessibilityRatio,
        ),
        PageSpeedProjectionMetricV1::Seo => (
            LighthouseCategoryV1::Seo,
            MonitoringMetricV1::LighthouseSeoRatio,
        ),
    };
    if !obs.request.categories.contains(&category) {
        return Err(Failure::EvidenceInvalid);
    }
    let mut rows = obs.categories.iter().filter(|row| row.category == category);
    let value = rows.next().and_then(|row| row.score).ok_or(Failure::EvidenceInvalid)?;
    if rows.next().is_some() || !(0.0..=1.0).contains(&value) {
        return Err(Failure::EvidenceInvalid);
    }
    let strategy = match obs.request.strategy {
        PageSpeedStrategyV1::Mobile => "mobile",
        PageSpeedStrategyV1::Desktop => "desktop",
    };
    google_measurement(
        &selection.scope,
        MonitoringSeriesIdentityV1 {
            subject: obs.request.url.clone(),
            segment: format!("lighthouse:{strategy}:{}:locale={locale}", obs.lighthouse_version),
            metric,
        },
        fetched.timestamp(),
        value,
        MonitoringProviderSourceV1::GooglePageSpeed {
            run_id: source.run_id.clone(),
            dispatch_key: source.dispatch_key.clone(),
            output_hash: owner_content_hash(bytes),
        },
    )
}

pub fn project_crux(
    selection: &CruxProjectionSelectionV1,
    source: &HttpProbeSourceIdentityV1,
    bytes: &[u8],
) -> Result<MonitoringPersistRequestV1, Failure> {
    let obs: CruxObservationV1 = decode(bytes)?;
    obs.request.validate().map_err(|_| Failure::EvidenceInvalid)?;
    let observed = google_time(&obs.evidence, source)?;
    if obs.request.target != obs.observed_target {
        return Err(Failure::EvidenceInvalid);
    }
    let (kind, subject) = match &obs.request.target {
        CruxTargetV1::Url { url } => ("url", url.clone()),
        CruxTargetV1::Origin { origin } => ("origin", origin.clone()),
    };
    let form = match obs.request.form_factor {
        None => "all",
        Some(CruxFormFactorV1::Phone) => "phone",
        Some(CruxFormFactorV1::Desktop) => "desktop",
        Some(CruxFormFactorV1::Tablet) => "tablet",
    };
    let (provider_metric, metric) = match selection.metric {
        CruxProjectionMetricV1::LcpMs => (
            CruxMetricV1::LargestContentfulPaint,
            MonitoringMetricV1::CruxLcpMs,
        ),
        CruxProjectionMetricV1::InpMs => (
            CruxMetricV1::InteractionToNextPaint,
            MonitoringMetricV1::CruxInpMs,
        ),
        CruxProjectionMetricV1::Cls => (
            CruxMetricV1::CumulativeLayoutShift,
            MonitoringMetricV1::CruxCls,
        ),
    };
    if !obs.request.metrics.contains(&provider_metric) {
        return Err(Failure::EvidenceInvalid);
    }
    let mut rows = obs.metrics.iter().filter(|row| row.metric == provider_metric);
    let raw = rows.next().and_then(|row| row.p75.as_deref()).ok_or(Failure::EvidenceInvalid)?;
    let decimal = raw.split('.').collect::<Vec<_>>();
    if raw.len() > 64 || decimal.len() > 2
        || decimal.iter().any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
        || rows.next().is_some()
    {
        return Err(Failure::EvidenceInvalid);
    }
    let value: f64 = raw.parse().map_err(|_| Failure::EvidenceInvalid)?;
    if !value.is_finite() || (selection.metric != CruxProjectionMetricV1::Cls && value.fract() != 0.0) {
        return Err(Failure::EvidenceInvalid);
    }
    google_measurement(
        &selection.scope,
        MonitoringSeriesIdentityV1 {
            subject,
            segment: format!("crux:p75:{kind}:{form}"),
            metric,
        },
        observed.timestamp(),
        value,
        MonitoringProviderSourceV1::GoogleCrux {
            run_id: source.run_id.clone(),
            dispatch_key: source.dispatch_key.clone(),
            output_hash: owner_content_hash(bytes),
            collection_start_date: obs.collection_period.start_date,
            collection_end_date: obs.collection_period.end_date,
        },
    )
}

pub fn decode_http_probe_selection(
    bytes: &[u8],
    tenant: &str,
) -> Result<HttpProbeProjectionSelectionV1, Failure> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::InvalidInput);
    }
    let value = decode_unique_schema_json(bytes).map_err(|_| Failure::WireInvalid)?;
    let selection =
        HttpProbeProjectionSelectionV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
    if !selection.scope.valid_for(tenant) {
        return Err(Failure::AdmissionDenied);
    }
    Ok(selection)
}

/// Producer identity from the admitted artifact and its independently
/// verified execution evidence, or an explicitly declared receipt locator.
/// This type alone does not authenticate either origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HttpProbeSourceIdentityV1 {
    pub run_id: String,
    pub dispatch_key: String,
}

fn receipt_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn lowercase_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn canonical_run_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                lowercase_hex(byte)
            }
        })
        && value != "00000000-0000-0000-0000-000000000000"
}

impl HttpProbeSourceIdentityV1 {
    pub fn valid(&self) -> bool {
        canonical_run_id(&self.run_id)
            && self.dispatch_key.len() == 64
            && self.dispatch_key.bytes().all(lowercase_hex)
    }
}

/// Preserve the original observation bytes: the Web receipt's SHA-256 is
/// over those bytes, not a reserialized copy of the parsed DTO. The measured
/// subject is the requested URL, including an independently verified redirect
/// chain, and the time and value are derived rather than authored.
pub fn project_http_probe(
    selection: &HttpProbeProjectionSelectionV1,
    source: &HttpProbeSourceIdentityV1,
    observation_bytes: &[u8],
) -> Result<MonitoringPersistRequestV1, Failure> {
    if !source.valid() || observation_bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::InvalidInput);
    }
    let value = decode_unique_schema_json(observation_bytes).map_err(|_| Failure::WireInvalid)?;
    let observation =
        AvailabilityObservationV1::deserialize(value).map_err(|_| Failure::WireInvalid)?;
    observation
        .validate(&observation.request)
        .map_err(|_| Failure::EvidenceInvalid)?;
    let probe = &observation.request.probe;
    if !selection.scope.valid_for(&probe.tenant_id) {
        return Err(Failure::AdmissionDenied);
    }
    let (metric, value) = match selection.metric {
        HttpProbeMetricV1::Availability => (
            MonitoringMetricV1::HttpProbeAvailability,
            match observation.status {
                AvailabilityStatusV1::HttpSuccess => 1.0,
                AvailabilityStatusV1::HttpNonSuccess => 0.0,
            },
        ),
        HttpProbeMetricV1::LatencyMs => (
            MonitoringMetricV1::HttpProbeLatencyMs,
            observation.elapsed_ms as f64,
        ),
    };
    let request = MonitoringPersistRequestV1 {
        scope: selection.scope.clone(),
        identity: MonitoringSeriesIdentityV1 {
            subject: probe.source_url.clone(),
            segment: "https_probe".into(),
            metric,
        },
        measurements: vec![MonitoringMeasurementV1 {
            sample: MonitoringSampleV1 {
                observed_at_utc_seconds: observation.observed_at_utc_millis / 1000,
                value,
            },
            declared_source_reference: None,
            provider_source: Some(MonitoringProviderSourceV1::HttpProbe {
                run_id: source.run_id.clone(),
                dispatch_key: source.dispatch_key.clone(),
                receipt_sha256: receipt_sha256(observation_bytes),
            }),
        }],
    };
    request.validate(&probe.tenant_id)?;
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use web_fetch_contracts::availability::AvailabilityRequestV1;
    use web_fetch_contracts::WebFetchRequestV1;

    fn fixture() -> (
        HttpProbeProjectionSelectionV1,
        HttpProbeSourceIdentityV1,
        AvailabilityObservationV1,
    ) {
        let url = "https://example.org/".to_owned();
        (
            HttpProbeProjectionSelectionV1 {
                scope: ObservationScopeV1 {
                    tenant_id: "tenant-a".into(),
                    context_key: "site-a".into(),
                },
                metric: HttpProbeMetricV1::Availability,
            },
            HttpProbeSourceIdentityV1 {
                run_id: "00000000-0000-0000-0000-000000000001".into(),
                dispatch_key: "a".repeat(64),
            },
            AvailabilityObservationV1 {
                request: AvailabilityRequestV1 {
                    probe: WebFetchRequestV1 {
                        tenant_id: "tenant-a".into(),
                        source_url: url.clone(),
                        allowed_hosts: BTreeSet::from(["example.org".into()]),
                        max_response_bytes: 4096,
                        max_redirects: 1,
                        timeout_seconds: 5,
                    },
                },
                observed_at_utc_millis: 123_456,
                final_url: url.clone(),
                http_status: 503,
                status: AvailabilityStatusV1::HttpNonSuccess,
                elapsed_ms: 37,
                redirects: Vec::new(),
                robots_proof_hashes: BTreeMap::from([(url, "b".repeat(64))]),
            },
        )
    }

    #[test]
    fn receipt_digest_is_canonical_sha256_hex() {
        assert_eq!(
            receipt_sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn derives_availability_latency_and_exact_receipt_hash() {
        let (mut selection, source, mut observation) = fixture();
        let bytes = serde_json::to_vec_pretty(&observation).unwrap();
        let request = project_http_probe(&selection, &source, &bytes).unwrap();
        assert_eq!(request.identity.subject, "https://example.org/");
        assert_eq!(request.identity.segment, "https_probe");
        assert_eq!(request.measurements[0].sample.observed_at_utc_seconds, 123);
        assert_eq!(request.measurements[0].sample.value, 0.0);
        assert_eq!(
            request.measurements[0].provider_source,
            Some(MonitoringProviderSourceV1::HttpProbe {
                run_id: source.run_id.clone(),
                dispatch_key: source.dispatch_key.clone(),
                receipt_sha256: receipt_sha256(&bytes),
            })
        );
        selection.metric = HttpProbeMetricV1::LatencyMs;
        let latency = project_http_probe(&selection, &source, &bytes).unwrap();
        assert_eq!(
            latency.identity.metric,
            MonitoringMetricV1::HttpProbeLatencyMs
        );
        assert_eq!(latency.measurements[0].sample.value, 37.0);

        selection.metric = HttpProbeMetricV1::Availability;
        observation.http_status = 204;
        observation.status = AvailabilityStatusV1::HttpSuccess;
        let bytes = serde_json::to_vec(&observation).unwrap();
        let success = project_http_probe(&selection, &source, &bytes).unwrap();
        assert_eq!(success.measurements[0].sample.value, 1.0);
    }

    #[test]
    fn denies_foreign_scope_invalid_locator_and_inconsistent_observation() {
        let (mut selection, mut source, mut observation) = fixture();
        let bytes = serde_json::to_vec(&observation).unwrap();
        selection.scope.tenant_id = "foreign".into();
        assert_eq!(
            project_http_probe(&selection, &source, &bytes),
            Err(Failure::AdmissionDenied)
        );
        selection.scope.tenant_id = "tenant-a".into();
        source.dispatch_key = "G".repeat(64);
        assert_eq!(
            project_http_probe(&selection, &source, &bytes),
            Err(Failure::InvalidInput)
        );
        source.dispatch_key = "a".repeat(64);
        observation.status = AvailabilityStatusV1::HttpSuccess;
        let bytes = serde_json::to_vec(&observation).unwrap();
        assert_eq!(
            project_http_probe(&selection, &source, &bytes),
            Err(Failure::EvidenceInvalid)
        );
        assert_eq!(
            project_http_probe(&selection, &source, br#"{"request":{},"request":{}}"#),
            Err(Failure::WireInvalid)
        );
    }
}
