//! One read-only Google account per process. Secrets stay out of Debug,
//! serialization, operation payloads and provider error messages.
mod response_json;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

mod diagnostics;
pub use diagnostics::{AccessError, Check};
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Service {
    SearchConsole,
    Analytics,
}

impl Service {
    fn scope(self) -> &'static str {
        match self {
            Self::SearchConsole => "https://www.googleapis.com/auth/webmasters.readonly",
            Self::Analytics => "https://www.googleapis.com/auth/analytics.readonly",
        }
    }
}

struct OAuth {
    client_id: String,
    client_secret: String,
    refresh_token: String,
}

struct Cached {
    token: Arc<str>,
    refresh_at: Instant,
    scope: Option<String>,
}

/// The identity of this allocation distinguishes a stale 401 from a newer refresh.
pub struct AccessToken(Arc<str>);
impl AccessToken {
    pub fn bearer(&self) -> &str {
        &self.0
    }
}

enum Source<'a> {
    Static(&'a str),
    OAuth(&'a OAuth),
}

enum Mode {
    OAuth(OAuth),
    Static {
        gsc: Option<String>,
        ga4: Option<String>,
    },
}

pub struct GoogleConnection {
    mode: Result<Mode, AccessError>,
    cached: Mutex<Option<Cached>>,
    #[cfg(test)]
    endpoint: Option<String>,
}

fn valid(value: &str) -> bool {
    (1..=8192).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic())
}

impl GoogleConnection {
    pub fn from_env() -> Self {
        Self::load(|name| std::env::var_os(name).map(|v| v.into_string().unwrap_or_default()))
    }

    fn load(get: impl Fn(&str) -> Option<String>) -> Self {
        let mode = match (
            get("GOOGLE_CLIENT_ID"),
            get("GOOGLE_CLIENT_SECRET"),
            get("GOOGLE_REFRESH_TOKEN"),
        ) {
            (None, None, None) => Ok(Mode::Static {
                gsc: get("GSC_ACCESS_TOKEN"),
                ga4: get("GA4_ACCESS_TOKEN"),
            }),
            (Some(client_id), Some(client_secret), Some(refresh_token))
                if valid(&client_id) && valid(&client_secret) && valid(&refresh_token) =>
            {
                Ok(Mode::OAuth(OAuth {
                    client_id,
                    client_secret,
                    refresh_token,
                }))
            }
            _ => Err(AccessError::IncompleteOAuth),
        };
        Self {
            mode,
            cached: Mutex::new(None),
            #[cfg(test)]
            endpoint: None,
        }
    }

    /// Local only. Reject missing configuration before reserving a send.
    pub fn configured(&self, service: Service) -> Result<(), AccessError> {
        self.source(service).map(|_| ())
    }

    fn source(&self, service: Service) -> Result<Source<'_>, AccessError> {
        match self.mode.as_ref().map_err(|e| *e)? {
            Mode::OAuth(config) => Ok(Source::OAuth(config)),
            Mode::Static { gsc, ga4 } => match service {
                Service::SearchConsole => gsc,
                Service::Analytics => ga4,
            }
            .as_deref()
            .filter(|v| valid(v))
            .map(Source::Static)
            .ok_or(AccessError::Missing),
        }
    }

    pub async fn token(&self, service: Service) -> Result<AccessToken, AccessError> {
        let oauth = match self.source(service)? {
            Source::Static(value) => return Ok(AccessToken(Arc::from(value))),
            Source::OAuth(config) => config,
        };
        // One in-flight refresh across concurrent Temporal activities and both APIs.
        let mut slot = self.cached.lock().await;
        if slot
            .as_ref()
            .is_none_or(|entry| Instant::now() >= entry.refresh_at)
        {
            let endpoint = "https://oauth2.googleapis.com/token";
            #[cfg(test)]
            let endpoint = self.endpoint.as_deref().unwrap_or(endpoint);
            *slot = Some(refresh(oauth, endpoint).await?);
        }
        let entry = slot.as_ref().ok_or(AccessError::InvalidResponse)?;
        // Google may omit scope when it is unchanged. The resource API still
        // checks the actual grant. Never substitute the sitemap write slot.
        if entry
            .scope
            .as_ref()
            .is_some_and(|s| !s.split_ascii_whitespace().any(|v| v == service.scope()))
        {
            return Err(AccessError::MissingScope);
        }
        Ok(AccessToken(entry.token.clone()))
    }

    pub async fn invalidate(&self, rejected: &AccessToken) {
        let mut slot = self.cached.lock().await;
        if slot
            .as_ref()
            .is_some_and(|cached| Arc::ptr_eq(&cached.token, &rejected.0))
        {
            *slot = None;
        }
    }
}

async fn refresh(config: &OAuth, endpoint: &str) -> Result<Cached, AccessError> {
    use AccessError::*;
    let started = Instant::now();
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("client_id", &config.client_id)
        .append_pair("client_secret", &config.client_secret)
        .append_pair("refresh_token", &config.refresh_token)
        .finish();
    let client = http_client::google_read_client(Duration::from_secs(15)).map_err(|_| Network)?;
    let mut response = client
        .post(endpoint)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .map_err(|_| Network)?;
    let status = response.status().as_u16();
    match status {
        200 | 400 | 401 => (),
        429 => return Err(Quota),
        500..=599 => return Err(Unavailable),
        _ => return Err(RefreshRejected),
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Network)? {
        if body.len() + chunk.len() > 16384 {
            return Err(InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }
    response_json::decode(status, &body, started)
}
