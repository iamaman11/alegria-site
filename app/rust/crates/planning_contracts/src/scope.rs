use contracts::generated::alegria::temporal::v1::SeoScopePayload;
use primitives::errors::DomainError;
use truth_domain::site_scope::{derive_scope, scope_signature, ValidatedSeoScope};

/// Decode the Temporal wire type at the boundary; pure SEO identity has no
/// knowledge of protobuf or the workflow transport.
pub fn derive_scope_from_payload(
    scope: &SeoScopePayload,
) -> Result<ValidatedSeoScope, DomainError> {
    let validated = derive_scope(
        &scope.market,
        &scope.locale,
        &scope.country_code,
        &scope.visa_type,
        &scope.applicant_profile,
    )
    .map_err(|error| DomainError::ValidationFailure {
        message: error.to_string(),
    })?;
    if !scope.raw_scope_tuple.trim().is_empty()
        && scope.raw_scope_tuple.trim() != validated.raw_scope_tuple
    {
        return Err(DomainError::ValidationFailure {
            message: "SeoScopePayload.raw_scope_tuple does not match canonical normalized scope"
                .into(),
        });
    }
    if !scope.scope_signature.trim().is_empty()
        && scope.scope_signature.trim() != validated.scope_signature
    {
        return Err(DomainError::ValidationFailure {
            message: "SeoScopePayload.scope_signature does not match normalized scope".into(),
        });
    }
    Ok(validated)
}

/// Missing scope is the explicit planning-default scope. A supplied, invalid
/// scope is never replaced by a caller-controlled signature or a default.
pub fn scope_signature_from_payload(
    scope: Option<&SeoScopePayload>,
) -> Result<String, DomainError> {
    match scope {
        Some(scope) => Ok(derive_scope_from_payload(scope)?.scope_signature),
        None => Ok(scope_signature(&[("scope", "default")])),
    }
}

use crate::{PlanningScopeV1, TopicPlanningScopeV1, VisaPlanningScopeV1};
use truth_domain::site_scope::{canonical_scope_tuple, TopicContextIdentity};

fn invalid_scope(message: &str) -> DomainError {
    DomainError::ValidationFailure {
        message: message.into(),
    }
}

impl PlanningScopeV1 {
    /// Canonicalize a typed scope; neither a supplied tuple nor its hash
    /// constitutes authority. The persisted owner must still check context.
    pub fn normalized(&self) -> Result<Self, DomainError> {
        match self {
            Self::Visa(scope) => {
                let value = derive_scope_from_payload(&scope.into())?;
                Ok(Self::Visa(VisaPlanningScopeV1 {
                    market: value.market,
                    locale: value.locale,
                    country_code: value.country_code,
                    visa_type: value.visa_type,
                    applicant_profile: value.applicant_profile,
                    raw_scope_tuple: Some(value.raw_scope_tuple),
                    scope_signature: Some(value.scope_signature),
                }))
            }
            Self::Topic(scope) => {
                let identity = TopicContextIdentity::new(&scope.site_key, &scope.topic_key)
                    .map_err(|error| invalid_scope(&error.to_string()))?;
                let market = scope.market.trim();
                let locale = scope.locale.trim();
                // Constrain the identity components, not natural-language labels.
                let valid = |value: &str| {
                    (1..=64).contains(&value.len())
                        && value
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                };
                if !valid(market) || !valid(locale) {
                    return Err(invalid_scope("invalid topic market or locale"));
                }
                let parts = [
                    ("subject_kind", "topic"),
                    ("context_key", identity.context_key()),
                    ("market", market),
                    ("locale", locale),
                ];
                let raw = canonical_scope_tuple(&parts);
                let signature = scope_signature(&parts);
                if scope
                    .raw_scope_tuple
                    .as_ref()
                    .is_some_and(|value| value != &raw)
                    || scope
                        .scope_signature
                        .as_ref()
                        .is_some_and(|value| value != &signature)
                {
                    return Err(invalid_scope(
                        "supplied topic scope identity does not match",
                    ));
                }
                Ok(Self::Topic(TopicPlanningScopeV1 {
                    market: market.to_ascii_lowercase(),
                    locale: locale.to_ascii_lowercase(),
                    site_key: scope.site_key.clone(),
                    topic_key: scope.topic_key.clone(),
                    raw_scope_tuple: Some(raw),
                    scope_signature: Some(signature),
                }))
            }
        }
    }

    pub fn signature(&self) -> Result<String, DomainError> {
        match self.normalized()? {
            Self::Visa(scope) => scope.scope_signature,
            Self::Topic(scope) => scope.scope_signature,
        }
        .ok_or_else(|| invalid_scope("missing canonical scope signature"))
    }

    /// The remaining visa-specific SQL and historical protobuf consumers
    /// must refuse a topic instead of manufacturing visa identity fields.
    pub fn visa_payload(&self) -> Result<SeoScopePayload, DomainError> {
        match self {
            Self::Visa(scope) => Ok(scope.into()),
            Self::Topic(_) => Err(invalid_scope(
                "visa-specific owner does not accept topic scope",
            )),
        }
    }
}

pub fn planning_signature(scope: Option<&PlanningScopeV1>) -> Result<String, DomainError> {
    match scope {
        Some(scope) => scope.signature(),
        None => scope_signature_from_payload(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_scope_has_one_canonical_identity_and_disjoint_wire_shape() {
        let value = serde_json::json!({
            "market": "Furniture",
            "locale": "en-GB",
            "site_key": "furniture-shop",
            "topic_key": "warranty"
        });
        let scope: PlanningScopeV1 = serde_json::from_value(value.clone()).unwrap();
        let normalized = scope.normalized().unwrap();
        assert_eq!(normalized.signature().unwrap(), scope.signature().unwrap());
        assert_eq!(normalized.normalized().unwrap(), normalized);
        assert!(scope.visa_payload().is_err());
        let mut mixed = value.clone();
        mixed["visa_type"] = serde_json::json!("tourist");
        assert!(serde_json::from_value::<PlanningScopeV1>(mixed).is_err());
        let mut forged = value;
        forged["scope_signature"] = serde_json::json!("forged");
        let forged: PlanningScopeV1 = serde_json::from_value(forged).unwrap();
        assert!(forged.signature().is_err());
    }

    #[test]
    fn payload_raw_scope_tuple_must_match_canonical_scope() {
        let err = derive_scope_from_payload(&SeoScopePayload {
            market: "alegria-site".to_string(),
            locale: "ru-RU".to_string(),
            country_code: "ES".to_string(),
            visa_type: "tourist".to_string(),
            applicant_profile: "standard".to_string(),
            raw_scope_tuple: "scope=bad".to_string(),
            scope_signature: String::new(),
        })
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("raw_scope_tuple does not match canonical normalized scope"));
    }

    #[test]
    fn invalid_explicit_scope_does_not_trust_a_supplied_signature() {
        let scope = SeoScopePayload {
            market: "alegria-site".into(),
            locale: "ru-RU".into(),
            country_code: "ES".into(),
            visa_type: "tourist".into(),
            applicant_profile: "standard".into(),
            raw_scope_tuple: "invalid tuple".into(),
            scope_signature: "attacker-controlled".into(),
        };
        assert!(scope_signature_from_payload(Some(&scope)).is_err());
        assert_eq!(
            scope_signature_from_payload(None).unwrap(),
            scope_signature(&[("scope", "default")])
        );
    }
}
