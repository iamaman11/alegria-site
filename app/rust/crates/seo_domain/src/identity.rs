use primitives::{context_key, errors::DomainError};

pub use truth_domain::site_scope::ValidatedSeoScope;

pub fn normalize_applicant_profile(value: &str) -> Result<String, DomainError> {
    truth_domain::site_scope::normalize_applicant_profile(value)
        .map_err(|error| validation_failure(error.to_string()))
}

pub fn derive_scope(
    market: &str,
    locale: &str,
    country_code: &str,
    visa_type: &str,
    applicant_profile: &str,
) -> Result<ValidatedSeoScope, DomainError> {
    truth_domain::site_scope::derive_scope(
        market,
        locale,
        country_code,
        visa_type,
        applicant_profile,
    )
    .map_err(|error| validation_failure(error.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedTruthIdentity {
    pub country_code: String,
    pub visa_family: String,
    pub visa_subtype: String,
    pub citizenship_code: String,
    pub context_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedSeoBuildIdentity {
    pub truth: ValidatedTruthIdentity,
    pub scope: ValidatedSeoScope,
}

fn validation_failure(message: impl Into<String>) -> DomainError {
    DomainError::ValidationFailure {
        message: message.into(),
    }
}

fn require_non_empty(value: &str, label: &str) -> Result<(), DomainError> {
    if value.trim().is_empty() {
        return Err(validation_failure(format!("{label} is required")));
    }
    Ok(())
}

pub fn normalize_optional_subtype(value: Option<&str>) -> Option<String> {
    value
        .map(|subtype| subtype.trim().to_ascii_lowercase())
        .filter(|subtype| !subtype.is_empty())
}

pub fn derive_truth_identity(
    country_code: &str,
    visa_family: &str,
    visa_subtype: Option<&str>,
    citizenship_code: &str,
) -> Result<ValidatedTruthIdentity, DomainError> {
    let country_code = country_code.trim().to_ascii_uppercase();
    let visa_family = visa_family.trim().to_ascii_lowercase();
    let visa_subtype = normalize_optional_subtype(visa_subtype).unwrap_or_default();
    let citizenship_code = citizenship_code.trim().to_ascii_uppercase();
    require_non_empty(&country_code, "country_code")?;
    require_non_empty(&visa_family, "visa_family")?;
    require_non_empty(&citizenship_code, "citizenship_code")?;
    let context_key = context_key::normalize_context_key(
        &country_code,
        &visa_family,
        if visa_subtype.is_empty() {
            None
        } else {
            Some(visa_subtype.as_str())
        },
        &citizenship_code,
    )
    .map_err(|err| validation_failure(format!("invalid seo context parts: {err}")))?;
    Ok(ValidatedTruthIdentity {
        country_code,
        visa_family,
        visa_subtype,
        citizenship_code,
        context_key,
    })
}

pub fn truth_identity_tuple(truth: &ValidatedTruthIdentity) -> String {
    format!(
        "country_code={}|visa_family={}|visa_subtype={}|citizenship_code={}",
        truth.country_code, truth.visa_family, truth.visa_subtype, truth.citizenship_code
    )
}

pub fn assert_scope_matches_context(
    scope: &ValidatedSeoScope,
    truth: &ValidatedTruthIdentity,
) -> Result<(), DomainError> {
    if !scope.country_code.eq_ignore_ascii_case(&truth.country_code)
        || !scope.visa_type.eq_ignore_ascii_case(&truth.visa_family)
    {
        return Err(validation_failure(
            "SEO scope must match truth identity country_code and visa_family",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_scope_fields_are_normalized_once() {
        let scope = derive_scope(" alegria-site ", "ru-RU", "es", "Tourist", " Standard ").unwrap();
        assert_eq!(scope.country_code, "ES");
        assert_eq!(scope.visa_type, "tourist");
        assert_eq!(scope.applicant_profile, "standard");
    }
}
