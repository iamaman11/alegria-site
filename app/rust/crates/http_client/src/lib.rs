use anyhow::Result;
use reqwest::Client;
use std::time::Duration;

pub fn new_default_client(timeout_sec: u64) -> Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(timeout_sec))
        .tcp_keepalive(Duration::from_secs(60))
        .build()?)
}

/// A bounded, prepared request. The effect owner must consume its durable
/// one-send permission before execute. No automatic resend or redirects.
pub struct SingleProviderRequest {
    client: Client,
    request: reqwest::Request,
    max_response_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderMethod {
    Get,
    Post,
    Put,
}

/// The value is owner-local; do not derive Debug or serialize credentials.
pub enum ProviderCredential<'a> {
    Bearer(&'a str),
    GoogleReadBearer(&'a str),
    GoogleApiKey(&'a str),
}

pub struct ProviderResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// No URL, headers, request or response body in diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleJsonPostError {
    InvalidConfiguration,
    OutcomeUnknown,
    HttpStatus(u16),
    ResponseTooLarge,
}

impl std::fmt::Display for SingleJsonPostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "single provider request: {self:?}")
    }
}

impl std::error::Error for SingleJsonPostError {}

fn single_send_builder(timeout: Duration) -> reqwest::ClientBuilder {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
}

/// Honor the deployment's HTTPS proxy for OAuth and read-only Google APIs.
pub fn google_read_client(timeout: Duration) -> Result<Client, SingleJsonPostError> {
    single_send_builder(timeout)
        .build()
        .map_err(|_| SingleJsonPostError::InvalidConfiguration)
}

// A managed deployment can supply the owner credential at its HTTPS proxy.
// Apply this only to the exact single-send endpoints. Generic writes, public
// page fetches and credentials for other APIs keep their own transport.
fn voyage_post(method: ProviderMethod, url: &reqwest::Url) -> bool {
    method == ProviderMethod::Post
        && url.scheme() == "https"
        && url.host_str() == Some("api.voyageai.com")
        && url.query().is_none()
        && matches!(
            url.path(),
            "/v1/embeddings"
                | "/v1/contextualizedembeddings"
                | "/v1/multimodalembeddings"
                | "/v1/rerank"
        )
}

impl SingleProviderRequest {
    /// The endpoint must be fixed by the trusted provider adapter. Query
    /// parameters may contain encoded target URLs but never credentials.
    pub fn prepare(
        method: ProviderMethod,
        endpoint: &str,
        credential: ProviderCredential<'_>,
        exact_body: Option<Vec<u8>>,
        max_response_bytes: usize,
        timeout: Duration,
    ) -> std::result::Result<Self, SingleJsonPostError> {
        use SingleJsonPostError as Error;
        let url = reqwest::Url::parse(endpoint).map_err(|_| Error::InvalidConfiguration)?;
        let secret = match &credential {
            ProviderCredential::Bearer(value)
            | ProviderCredential::GoogleReadBearer(value)
            | ProviderCredential::GoogleApiKey(value) => *value,
        };
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || url.fragment().is_some()
            || url.query_pairs().any(|(name, _)| {
                matches!(
                    name.to_ascii_lowercase().as_str(),
                    "key" | "access_token" | "api_key" | "oauth_token"
                )
            })
            || secret.is_empty()
            || secret.len() > 8192
            || secret.chars().any(|c| c.is_control() || c.is_whitespace())
            || exact_body
                .as_ref()
                .is_some_and(|body| body.is_empty() || body.len() > 1_048_576)
            || (method == ProviderMethod::Get && exact_body.is_some())
            || !(1..=4_194_304).contains(&max_response_bytes)
            || timeout.is_zero()
            || timeout > Duration::from_secs(180)
        {
            return Err(Error::InvalidConfiguration);
        }
        // Google read requests and their OAuth exchange must take the same
        // managed HTTPS route.
        let client = if matches!(credential, ProviderCredential::GoogleReadBearer(_)) {
            if method == ProviderMethod::Put
                || !matches!(
                    url.host_str(),
                    Some(
                        "www.googleapis.com"
                            | "searchconsole.googleapis.com"
                            | "analyticsdata.googleapis.com"
                    )
                )
            {
                return Err(Error::InvalidConfiguration);
            }
            google_read_client(timeout)?
        } else if matches!(credential, ProviderCredential::Bearer(_)) && voyage_post(method, &url) {
            single_send_builder(timeout)
                .build()
                .map_err(|_| Error::InvalidConfiguration)?
        } else {
            single_send_builder(timeout)
                .no_proxy()
                .build()
                .map_err(|_| Error::InvalidConfiguration)?
        };
        let method = match method {
            ProviderMethod::Get => reqwest::Method::GET,
            ProviderMethod::Post => reqwest::Method::POST,
            ProviderMethod::Put => reqwest::Method::PUT,
        };
        let request = client.request(method, url);
        let request = match credential {
            ProviderCredential::Bearer(value) | ProviderCredential::GoogleReadBearer(value) => {
                request.bearer_auth(value)
            }
            ProviderCredential::GoogleApiKey(value) => {
                let mut header = reqwest::header::HeaderValue::from_str(value)
                    .map_err(|_| Error::InvalidConfiguration)?;
                header.set_sensitive(true);
                request.header("x-goog-api-key", header)
            }
        };
        let request = match exact_body {
            Some(body) => request
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body),
            None => request,
        };
        let request = request.build().map_err(|_| Error::InvalidConfiguration)?;
        Ok(Self {
            client,
            request,
            max_response_bytes,
        })
    }

    /// The status is retained even on a non-success response. Successful
    /// empty bodies are legitimate (e.g. Sitemap PUT). The provider owner
    /// interprets the status and response; this layer never grants authority.
    pub async fn execute(self) -> std::result::Result<ProviderResponse, SingleJsonPostError> {
        use SingleJsonPostError as Error;
        let mut response = self
            .client
            .execute(self.request)
            .await
            .map_err(|_| Error::OutcomeUnknown)?;
        let status = response.status().as_u16();
        // Non-success bodies are not needed for typed status diagnostics.
        // Do not leak or retain arbitrary provider error content.
        if !(200..300).contains(&status) {
            return Ok(ProviderResponse {
                status,
                body: Vec::new(),
            });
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
        Ok(ProviderResponse {
            status,
            body: bytes,
        })
    }
}

