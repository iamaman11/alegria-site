use super::{valid, AccessError, Cached, Service};
use serde::Deserialize;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Granted {
    token_type: String,
    access_token: String,
    expires_in: u64,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct Denied {
    error: String,
}

pub(super) fn decode(status: u16, body: &[u8], started: Instant) -> Result<Cached, AccessError> {
    use AccessError::*;
    if status != 200 {
        let error = serde_json::from_slice::<Denied>(body).ok();
        return Err(match error.as_ref().map(|e| e.error.as_str()) {
            Some("invalid_grant") => Reauthorize,
            Some("invalid_client" | "unauthorized_client") => InvalidClient,
            Some("invalid_scope") => MissingScope,
            _ => RefreshRejected,
        });
    }
    let grant: Granted = serde_json::from_slice(body).map_err(|_| InvalidResponse)?;
    if !grant.token_type.eq_ignore_ascii_case("bearer")
        || !valid(&grant.access_token)
        || grant.expires_in == 0
        || grant.expires_in > 86400
    {
        return Err(InvalidResponse);
    }
    let margin = 60.min(grant.expires_in / 2);
    let refresh_at = started + Duration::from_secs(grant.expires_in - margin);
    if refresh_at <= Instant::now() {
        return Err(InvalidResponse);
    }
    Ok(Cached {
        token: Arc::from(grant.access_token),
        refresh_at,
        scope: grant.scope,
    })
}

#[derive(Deserialize)]
struct Property {
    #[serde(rename = "permissionLevel")]
    permission: String,
}
#[derive(Deserialize)]
struct Metadata {
    name: String,
}

pub(super) fn verify(service: Service, target: &str, body: &[u8]) -> Result<(), AccessError> {
    use AccessError::*;
    match service {
        Service::SearchConsole => {
            let item: Property = serde_json::from_slice(body).map_err(|_| InvalidResponse)?;
            match item.permission.as_str() {
                "siteOwner" | "siteFullUser" | "siteRestrictedUser" => Ok(()),
                "siteUnverifiedUser" => Err(Forbidden),
                _ => Err(InvalidResponse),
            }
        }
        Service::Analytics => {
            let item: Metadata = serde_json::from_slice(body).map_err(|_| InvalidResponse)?;
            if item.name != format!("properties/{target}/metadata") {
                return Err(InvalidResponse);
            }
            Ok(())
        }
    }
}
