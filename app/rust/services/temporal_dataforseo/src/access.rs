//! Operator settings for the paid worker and its read-only access check.
//! A balance or successful login never grants a paid operation.
use super::paid_provider::{LiveCredentials, LiveDataForSeoHttp, StandardTariff};
use dataforseo_contracts::MAX_REQUEST_COST_USD_MICROS;
use std::ffi::OsString;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AccessError {
    Missing,
    Conflict,
    InvalidSecret,
    InvalidFile,
    InvalidLimit,
    InvalidTariff,
    Network,
    Unauthorized,
    Forbidden,
    PaymentRequired,
    RateLimited,
    LimitReached,
    Unavailable,
    Rejected,
    InvalidResponse,
}

impl AccessError {
    pub fn diagnostic(self) -> (&'static str, &'static str) {
        use AccessError::*;
        match self {
            Missing => (
                "dataforseo.credential_missing",
                "Configure DATAFORSEO_AUTHORIZATION or a private credentials file",
            ),
            Conflict => (
                "dataforseo.credential_conflict",
                "Configure only one credential source",
            ),
            InvalidSecret => (
                "dataforseo.invalid_authorization",
                "Use the API Basic token without the Basic prefix or whitespace",
            ),
            InvalidFile => (
                "dataforseo.invalid_credentials_file",
                "Check the private credentials file format and permissions",
            ),
            InvalidLimit => (
                "dataforseo.invalid_limit",
                "Check DATAFORSEO_MAX_REQUEST_COST_USD_MICROS",
            ),
            InvalidTariff => (
                "dataforseo.invalid_tariff",
                "Check DATAFORSEO_PAID_STANDARD_PAGE_CEILING_USD_MICROS",
            ),
            Network => (
                "dataforseo.connection_failed",
                "Check HTTPS access, CA trust and proxy settings for api.dataforseo.com",
            ),
            Unauthorized => (
                "dataforseo.unauthorized",
                "Check API credentials and the secret binding for api.dataforseo.com",
            ),
            Forbidden => (
                "dataforseo.forbidden",
                "Check account verification and API access restrictions",
            ),
            PaymentRequired => (
                "dataforseo.payment_required",
                "Check funds in the provider account",
            ),
            RateLimited => (
                "dataforseo.rate_limited",
                "Wait for the provider rate limit to reset",
            ),
            LimitReached => (
                "dataforseo.cost_limit_reached",
                "Review the account spending limit",
            ),
            Unavailable => ("dataforseo.unavailable", "Check provider availability"),
            Rejected => (
                "dataforseo.rejected",
                "Check API access in the provider dashboard",
            ),
            InvalidResponse => (
                "dataforseo.invalid_account_response",
                "Verify the free account endpoint response and proxy",
            ),
        }
    }

    pub fn from_status(code: u32) -> Self {
        match code {
            401 | 40100 => Self::Unauthorized,
            403 | 40104 | 40201 => Self::Forbidden,
            402 | 40200 => Self::PaymentRequired,
            429 | 40202 => Self::RateLimited,
            40203 => Self::LimitReached,
            500..=599 | 50000..=59999 => Self::Unavailable,
            _ => Self::Rejected,
        }
    }
}

impl std::fmt::Display for AccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.diagnostic().0)
    }
}
impl std::error::Error for AccessError {}

pub(super) struct Settings {
    pub credentials: LiveCredentials,
    pub max_request_usd_micros: u64,
    pub tariff: Option<StandardTariff>,
}

fn amount(
    value: Option<OsString>,
    minimum: u64,
    error: AccessError,
) -> Result<Option<u64>, AccessError> {
    value
        .map(|value| {
            value
                .to_str()
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|v| (minimum..=MAX_REQUEST_COST_USD_MICROS).contains(v))
                .ok_or(error)
        })
        .transpose()
}

impl Settings {
    pub fn from_env() -> Result<Self, AccessError> {
        Self::load(|name| std::env::var_os(name))
    }

