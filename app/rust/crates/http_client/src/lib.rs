use anyhow::Result;
use reqwest::Client;
use std::time::Duration;

pub fn new_default_client(timeout_sec: u64) -> Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(timeout_sec))
        .tcp_keepalive(Duration::from_secs(60))
        .build()?)
}

/// A prepared, non-cloneable JSON POST. A caller must acquire its durable
/// one-send permission before consuming this value. This transport never
/// grants execution authority or interprets a provider's response.
pub struct SingleJsonPost {
    client: Client,
    request: reqwest::Request,
    max_response_bytes: usize,
}

/// No URL, headers, request body, provider error body or credential in
/// diagnostic strings. Once execute is entered, every error is ambiguous
/// from the business effect's perspective; callers must not resend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleJsonPostError {
    InvalidConfiguration,
    OutcomeUnknown,
    HttpStatus(u16),
    ResponseTooLarge,
}

impl std::fmt::Display for SingleJsonPostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "single JSON POST: {self:?}")
    }
}

impl std::error::Error for SingleJsonPostError {}

impl SingleJsonPost {
    /// The endpoint and bearer key must come from trusted owner config.
    /// No redirect, ambient proxy, implicit retry or caller-supplied URL.
    pub fn prepare_bearer(
        endpoint: &str,
        bearer: &str,
        exact_body: Vec<u8>,
        max_response_bytes: usize,
        timeout: Duration,
    ) -> std::result::Result<Self, SingleJsonPostError> {
        use SingleJsonPostError as Error;
        let url = reqwest::Url::parse(endpoint).map_err(|_| Error::InvalidConfiguration)?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || bearer.is_empty()
            || bearer.len() > 8192
            || bearer.chars().any(|c| c.is_control() || c.is_whitespace())
            || exact_body.is_empty()
            || exact_body.len() > 1_048_576
            || !(1..=4_194_304).contains(&max_response_bytes)
            || timeout.is_zero()
            || timeout > Duration::from_secs(180)
        {
            return Err(Error::InvalidConfiguration);
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(timeout)
            .build()
            .map_err(|_| Error::InvalidConfiguration)?;
        let request = client
            .post(url)
            .bearer_auth(bearer)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(exact_body)
            .build()
            .map_err(|_| Error::InvalidConfiguration)?;
        Ok(Self {
            client,
            request,
            max_response_bytes,
        })
    }

    /// Consumes the prepared request, with no retry path. A non-2xx
    /// response is not evidence that the remote effect did not happen.
    pub async fn execute(self) -> std::result::Result<Vec<u8>, SingleJsonPostError> {
        use SingleJsonPostError as Error;
        let mut response = self
            .client
            .execute(self.request)
            .await
            .map_err(|_| Error::OutcomeUnknown)?;
        if !response.status().is_success() {
            return Err(Error::HttpStatus(response.status().as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|size| size > self.max_response_bytes as u64)
        {
            return Err(Error::ResponseTooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::OutcomeUnknown)? {
            if chunk.len() > self.max_response_bytes.saturating_sub(bytes.len()) {
                return Err(Error::ResponseTooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return Err(Error::OutcomeUnknown);
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod single_post_tests {
    use super::*;

    #[test]
    fn prepared_request_is_exact_and_invalid_config_never_sends() {
        let body = br#"{"model":"pinned","stream":false}"#.to_vec();
        let prepared = SingleJsonPost::prepare_bearer(
            "https://api.openai.com/v1/chat/completions",
            "disposable-fixture",
            body.clone(),
            1024,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(prepared.request.method(), reqwest::Method::POST);
        assert_eq!(
            prepared.request.body().and_then(reqwest::Body::as_bytes),
            Some(body.as_slice())
        );
        for invalid in [
            "http://api.openai.com/v1/chat/completions",
            "https://user:pass@api.openai.com/v1/chat/completions",
            "https://api.openai.com/v1/chat/completions?secret=value",
        ] {
            assert!(matches!(
                SingleJsonPost::prepare_bearer(
                    invalid,
                    "fixture",
                    body.clone(),
                    1024,
                    Duration::from_secs(5),
                ),
                Err(SingleJsonPostError::InvalidConfiguration)
            ));
        }
        assert!(SingleJsonPost::prepare_bearer(
            "https://api.openai.com/v1/chat/completions",
            "bad\ncredential",
            body,
            1024,
            Duration::from_secs(5),
        )
        .is_err());
    }
}
