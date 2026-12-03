//! Pure correspondence checks. A successful match is not an authenticity
//! proof, a semantic entailment judgment or a durable write authorization.
//! A runtime consumer MUST independently bind the two actual producer
//! histories to the same PG observation before trusting the supplied DTOs.

use operation_protocol::owner_content_hash;
use serde::{Deserialize, Serialize};
use source_section_contracts::{raw_section_chunks, DocumentSectionsV1, MAX_RAW_SECTION_BYTES};

use crate::operations::{
    BuildFactAssertionsInputV1, BuildFactAssertionsOutputV1, BuildFactAssertionsV1, FactSourceV1,
    PureTruthOperation,
};
use crate::source_observation_contract::TruthSourceObservationV1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceDerivationErrorV1 {
    InvalidObservation,
    InvalidDerivedSection,
    MissingSection,
    LocationMismatch,
    TextMismatch,
    AssertionMismatch,
}

/// Match the exact persisted section to the deterministic ACQ-04b output.
/// Raw storage order is the order of the *bounded chunks*, not the DOM
/// heading index, which may contain gaps. Do not search for matching text
/// elsewhere on the page: repeated content must not change its identity.
pub fn match_section_derivation(
    observed: &TruthSourceObservationV1,
    derived: &DocumentSectionsV1,
) -> Result<(), SourceDerivationErrorV1> {
    use SourceDerivationErrorV1 as Error;

    if observed.context_key.trim().is_empty()
        || observed.source.source_key.trim().is_empty()
        || observed.source.snapshot_ref.trim().is_empty()
        || observed.source.section_id.trim().is_empty()
        || observed.heading_path.trim().is_empty()
        || observed.heading_level > 4
        || observed.section_text.trim().is_empty()
        || observed.section_text.len() > MAX_RAW_SECTION_BYTES
        || observed.section_hash != owner_content_hash(observed.section_text.as_bytes())
    {
        return Err(Error::InvalidObservation);
    }

    // Reject malformed derived data anywhere, even after the matched chunk.
    // The full output is bounded by the existing owner envelope at runtime.
    let mut order = 0usize;
    let mut matched = false;
    for section in &derived.sections {
        if section.heading_path.trim().is_empty()
            || section.heading_level > 4
            || section.content_hash != owner_content_hash(section.content_md.as_bytes())
        {
            return Err(Error::InvalidDerivedSection);
        }
        for chunk in raw_section_chunks(&section.content_md) {
            if order == observed.section_order {
                if section.heading_path != observed.heading_path
                    || section.heading_level != observed.heading_level
                    || section.section_type != observed.section_type
                {
                    return Err(Error::LocationMismatch);
                }
                if chunk != observed.section_text {
                    return Err(Error::TextMismatch);
                }
                matched = true;
            }
            order = order.checked_add(1).ok_or(Error::InvalidDerivedSection)?;
        }
    }
    if matched {
        Ok(())
    } else {
        Err(Error::MissingSection)
    }
}

