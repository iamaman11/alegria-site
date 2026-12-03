//! Pure correspondence checks. A successful match is not an authenticity
//! proof, a semantic entailment judgment or a durable write authorization.
//! A runtime consumer MUST independently bind the two actual producer
//! histories to the same PG observation before trusting the supplied DTOs.

use std::collections::{BTreeMap, BTreeSet};

use operation_protocol::owner_content_hash;
use serde::{Deserialize, Serialize};
use source_section_contracts::{raw_section_chunks, DocumentSectionsV1, MAX_RAW_SECTION_BYTES};

use crate::operations::{
    AdjudicateFactsPortsV1, BuildFactAssertionsInputV1, BuildFactAssertionsOutputV1,
    BuildFactAssertionsV1, FactAdjudicationCandidateV1, FactAdjudicationContextV1,
    FactCompletenessV1, FactConflictCandidateV1, FactSourceV1, PureTruthOperation,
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
    InvalidSourceCount,
    ContextMismatch,
    InvalidConfirmedPolicy,
    ConflictingSourcePolicy,
    DuplicateSourceSection,
    DuplicateCandidateIdentity,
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

/// A local typed correspondence input, not a wire-level attestation.
/// Runtime callers must separately verify all three actual producer Histories
/// and the PG -> Acquisition edge for the exact same parent/run/plan.
pub struct SourceDerivationInput<'a> {
    pub observation: &'a TruthSourceObservationV1,
    pub sections: &'a DocumentSectionsV1,
    pub assertions: &'a BuildFactAssertionsOutputV1,
}

