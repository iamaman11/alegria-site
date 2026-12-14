//! Google owner transport preparation. No standalone operation execution
//! command is exposed here. The native owner must acquire its exact
//! History-bound durable grant before consuming PreparedGoogleRequest.
use crate::admission::PreparedInvocation;
use google_connection::{AccessError, GoogleConnection, Service};
use google_contracts::response::{decode_response, GoogleResult, MAX_PROVIDER_RESPONSE_BYTES};
use google_contracts::wire::{CredentialClass, HttpMethod};
use google_contracts::{GoogleFailureV1 as Failure, ProviderSourceV1};
use http_client::{ProviderCredential, ProviderMethod, SingleJsonPostError, SingleProviderRequest};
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
            | (Self::AnalyticsRead(value), CredentialClass::AnalyticsRead) => {
                Ok(ProviderCredential::GoogleReadBearer(value))
            }
            (Self::SearchConsoleWrite(value), CredentialClass::SearchConsoleWrite) => {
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

#[derive(Debug)]
pub enum ExecutionError {
    Provider(Failure),
    Access(AccessError),
}

/// Validate configuration before the SQL claim. Only the first committed
/// permit may perform an OAuth exchange. Confirmed replays never touch it.
pub enum RequestPlan<'a> {
    Local(Box<PreparedGoogleRequest>),
    Read {
        service: Service,
        connection: &'a GoogleConnection,
        invocation: &'a PreparedInvocation<'a>,
        limit: usize,
        timeout: Duration,
    },
}

impl<'a> RequestPlan<'a> {
    pub fn prepare(
        invocation: &'a PreparedInvocation<'a>,
        connection: &'a GoogleConnection,
        limit: usize,
        timeout: Duration,
    ) -> Result<Self, ExecutionError> {
        let read = |service| {
            connection
                .configured(service)
                .map_err(ExecutionError::Access)?;
            Ok(Self::Read {
                service,
                connection,
                invocation,
                limit,
                timeout,
            })
        };
        let local =
            |name| std::env::var(name).map_err(|_| ExecutionError::Access(AccessError::Missing));
        let secret;
        let credential = match invocation.credential_class() {
            CredentialClass::SearchConsoleRead => return read(Service::SearchConsole),
            CredentialClass::AnalyticsRead => return read(Service::Analytics),
            CredentialClass::SearchConsoleWrite => {
                secret = local("GSC_WRITE_ACCESS_TOKEN")?;
                OwnerCredential::SearchConsoleWrite(&secret)
            }
            CredentialClass::PageSpeedKey => {
                secret = local("PAGESPEED_API_KEY")?;
                OwnerCredential::PageSpeedKey(&secret)
            }
            CredentialClass::CruxKey => {
                secret = local("CRUX_API_KEY")?;
                OwnerCredential::CruxKey(&secret)
            }
        };
        PreparedGoogleRequest::prepare(invocation, credential, limit, timeout)
            .map(|ready| Self::Local(Box::new(ready)))
            .map_err(ExecutionError::Provider)
    }

    pub async fn execute_after_claim(self) -> Result<GoogleResult, ExecutionError> {
        match self {
            Self::Local(request) => request.execute_after_claim().await,
            Self::Read {
                service,
                connection,
                invocation,
                limit,
                timeout,
            } => {
                let token = connection
                    .token(service)
                    .await
                    .map_err(ExecutionError::Access)?;
                let credential = match service {
                    Service::SearchConsole => OwnerCredential::SearchConsoleRead(token.bearer()),
                    Service::Analytics => OwnerCredential::AnalyticsRead(token.bearer()),
                };
                let request =
                    PreparedGoogleRequest::prepare(invocation, credential, limit, timeout)
                        .map_err(ExecutionError::Provider)?;
                let result = request.execute_after_claim().await;
                if matches!(
                    result,
                    Err(ExecutionError::Access(AccessError::Unauthorized))
                ) {
                    connection.invalidate(&token).await;
                }
                result
            }
        }
    }
}

pub struct PreparedGoogleRequest {
    oauth_read: bool,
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
        invocation: &PreparedInvocation<'_>,
        credential: OwnerCredential<'_>,
        max_response_bytes: usize,
        timeout: Duration,
    ) -> Result<Self, Failure> {
        let (operation, exact_input, call) = invocation.transport_parts();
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
            oauth_read: matches!(
                call.credential_class(),
                CredentialClass::SearchConsoleRead | CredentialClass::AnalyticsRead
            ),
            operation: operation.clone(),
            exact_input: exact_input.to_vec(),
            transport,
            mutating: method == ProviderMethod::Put,
        })
    }

    /// Consuming the prepared transport is not itself authority: the native
    /// owner must first acquire a durable permit for this exact input.
    /// Never resend after an ambiguous effect, including invalid success
    /// response evidence on the mutating operation.
    pub async fn execute_after_claim(self) -> Result<GoogleResult, ExecutionError> {
        let response = self
            .transport
            .execute()
            .await
            .map_err(|error| {
                if self.mutating {
                    Failure::OutcomeUnknown
                } else {
                    match error {
                        SingleJsonPostError::ResponseTooLarge => Failure::ResponseTooLarge,
                        SingleJsonPostError::InvalidConfiguration => Failure::CredentialUnavailable,
                        _ => Failure::OutcomeUnknown,
                    }
                }
            })
            .map_err(ExecutionError::Provider)?;
        if self.oauth_read {
            match response.status {
                401 => return Err(ExecutionError::Access(AccessError::Unauthorized)),
                403 => return Err(ExecutionError::Access(AccessError::Forbidden)),
                _ => (),
            }
        }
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
            return Err(ExecutionError::Provider(Failure::OutcomeUnknown));
        }
        result.map_err(ExecutionError::Provider)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use google_contracts::{
        wire::{GoogleCommand, GoogleOperation},
        SearchPropertyV1, SubmitSitemapRequestV1,
    };

    #[test]
    fn write_request_rejects_read_slot_before_io() {
        let command = GoogleCommand::SubmitSitemap(SubmitSitemapRequestV1 {
            property: SearchPropertyV1::Domain {
                domain: "example.org".into(),
            },
            sitemap_url: "https://example.org/sitemap.xml".into(),
        });
        let operation = command.contract().reference;
        let mut bytes = b" \n".to_vec();
        bytes.extend(command.canonical_input().unwrap());
        let invocation =
            PreparedInvocation::new(GoogleOperation::lookup(&operation).unwrap(), &bytes).unwrap();
        let prepare = |credential| {
            PreparedGoogleRequest::prepare(&invocation, credential, 1024, Duration::from_secs(5))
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