/// Existing editorial POST contract, using the same single-send transport.
/// Preserve its nonempty JSON success and typed HTTP failure semantics.
pub struct SingleJsonPost {
    inner: SingleProviderRequest,
}

impl SingleJsonPost {
    pub fn prepare_bearer(
        endpoint: &str,
        bearer: &str,
        exact_body: Vec<u8>,
        max_response_bytes: usize,
        timeout: Duration,
    ) -> std::result::Result<Self, SingleJsonPostError> {
        use SingleJsonPostError as Error;
        let url = reqwest::Url::parse(endpoint).map_err(|_| Error::InvalidConfiguration)?;
        if url.query().is_some() {
            return Err(Error::InvalidConfiguration);
        }
        Ok(Self {
            inner: SingleProviderRequest::prepare(
                ProviderMethod::Post,
                endpoint,
                ProviderCredential::Bearer(bearer),
                Some(exact_body),
                max_response_bytes,
                timeout,
            )?,
        })
    }

    pub async fn execute(self) -> std::result::Result<Vec<u8>, SingleJsonPostError> {
        use SingleJsonPostError as Error;
        let response = self.inner.execute().await?;
        if !(200..300).contains(&response.status) {
            return Err(Error::HttpStatus(response.status));
        }
        if response.body.is_empty() {
            return Err(Error::OutcomeUnknown);
        }
        Ok(response.body)
    }
}

#[cfg(test)]
mod single_post_tests {
    use super::*;

    #[test]
    fn only_fixed_voyage_posts_use_the_managed_route() {
        for operation in [
            "embeddings",
            "contextualizedembeddings",
            "multimodalembeddings",
            "rerank",
        ] {
            let endpoint = format!("https://api.voyageai.com/v1/{operation}");
            let url = reqwest::Url::parse(&endpoint).unwrap();
            assert!(voyage_post(ProviderMethod::Post, &url));
            assert!(!voyage_post(ProviderMethod::Get, &url));
            assert!(!voyage_post(ProviderMethod::Put, &url));
            let prepared = SingleJsonPost::prepare_bearer(
                &endpoint,
                "fixture",
                b"{}".to_vec(),
                1024,
                Duration::from_secs(5),
            )
            .unwrap();
            assert_eq!(prepared.inner.request.url(), &url);
            assert!(prepared.inner.request.headers()["authorization"].is_sensitive());
        }
        for endpoint in [
            "http://api.voyageai.com/v1/rerank",
            "https://api.voyageai.com.other.test/v1/rerank",
            "https://api.voyageai.com/v1/rerank?x=1",
            "https://api.voyageai.com/v1/batches",
        ] {
            assert!(!voyage_post(
                ProviderMethod::Post,
                &reqwest::Url::parse(endpoint).unwrap()
            ));
        }
    }

    #[test]
    fn google_read_bearer_is_bound_to_read_hosts_and_methods() {
        let prepare = |method, url| {
            SingleProviderRequest::prepare(
                method,
                url,
                ProviderCredential::GoogleReadBearer("fixture"),
                None,
                1024,
                Duration::from_secs(2),
            )
        };
        let url = "https://www.googleapis.com/webmasters/v3/sites";
        assert!(prepare(ProviderMethod::Put, url).is_err());
        assert!(prepare(ProviderMethod::Get, "https://example.org/").is_err());
        let request = prepare(ProviderMethod::Get, url).unwrap().request;
        assert!(request.headers()["authorization"].is_sensitive());
    }

    #[test]
    fn put_has_no_body_and_api_key_is_sensitive_header_only() {
        let prepared = SingleProviderRequest::prepare(
            ProviderMethod::Put,
            "https://www.googleapis.com/webmasters/v3/sites/site/sitemaps/file",
            ProviderCredential::Bearer("disposable-write-fixture"),
            None,
            1024,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(prepared.request.method(), reqwest::Method::PUT);
        assert!(prepared.request.body().is_none());
        let prepared = SingleProviderRequest::prepare(
            ProviderMethod::Get,
            "https://www.googleapis.com/pagespeedonline/v5/runPagespeed?url=https%3A%2F%2Fexample.org",
            ProviderCredential::GoogleApiKey("disposable-key-fixture"),
            None,
            1024,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(prepared.request.headers()["x-goog-api-key"].is_sensitive());
        assert!(!prepared.request.url().as_str().contains("disposable"));
        assert!(SingleProviderRequest::prepare(
            ProviderMethod::Get,
            "https://www.googleapis.com/?key=forged",
            ProviderCredential::GoogleApiKey("disposable-key-fixture"),
            None,
            1024,
            Duration::from_secs(5),
        )
        .is_err());
    }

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
        assert_eq!(prepared.inner.request.method(), reqwest::Method::POST);
        assert_eq!(
            prepared
                .inner
                .request
                .body()
                .and_then(reqwest::Body::as_bytes),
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