/// Validate the complete assertion set against the exact section, not just
/// its identity or a selected quote. Rebuild with the canonical TR-01
/// operation, including all its span/type/rejection rules.
pub fn match_assertion_set(
    source: &FactSourceV1,
    section_text: &str,
    assertions: &BuildFactAssertionsOutputV1,
) -> Result<(), SourceDerivationErrorV1> {
    use SourceDerivationErrorV1 as Error;

    if &assertions.source != source
        || assertions.raw_text != section_text
        || !assertions.source_identity_present
        || !assertions.rejected.is_empty()
        || assertions.assertions.is_empty()
    {
        return Err(Error::AssertionMismatch);
    }
    let rebuilt = BuildFactAssertionsV1::evaluate(&BuildFactAssertionsInputV1 {
        source: source.clone(),
        raw_text: section_text.to_owned(),
        facts: assertions.assertions.clone(),
    });
    if &rebuilt != assertions {
        return Err(Error::AssertionMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::{FactAuthorityClassV1, FactFreshnessV1, FactSourcePolicyV1};
    use source_section_contracts::{DocumentSectionTypeV1, DocumentSectionV1};

    fn document(text: &str, heading: &str, order: usize) -> DocumentSectionV1 {
        DocumentSectionV1 {
            heading_path: heading.into(),
            heading_level: 2,
            section_order: order,
            section_type: DocumentSectionTypeV1::Other,
            content_md: text.into(),
            content_hash: owner_content_hash(text.as_bytes()),
        }
    }

    fn observation(text: &str, heading: &str, order: usize) -> TruthSourceObservationV1 {
        TruthSourceObservationV1 {
            context_key: "kitchen".into(),
            source: FactSourceV1 {
                source_key: "https://example.test/".into(),
                snapshot_ref: format!("pg-page:1:{}", "a".repeat(64)),
                section_id: "17".into(),
            },
            section_text: text.into(),
            section_hash: owner_content_hash(text.as_bytes()),
            section_order: order,
            heading_path: heading.into(),
            heading_level: 2,
            section_type: DocumentSectionTypeV1::Other,
            confirmation_id: "confirmation".into(),
            policy_hash: "b".repeat(64),
            policy: FactSourcePolicyV1 {
                authority_class: FactAuthorityClassV1::PrimaryAuthority,
                trust_level: 5,
                independence_group_key: Some("manufacturer".into()),
            },
            freshness: FactFreshnessV1::Fresh,
        }
    }

    #[test]
    fn exact_storage_order_and_multilingual_chunks() {
        let text = "Кухня: мебель 🧾 гарантия 5 лет. ".repeat(1100);
        let chunks: Vec<_> = raw_section_chunks(&text).collect();
        assert!(chunks.len() > 2);
        let derived = DocumentSectionsV1 {
            sections: vec![
                document("Intro", "Overview", 0),
                document(&text, "Warranty", 7),
                document("Last section", "Warranty", 9),
            ],
        };
        for (index, chunk) in chunks.iter().enumerate() {
            assert_eq!(
                match_section_derivation(&observation(chunk, "Warranty", index + 1), &derived),
                Ok(()),
            );
        }
        assert_eq!(
            match_section_derivation(
                &observation("Last section", "Warranty", chunks.len() + 1),
                &derived,
            ),
            Ok(()),
        );
        assert_eq!(
            match_section_derivation(
                &observation("Last section", "Warranty", usize::MAX),
                &derived
            ),
            Err(SourceDerivationErrorV1::MissingSection),
        );
    }

    #[test]
    fn coherent_forgery_wrong_location_and_invalid_other_section_fail_closed() {
        use SourceDerivationErrorV1 as Error;
        let mut derived = DocumentSectionsV1 {
            sections: vec![
                document("Furniture warranty is 5 years.", "Furniture", 0),
                document("Hardware warranty is 2 years.", "Hardware", 3),
            ],
        };
        let observed = observation("Furniture warranty is 5 years.", "Furniture", 0);
        assert_eq!(match_section_derivation(&observed, &derived), Ok(()));
        let forged = observation("Furniture warranty is 99 years.", "Furniture", 0);
        assert_eq!(
            match_section_derivation(&forged, &derived),
            Err(Error::TextMismatch)
        );
        let mut wrong = observed.clone();
        wrong.section_order = 1;
        assert_eq!(
            match_section_derivation(&wrong, &derived),
            Err(Error::LocationMismatch)
        );
        wrong = observed.clone();
        wrong.section_hash = "bad".into();
        assert_eq!(
            match_section_derivation(&wrong, &derived),
            Err(Error::InvalidObservation)
        );
        wrong = observed.clone();
        wrong.section_type = DocumentSectionTypeV1::Fees;
        assert_eq!(
            match_section_derivation(&wrong, &derived),
            Err(Error::LocationMismatch)
        );
        derived.sections[1].content_hash = "bad".into();
        assert_eq!(
            match_section_derivation(&observed, &derived),
            Err(Error::InvalidDerivedSection)
        );
    }
}