    fn load(get: impl Fn(&str) -> Option<OsString>) -> Result<Self, AccessError> {
        let credentials = LiveCredentials::select(
            get("DATAFORSEO_PAID_CREDENTIALS_FILE"),
            get("DATAFORSEO_AUTHORIZATION"),
        )?;
        let limit = amount(
            get("DATAFORSEO_MAX_REQUEST_COST_USD_MICROS"),
            0,
            AccessError::InvalidLimit,
        )?;
        // A newly bound cloud secret is initially useful only for the free probe.
        // Existing file deployments retain their contract and admission ceilings.
        let max_request_usd_micros = limit.unwrap_or(if credentials.cloud() {
            0
        } else {
            MAX_REQUEST_COST_USD_MICROS
        });
        let tariff = amount(
            get("DATAFORSEO_PAID_STANDARD_PAGE_CEILING_USD_MICROS"),
            1,
            AccessError::InvalidTariff,
        )?
        .map(|normal_page_ceiling_usd_micros| StandardTariff {
            normal_page_ceiling_usd_micros,
        });
        Ok(Self {
            credentials,
            max_request_usd_micros,
            tariff,
        })
    }
}

#[derive(serde::Serialize)]
pub(super) struct Check {
    status: &'static str,
    credential_source: &'static str,
    balance_usd: Option<serde_json::Number>,
    max_request_usd_micros: u64,
    standard_page_ceiling_usd_micros: Option<u64>,
}

pub(super) async fn check(live: bool) -> Result<Check, AccessError> {
    let settings = Settings::from_env()?;
    let credential_source = if settings.credentials.cloud() {
        "cloud"
    } else {
        "file"
    };
    let balance_usd = if live {
        let provider =
            LiveDataForSeoHttp::new(settings.credentials).map_err(|_| AccessError::Network)?;
        Some(provider.balance().await?)
    } else {
        None
    };
    Ok(Check {
        status: if live { "ok" } else { "configured" },
        credential_source,
        balance_usd,
        max_request_usd_micros: settings.max_request_usd_micros,
        standard_page_ceiling_usd_micros: settings.tariff.map(|t| t.normal_page_ceiling_usd_micros),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_configuration_defaults_to_zero_and_validates_operator_limits() {
        let load = |limit: Option<&str>, tariff: Option<&str>| {
            Settings::load(|name| match name {
                "DATAFORSEO_AUTHORIZATION" => Some("opaque_test_binding".into()),
                "DATAFORSEO_MAX_REQUEST_COST_USD_MICROS" => limit.map(Into::into),
                "DATAFORSEO_PAID_STANDARD_PAGE_CEILING_USD_MICROS" => tariff.map(Into::into),
                _ => None,
            })
        };
        let config = load(None, None).unwrap();
        assert_eq!(config.max_request_usd_micros, 0);
        assert!(config.tariff.is_none());
        let config = load(Some("1000"), Some("600")).unwrap();
        assert_eq!(config.max_request_usd_micros, 1000);
        assert_eq!(config.tariff.unwrap().normal_page_ceiling_usd_micros, 600);
        for value in ["-1", "1.5", "", "10000001"] {
            assert_eq!(
                load(Some(value), None).err(),
                Some(AccessError::InvalidLimit)
            );
        }
        assert_eq!(
            load(None, Some("0")).err(),
            Some(AccessError::InvalidTariff)
        );
    }

    #[test]
    fn missing_conflicting_and_malformed_credentials_fail_locally() {
        assert_eq!(Settings::load(|_| None).err(), Some(AccessError::Missing));
        assert_eq!(
            Settings::load(|_| Some("secret".into())).err(),
            Some(AccessError::Conflict)
        );
        for bad in ["", "Basic secret", "secret\nheader", "secret value"] {
            let error = LiveCredentials::select(None, Some(bad.into())).unwrap_err();
            assert_eq!(error, AccessError::InvalidSecret);
            assert!(!error.to_string().contains("secret"));
        }
    }
}