/// Prepare the existing TR-06 preview input using source policy and freshness
/// from the observations, never caller-supplied policy overrides. This is a
/// pure transform: the DTOs alone are not proof of authenticity or authority.
/// Completeness remains unknown until an independent semantic assessment
/// exists. The existing adjudicator still returns only a conditional preview.
pub fn prepare_observed_adjudication(
    context_key: &str,
    sources: &[SourceDerivationInput<'_>],
) -> Result<AdjudicateFactsPortsV1, SourceDerivationErrorV1> {
    use SourceDerivationErrorV1 as Error;

    if sources.is_empty() || sources.len() > 64 {
        return Err(Error::InvalidSourceCount);
    }
    if context_key.trim().is_empty() {
        return Err(Error::ContextMismatch);
    }
    // Canonical source order makes the primary/additional split independent
    // of the author's ordering. Source identity is not an independence group.
    let mut ordered: Vec<_> = sources.iter().collect();
    ordered.sort_by(|a, b| {
        let a = &a.observation.source;
        let b = &b.observation.source;
        (&a.source_key, &a.snapshot_ref, &a.section_id).cmp(&(
            &b.source_key,
            &b.snapshot_ref,
            &b.section_id,
        ))
    });
    let mut seen_sections = BTreeSet::new();
    let mut seen_candidates = BTreeSet::new();
    let mut source_records = BTreeMap::<&str, &TruthSourceObservationV1>::new();
    let mut source_policy = BTreeMap::new();
    let mut additional_candidates = Vec::new();

    for (index, item) in ordered.iter().enumerate() {
        let observed = item.observation;
        if observed.context_key != context_key {
            return Err(Error::ContextMismatch);
        }
        match_section_derivation(observed, item.sections)?;
        match_assertion_set(&observed.source, &observed.section_text, item.assertions)?;
        if observed.confirmation_id.trim().is_empty()
            || observed.policy_hash.trim().is_empty()
            || !(1..=5).contains(&observed.policy.trust_level)
            || observed
                .policy
                .independence_group_key
                .as_deref()
                .is_none_or(|key| key.trim().is_empty())
        {
            return Err(Error::InvalidConfirmedPolicy);
        }
        if !seen_sections.insert((
            observed.source.source_key.as_str(),
            observed.source.snapshot_ref.as_str(),
            observed.source.section_id.as_str(),
        )) {
            return Err(Error::DuplicateSourceSection);
        }
        if let Some(previous) =
            source_records.insert(observed.source.source_key.as_str(), observed)
        {
            if previous.confirmation_id != observed.confirmation_id
                || previous.policy_hash != observed.policy_hash
                || previous.policy.authority_class != observed.policy.authority_class
                || previous.policy.trust_level != observed.policy.trust_level
                || previous.policy.independence_group_key != observed.policy.independence_group_key
            {
                return Err(Error::ConflictingSourcePolicy);
            }
        }
        source_policy.insert(observed.source.source_key.clone(), observed.policy.clone());
        for fact in &item.assertions.assertions {
            if !seen_candidates.insert(fact.candidate_id.as_str()) {
                return Err(Error::DuplicateCandidateIdentity);
            }
            if index != 0 {
                additional_candidates.push(FactAdjudicationCandidateV1 {
                    candidate: FactConflictCandidateV1 {
                        source: observed.source.clone(),
                        raw_text: observed.section_text.clone(),
                        fact: fact.clone(),
                    },
                    freshness: observed.freshness,
                    completeness: FactCompletenessV1::Unknown,
                });
            }
        }
    }

    let primary = ordered[0];
    Ok(AdjudicateFactsPortsV1 {
        assertions: primary.assertions.clone(),
        context: FactAdjudicationContextV1 {
            assertion_freshness: primary.observation.freshness,
            assertion_completeness: FactCompletenessV1::Unknown,
            additional_candidates,
            source_policy,
        },
    })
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

    fn assertions_for(
        observed: &TruthSourceObservationV1,
        candidate_id: &str,
    ) -> BuildFactAssertionsOutputV1 {
        use crate::operations::{ExtractedFactV1, FactApplicabilityV1};
        use crate::truth_candidates::TruthParamValue;

        BuildFactAssertionsV1::evaluate(&BuildFactAssertionsInputV1 {
            source: observed.source.clone(),
            raw_text: observed.section_text.clone(),
            facts: vec![ExtractedFactV1 {
                candidate_id: candidate_id.into(),
                subject_key: "kitchen".into(),
                predicate_key: "warranty".into(),
                object: TruthParamValue::Integer(5),
                applicability: FactApplicabilityV1::Global,
                evidence_quote: observed.section_text.clone(),
                span_start: 0,
                span_end: observed.section_text.len(),
                uncertainty_flags: Vec::new(),
            }],
        })
    }

    #[test]
    fn observed_sources_supply_policy_without_inventing_completeness() {
        use crate::operations::{AdjudicateFactsV1, CandidateEvidenceBasisV1};

        let text = "Furniture warranty is 5 years.";
        let sections = DocumentSectionsV1 {
            sections: vec![document(text, "Warranty", 0)],
        };
        let first = observation(text, "Warranty", 0);
        let mut second = first.clone();
        second.source.source_key = "https://installer.test/".into();
        second.source.section_id = "18".into();
        second.freshness = FactFreshnessV1::Stale;
        second.policy.independence_group_key = Some("installer".into());
        let first_assertions = assertions_for(&first, "manufacturer");
        let second_assertions = assertions_for(&second, "installer");
        let a = SourceDerivationInput {
            observation: &first,
            sections: &sections,
            assertions: &first_assertions,
        };
        let b = SourceDerivationInput {
            observation: &second,
            sections: &sections,
            assertions: &second_assertions,
        };
        let prepared = prepare_observed_adjudication("kitchen", &[a, b]).unwrap();
        assert_eq!(prepared.context.source_policy.len(), 2);
        assert_eq!(prepared.context.assertion_freshness, FactFreshnessV1::Fresh);
        assert_eq!(
            prepared.context.assertion_completeness,
            FactCompletenessV1::Unknown
        );
        assert_eq!(prepared.context.additional_candidates.len(), 1);
        assert_eq!(
            prepared.context.additional_candidates[0].freshness,
            FactFreshnessV1::Stale
        );
        assert_eq!(
            AdjudicateFactsV1::evaluate(&prepared).evidence_basis,
            CandidateEvidenceBasisV1::CallerSupplied
        );
    }

    #[test]
    fn observed_adjudication_rejects_foreign_context_and_forged_evidence() {
        use SourceDerivationErrorV1 as Error;

        let text = "Furniture warranty is 5 years.";
        let sections = DocumentSectionsV1 {
            sections: vec![document(text, "Warranty", 0)],
        };
        let observed = observation(text, "Warranty", 0);
        let assertions = assertions_for(&observed, "warranty");
        let source = |observed, assertions| SourceDerivationInput {
            observation: observed,
            sections: &sections,
            assertions,
        };
        assert_eq!(
            prepare_observed_adjudication("other", &[source(&observed, &assertions)]).unwrap_err(),
            Error::ContextMismatch
        );
        let mut forged = assertions.clone();
        forged.raw_text.push('!');
        assert_eq!(
            prepare_observed_adjudication("kitchen", &[source(&observed, &forged)]).unwrap_err(),
            Error::AssertionMismatch
        );
        let mut unconfirmed = observed.clone();
        unconfirmed.confirmation_id.clear();
        assert_eq!(
            prepare_observed_adjudication("kitchen", &[source(&unconfirmed, &assertions)])
                .unwrap_err(),
            Error::InvalidConfirmedPolicy
        );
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
