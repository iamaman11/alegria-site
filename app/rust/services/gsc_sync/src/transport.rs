//! Google owner transport preparation. No standalone operation execution
//! command is exposed here. A future native owner must acquire its exact
//! History-bound durable grant before consuming PreparedGoogleRequest.
use google_contracts::response::{decode_response, GoogleResult, MAX_PROVIDER_RESPONSE_BYTES};
use google_contracts::wire::{CredentialClass, GoogleCommand, HttpMethod};
use google_contracts::{GoogleFailureV1 as Failure, ProviderSourceV1};
use http_client::{
    ProviderCredential, ProviderMethod, SingleJsonPostError, SingleProviderRequest,
};
use operation_protocol::OperationRef;
use std::time::Duration;

/// One explicit owner-local credential slot, never serialized or logged.
/// No read/write fallback or automatic conversion between credential kinds.
pub enum OwnerCredential<'a> {
    SearchConsoleRead(&'a str),
    SearchConsoleWrite(&'a str),
    AnalyticsRead(&'a str),
    PageSpeedKey(&'a str),
    CruxKey(&'a str),
}

impl<'a> OwnerCredential<'a> {
    fn select(self, expected: CredentialClass) -> Result<ProviderCredential<'a>, Failure> {
        match (self, expected) {
            (Self::SearchConsoleRead(value), CredentialClass::SearchConsoleRead)
            | (Self::SearchConsoleWrite(value), CredentialClass::SearchConsoleWrite)
            | (Self::AnalyticsRead(value), CredentialClass::AnalyticsRead) => {
                Ok(ProviderCredential::Bearer(value))
            }
            (Self::PageSpeedKey(value), CredentialClass::PageSpeedKey)
            | (Self::CruxKey(value), CredentialClass::CruxKey) => {
                Ok(ProviderCredential::GoogleApiKey(value))
            }
            _ => Err(Failure::CredentialUnavailable),
        }
    }
}

pub struct PreparedGoogleRequest {
    operation: OperationRef,
    exact_input: Vec<u8>,
    transport: SingleProviderRequest,
    mutating: bool,
}

impl PreparedGoogleRequest {
    /// The credential and limits originate only from trusted owner config.
    /// No I/O is performed here. The exact accepted input bytes are retained
    /// to bind the response, rather than a reserialized copy of the input.
    pub fn prepare(
        operation: &OperationRef,
        exact_input: Vec<u8>,
        credential: OwnerCredential<'_>,
        max_response_bytes: usize,
        timeout: Duration,
    ) -> Result<Self, Failure> {
        let command = GoogleCommand::decode(operation, &exact_input)?;
        let call = command.prepare()?;
        let credential = credential.select(call.credential_class())?;
        let method = match call.method() {
            HttpMethod::Get => ProviderMethod::Get,
            HttpMethod::Post => ProviderMethod::Post,
            HttpMethod::Put => ProviderMethod::Put,
        };
        if max_response_bytes == 0 || max_response_bytes > MAX_PROVIDER_RESPONSE_BYTES {
            return Err(Failure::InvalidInput);
        }
        let transport = SingleProviderRequest::prepare(
            method,
            call.endpoint().as_str(),
            credential,
            call.body().map(<[u8]>::to_vec),
            max_response_bytes,
            timeout,
        )
        .map_err(|_| Failure::CredentialUnavailable)?;
        Ok(Self {
            operation: operation.clone(),
            exact_input,
            transport,
            mutating: method == ProviderMethod::Put,
        })
    }

    /// Consuming the prepared transport is not itself authority: the native
    /// owner must first acquire a durable permit for this exact input.
    /// Never resend after an ambiguous effect, including invalid success
    /// response evidence on the mutating operation.
    pub async fn execute_after_claim(self) -> Result<GoogleResult, Failure> {
        let response = self.transport.execute().await.map_err(|error| {
            if self.mutating {
                Failure::OutcomeUnknown
            } else {
                match error {
                    SingleJsonPostError::ResponseTooLarge => Failure::ResponseTooLarge,
                    SingleJsonPostError::InvalidConfiguration => Failure::CredentialUnavailable,
                    _ => Failure::OutcomeUnknown,
                }
            }
        })?;
        let observed_at = chrono::Utc::now().to_rfc3339();
        let result = decode_response(
            &self.operation,
            &self.exact_input,
            response.status,
            &response.body,
            &observed_at,
            ProviderSourceV1::GoogleResponse,
        );
        if self.mutating && result.is_err() {
            return Err(Failure::OutcomeUnknown);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use google_contracts::{SearchPropertyV1, SubmitSitemapRequestV1};

    #[test]
    fn write_request_rejects_read_slot_before_io() {
        let command = GoogleCommand::SubmitSitemap(SubmitSitemapRequestV1 {
            property: SearchPropertyV1::Domain {
                domain: "example.org".into(),
            },
            sitemap_url: "https://example.org/sitemap.xml".into(),
        });
        let operation = command.contract().reference;
        let bytes = command.canonical_input().unwrap();
        let prepare = |credential| {
            PreparedGoogleRequest::prepare(
                &operation,
                bytes.clone(),
                credential,
                1024,
                Duration::from_secs(5),
            )
        };
        assert!(matches!(
            prepare(OwnerCredential::SearchConsoleRead("read-fixture")),
            Err(Failure::CredentialUnavailable)
        ));
        assert!(matches!(
            prepare(OwnerCredential::PageSpeedKey("key-fixture")),
            Err(Failure::CredentialUnavailable)
        ));
        let request = prepare(OwnerCredential::SearchConsoleWrite("write-fixture")).unwrap();
        assert!(request.mutating);
        assert_eq!(request.exact_input, bytes);
    }
}
