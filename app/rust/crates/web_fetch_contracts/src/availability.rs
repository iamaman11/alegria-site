//! Independent HTTPS availability probe. Measures the verified final HTTP
//! response headers, not body download, browser health or continuous uptime.
use super::{
    validate_static_redirect_hop_v1, validate_static_web_fetch_request_v1, WebFetchRequestV1,
    WebOwnerLifecycleFailureV1, OWNER_ID_V1,
};
use crate::runtime_policy::RuntimeWebFetchError;
use operation_protocol::{
    ArtifactSchema, IdempotencyPolicy, Operation, OperationContract, OperationRef,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AvailabilityRequestV1 {
    pub probe: WebFetchRequestV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityStatusV1 {
    HttpSuccess,
    HttpNonSuccess,
    RequestTimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AvailabilityRedirectV1 {
    pub source_url: String,
    pub status_code: u16,
    pub destination_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AvailabilityObservationV1 {
    pub request: AvailabilityRequestV1,
    pub observed_at_utc_millis: i64,
    pub final_url: String,
    /// Absent when the authorized request times out before response headers.
    pub http_status: Option<u16>,
    pub status: AvailabilityStatusV1,
    /// Entire probe, including pinned DNS, TLS, robots and redirects.
    /// No response-body transfer timing is claimed.
    pub elapsed_ms: u64,
    pub redirects: Vec<AvailabilityRedirectV1>,
    pub robots_proof_hashes: BTreeMap<String, String>,
}

#[derive(
    Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, thiserror::Error,
)]
#[serde(rename_all = "snake_case")]
pub enum AvailabilityFailureV1 {
    #[error(transparent)]
    Owner(#[from] WebOwnerLifecycleFailureV1),
    #[error(transparent)]
    Transport(#[from] RuntimeWebFetchError),
    #[error("availability.clock_unavailable")]
    Clock,
    #[error("availability.invalid_observation")]
    InvalidObservation,
}

impl operation_protocol::OwnerFailureSchema for AvailabilityFailureV1 {
    const SCHEMA_ID: &'static str = "monitoring.availability.failure";
    const SCHEMA_REVISION: u32 = 1;
}

impl AvailabilityObservationV1 {
    pub fn validate(&self, request: &AvailabilityRequestV1) -> Result<(), AvailabilityFailureV1> {
        let invalid = AvailabilityFailureV1::InvalidObservation;
        validate_static_web_fetch_request_v1(&request.probe).map_err(|_| invalid.clone())?;
        if &self.request != request
            || self.observed_at_utc_millis <= 0
            || !match (self.status, self.http_status) {
                (AvailabilityStatusV1::HttpSuccess, Some(200..=299)) => true,
                (AvailabilityStatusV1::HttpNonSuccess, Some(status)) => {
                    (300..=599).contains(&status) && !matches!(status, 301 | 302 | 303 | 307 | 308)
                }
                (AvailabilityStatusV1::RequestTimedOut, None) => self.elapsed_ms > 0,
                _ => false,
            }
            || (self.http_status.is_some()
                && self.elapsed_ms > u64::from(request.probe.timeout_seconds) * 1000)
            || self.redirects.len() > usize::from(request.probe.max_redirects)
        {
            return Err(invalid);
        }
        let mut current = &request.probe.source_url;
        let mut visited = BTreeSet::from([current]);
        for (index, redirect) in self.redirects.iter().enumerate() {
            if &redirect.source_url != current
                || !matches!(redirect.status_code, 301 | 302 | 303 | 307 | 308)
                || validate_static_redirect_hop_v1(
                    &request.probe,
                    &redirect.destination_url,
                    index as u8,
                )
                .is_err()
                || !visited.insert(&redirect.destination_url)
            {
                return Err(invalid);
            }
            current = &redirect.destination_url;
        }
        if current != &self.final_url
            || self.robots_proof_hashes.len() != visited.len()
            || visited.iter().any(|url| {
                self.robots_proof_hashes.get(*url).is_none_or(|hash| {
                    hash.len() != 64
                        || !hash
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                })
            })
        {
            return Err(invalid);
        }
        Ok(())
    }
}

pub struct ObserveAvailabilityV1;

impl Operation for ObserveAvailabilityV1 {
    type Input = AvailabilityRequestV1;
    type Output = AvailabilityObservationV1;
    type Failure = AvailabilityFailureV1;

    fn contract() -> OperationContract {
        OperationContract {
            reference: OperationRef {
                id: "monitoring.availability.observe".into(),
                revision: 2,
            },
            owner: OWNER_ID_V1.into(),
            inputs: BTreeMap::from([(
                "input".into(),
                ArtifactSchema {
                    id: "monitoring.availability.request".into(),
                    revision: 1,
                },
            )]),
            outputs: BTreeMap::from([(
                "output".into(),
                ArtifactSchema {
                    id: "monitoring.availability.observation".into(),
                    revision: 2,
                },
            )]),
            invalidates: BTreeSet::new(),
            effects: BTreeSet::from(["monitoring.availability.probe".into()]),
            idempotency: IdempotencyPolicy::AtMostOnce,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_non_success_observation_is_not_forged_success() {
        let request = AvailabilityRequestV1 {
            probe: WebFetchRequestV1 {
                tenant_id: "tenant-a".into(),
                source_url: "https://example.org/".into(),
                allowed_hosts: BTreeSet::from(["example.org".into()]),
                max_response_bytes: 4096,
                max_redirects: 1,
                timeout_seconds: 5,
            },
        };
        let mut observed = AvailabilityObservationV1 {
            request: request.clone(),
            observed_at_utc_millis: 1000,
            final_url: request.probe.source_url.clone(),
            http_status: Some(503),
            status: AvailabilityStatusV1::HttpNonSuccess,
            elapsed_ms: 200,
            redirects: vec![],
            robots_proof_hashes: BTreeMap::from([(
                request.probe.source_url.clone(),
                "a".repeat(64),
            )]),
        };
        assert!(observed.validate(&request).is_ok());
        observed.status = AvailabilityStatusV1::HttpSuccess;
        assert!(observed.validate(&request).is_err());
        observed.status = AvailabilityStatusV1::HttpNonSuccess;
        observed.status = AvailabilityStatusV1::RequestTimedOut;
        assert!(observed.validate(&request).is_err());
        observed.http_status = None;
        assert!(observed.validate(&request).is_ok());
        observed.robots_proof_hashes.clear();
        assert!(observed.validate(&request).is_err());
    }
}
