//! Shared, provider-free canonical site identity. The hash and normalization
//! are identical for the domain, database owner and independent caller.
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteScopeError(String);

impl fmt::Display for SiteScopeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for SiteScopeError {}

fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn normalize_component(input: &str) -> String {
    input
        .trim()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

pub fn canonical_scope_tuple(parts: &[(&str, &str)]) -> String {
    let mut normalized = parts
        .iter()
        .map(|(key, value)| (normalize_component(key), normalize_component(value)))
        .filter(|(key, value)| !key.is_empty() && !value.is_empty())
        .collect::<Vec<_>>();
    normalized.sort_by(|a, b| a.0.cmp(&b.0));
    normalized
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn scope_signature(parts: &[(&str, &str)]) -> String {
    blake3_hex(canonical_scope_tuple(parts).as_bytes())
}

const ALLOWED_APPLICANT_PROFILES: &[&str] = &["standard", "minor", "student", "family"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSeoScope {
    pub market: String,
    pub locale: String,
    pub country_code: String,
    pub visa_type: String,
    pub applicant_profile: String,
    pub raw_scope_tuple: String,
    pub scope_signature: String,
}

fn validation_failure(message: impl Into<String>) -> SiteScopeError {
    SiteScopeError(message.into())
}

fn require_non_empty(value: &str, label: &str) -> Result<(), SiteScopeError> {
    if value.trim().is_empty() {
        return Err(validation_failure(format!("{label} is required")));
    }
    Ok(())
}

pub fn normalize_applicant_profile(value: &str) -> Result<String, SiteScopeError> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(validation_failure("SEO applicant_profile is required"));
    }
    if !ALLOWED_APPLICANT_PROFILES.contains(&normalized.as_str()) {
        return Err(validation_failure(format!(
            "unsupported applicant_profile `{}`; allowed: {}",
            value.trim(),
            ALLOWED_APPLICANT_PROFILES.join(", ")
        )));
    }
    Ok(normalized)
}

pub fn derive_scope(
    market: &str,
    locale: &str,
    country_code: &str,
    visa_type: &str,
    applicant_profile: &str,
) -> Result<ValidatedSeoScope, SiteScopeError> {
    let market = market.trim().to_string();
    let locale = locale.trim().to_string();
    let country_code = country_code.trim().to_ascii_uppercase();
    let visa_type = visa_type.trim().to_ascii_lowercase();
    let applicant_profile = normalize_applicant_profile(applicant_profile)?;
    require_non_empty(&market, "SEO market")?;
    require_non_empty(&locale, "SEO locale")?;
    require_non_empty(&country_code, "SEO country_code")?;
    require_non_empty(&visa_type, "SEO visa_type")?;
    let raw_scope_tuple = canonical_scope_tuple(&[
        ("market", &market),
        ("locale", &locale),
        ("country_code", &country_code),
        ("visa_type", &visa_type),
        ("applicant_profile", &applicant_profile),
    ]);
    let scope_signature = scope_signature(&[
        ("market", &market),
        ("locale", &locale),
        ("country_code", &country_code),
        ("visa_type", &visa_type),
        ("applicant_profile", &applicant_profile),
    ]);
    Ok(ValidatedSeoScope {
        market,
        locale,
        country_code,
        visa_type,
        applicant_profile,
        raw_scope_tuple,
        scope_signature,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_identity_is_canonical_and_stable_across_callers() {
        let normalized = derive_scope(" alegria ", "ru-RU", "es", "Tourist", " Standard ").unwrap();
        let canonical = derive_scope("alegria", "ru-RU", "ES", "tourist", "standard").unwrap();
        assert_eq!(normalized, canonical);
        assert_eq!(
            canonical.scope_signature,
            blake3_hex(canonical.raw_scope_tuple.as_bytes())
        );
        assert!(derive_scope("alegria", "ru-RU", "ES", "tourist", "unknown").is_err());
    }
}
