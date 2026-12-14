//! Owner-selected public diagnostic, carried by a native Temporal application
//! failure. Never encode a provider error, input value, credential or stack trace.
use serde::{Deserialize, Serialize};

const PREFIX: &str = "alegria.owner.failure.v1:";
const MAX_CODE_BYTES: usize = 96;
const MAX_ITEM_INDEX: u32 = 65_535;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerFailureDiagnosticV1 {
    pub code: String,
    /// Optional zero-based location in an owner-defined ordered input.
    pub item_index: Option<u32>,
}

/// A typed failure with a public code selected by its owner. Implementations
/// must return a fixed code without input, provider text or credentials.
pub trait PublicOwnerFailure {
    fn public_code(&self) -> &'static str;

    fn temporal_message(&self) -> String {
        OwnerFailureDiagnosticV1 {
            code: self.public_code().into(),
            item_index: None,
        }
        .temporal_message()
    }
}

impl OwnerFailureDiagnosticV1 {
    /// Common ValidateOnly refusal for owners without a more specific public
    /// code. The underlying error may contain arbitrary user-supplied values.
    pub fn validation_rejected() -> Self {
        Self {
            code: "owner.validation_rejected".into(),
            item_index: None,
        }
    }

    fn valid(&self) -> bool {
        !self.code.is_empty()
            && self.code.len() <= MAX_CODE_BYTES
            && self.code.split('.').all(|segment| {
                segment
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_lowercase)
                    && segment.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                    })
            })
            && self.item_index.is_none_or(|index| index <= MAX_ITEM_INDEX)
    }

    /// The caller supplies only known domain codes and numeric locations.
    pub fn temporal_message(&self) -> String {
        if !self.valid() {
            return "owner diagnostic unavailable".into();
        }
        let index = self
            .item_index
            .map_or_else(|| "-".into(), |index| index.to_string());
        format!("{PREFIX}{}:{index}", self.code)
    }

    /// Decode only the canonical bounded envelope; never expose raw errors.
    pub fn from_temporal_message(message: &str) -> Option<Self> {
        if message.len() > PREFIX.len() + MAX_CODE_BYTES + 7 {
            return None;
        }
        let (code, index) = message.strip_prefix(PREFIX)?.split_once(':')?;
        let diagnostic = Self {
            code: code.into(),
            item_index: if index == "-" {
                None
            } else {
                Some(index.parse().ok()?)
            },
        };
        (diagnostic.valid() && diagnostic.temporal_message() == message).then_some(diagnostic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_canonical_safe_diagnostics_are_observed() {
        let diagnostic = OwnerFailureDiagnosticV1 {
            code: "fixture.invalid_item".into(),
            item_index: Some(1),
        };
        assert_eq!(
            OwnerFailureDiagnosticV1::from_temporal_message(&diagnostic.temporal_message()),
            Some(diagnostic)
        );
        for raw in [
            "provider token: secret",
            "alegria.owner.failure.v1:fixture.invalid_item:01",
            "alegria.owner.failure.v1:fixture.invalid_item:65536",
            "alegria.owner.failure.v1:fixture.secret/raw:-",
            "alegria.owner.failure.v1:fixture..invalid:-",
        ] {
            assert!(OwnerFailureDiagnosticV1::from_temporal_message(raw).is_none());
        }
    }
}
