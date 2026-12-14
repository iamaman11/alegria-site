use super::{GoogleConnection, Mode, Service};
use serde::Serialize;
use std::time::Duration;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessError {
    Missing,
    IncompleteOAuth,
    InvalidClient,
    Reauthorize,
    MissingScope,
    RefreshRejected,
    Network,
    InvalidResponse,
    Unauthorized,
    Forbidden,
    InvalidTarget,
    NotFound,
    Quota,
    Unavailable,
    Rejected,
}

impl AccessError {
    pub fn code(self) -> &'static str {
        use AccessError::*;
        match self {
            Missing => "google.credential_unavailable",
            IncompleteOAuth => "google.oauth_incomplete",
            InvalidClient => "google.oauth_invalid_client",
            Reauthorize => "google.oauth_invalid_grant",
            MissingScope => "google.oauth_missing_scope",
            RefreshRejected => "google.oauth_refresh_rejected",
            Network => "google.connection_failed",
            InvalidResponse => "google.invalid_access_response",
            Unauthorized => "google.token_rejected",
            Forbidden => "google.permission_denied",
            InvalidTarget => "google.invalid_property",
            NotFound => "google.property_not_found",
            Quota => "google.quota_exceeded",
            Unavailable => "google.provider_unavailable",
            Rejected => "google.provider_rejected",
        }
    }

    fn action(self) -> &'static str {
        use AccessError::*;
        match self {
            Missing | IncompleteOAuth => {
                "Configure GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET and GOOGLE_REFRESH_TOKEN"
            }
            InvalidClient => "Check the OAuth client ID and secret",
            Reauthorize => "Grant offline access again for the same OAuth client",
            MissingScope => "Grant the required read-only scope",
            RefreshRejected => "Check OAuth client policy and access to oauth2.googleapis.com",
            Network | InvalidResponse => "Check HTTPS access, proxy and CA trust",
            Unauthorized => "Renew the credential before a new operation",
            Forbidden => "Check property permissions, API enablement and authorized scopes",
            InvalidTarget | NotFound => "Check GSC_SITE_URL or numeric GA4_PROPERTY_ID",
            Quota => "Check the Google API quota before a new operation",
            Unavailable | Rejected => "Check Google API availability and project configuration",
        }
    }
}

/// Contains only fixed diagnostic fields. No targets, headers or responses.
#[derive(Serialize)]
pub struct Check {
    pub status: &'static str,
    mode: &'static str,
    required_scope: &'static str,
    pub http_status: Option<u16>,
    pub code: Option<&'static str>,
    pub next_step: Option<&'static str>,
}

fn endpoint(service: Service, target: &str) -> Result<Url, AccessError> {
    use AccessError::InvalidTarget;
    if target.is_empty()
        || target.len() > 2048
        || target.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(InvalidTarget);
    }
    match service {
        Service::SearchConsole => {
            use google_contracts::SearchPropertyV1;
            let property = match target.strip_prefix("sc-domain:") {
                Some(domain) => SearchPropertyV1::Domain {
                    domain: domain.into(),
                },
                None => SearchPropertyV1::UrlPrefix { url: target.into() },
            };
            property.provider_id().map_err(|_| InvalidTarget)?;
            let mut url = Url::parse("https://www.googleapis.com/webmasters/v3/sites")
                .map_err(|_| InvalidTarget)?;
            url.path_segments_mut()
                .map_err(|_| InvalidTarget)?
                .push(target);
            Ok(url)
        }
        Service::Analytics => {
            if !target
                .parse::<u64>()
                .is_ok_and(|id| id > 0 && id.to_string() == target)
            {
                return Err(InvalidTarget);
            }
            Url::parse(&format!(
                "https://analyticsdata.googleapis.com/v1beta/properties/{target}/metadata"
            ))
            .map_err(|_| InvalidTarget)
        }
    }
}

impl GoogleConnection {
    /// Explicit operator probe only. No reports, mutations or automatic retry.
    pub async fn check(&self, service: Service, target: &str, live: bool) -> Check {
        let mut status = None;
        let result = async {
            self.configured(service)?;
            let url = endpoint(service, target)?;
            #[cfg(test)]
            let url = self
                .endpoint
                .as_ref()
                .map(|base| Url::parse(base).unwrap().join(url.path()).unwrap())
                .unwrap_or(url);
            if !live {
                return Ok(());
            }
            let token = self.token(service).await?;
            use AccessError::*;
            let client =
                http_client::google_read_client(Duration::from_secs(20)).map_err(|_| Network)?;
            let mut response = client
                .get(url)
                .bearer_auth(token.bearer())
                .send()
                .await
                .map_err(|_| Network)?;
            let http = response.status().as_u16();
            status = Some(http);
            match http {
                200 => (),
                401 => {
                    self.invalidate(&token).await;
                    return Err(Unauthorized);
                }
                403 => return Err(Forbidden),
                404 => return Err(NotFound),
                429 => return Err(Quota),
                500..=599 => return Err(Unavailable),
                _ => return Err(Rejected),
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| Network)? {
                if body.len() + chunk.len() > 4_194_304 {
                    return Err(InvalidResponse);
                }
                body.extend_from_slice(&chunk);
            }
            super::response_json::verify(service, target, &body)
        }
        .await;
        Check {
            status: if result.is_err() {
                "error"
            } else if live {
                "ok"
            } else {
                "configured"
            },
            mode: match self.mode {
                Ok(Mode::OAuth(_)) => "oauth",
                Ok(Mode::Static { .. }) => "static",
                Err(_) => "incomplete",
            },
            required_scope: service.scope(),
            http_status: status,
            code: result.err().map(AccessError::code),
            next_step: result.err().map(AccessError::action),
        }
    }
}
