//! Deterministic conversion of an exact Web probe result into the existing
//! monitoring persistence contract. A locator is not provider authority:
//! the PostgreSQL owner must still verify the immutable Web receipt.
use editorial_core::owner_pure_operations::pure_contract;
use operation_protocol::{
    decode_unique_schema_json, Operation, OperationContract, PortId, DAG_MAX_INPUT_BYTES,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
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
