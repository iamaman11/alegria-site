//! Independent admission preparation for a single editorial generation.
//! Evidence observations must come from the authoritative reader, not the
//! caller's assembly or an unverified external file. This module compares
//! typed data and derives an exact envelope; it does not authenticate a
//! reader, create a SQL grant, or authorize a network effect.

use std::collections::BTreeMap;

use editorial_domain::draft_quality::operations::VerifiedSupportInput;
use operation_protocol::{owner_content_hash, RunScope};
use serde::{Deserialize, Serialize};

use crate::editorial_effect_contracts::EditorialEffectFailureV1 as Failure;
use crate::generation::{
    OpenAiEditorialTariffV1, PreparedEditorialGeneration, PreparedOpenAiEditorialRequest,
};
use crate::operation_owner_schema_json::{
    decode_editorial_generation_request, encode_editorial_evidence_snapshot,
};

/// An independent reader supplies the exact current evidence identities,
/// not just an ID or a caller-provided 'fresh' flag. The provenance hash
/// must bind the authoritative rule revision, source and applicability
/// observation. Required links bind independently observed target identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorialEvidenceObservationV1 {
    pub tenant_id: String,
    pub context_key: String,
    pub page_node_key: String,
    pub locale: String,
    pub target_audience: String,
    pub support: Vec<EditorialObservedSupportV1>,
    pub required_links: Vec<EditorialObservedLinkV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorialObservedSupportV1 {
    pub support: VerifiedSupportInput,
    pub provenance_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorialObservedLinkV1 {
    pub target_page_key: String,
    pub provenance_hash: String,
}

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl EditorialEvidenceObservationV1 {
    /// Canonical content identity independent of SQL row order or transport.
    /// The digest is not a signature and does not make input authoritative.
    pub fn snapshot_ref(&self) -> Result<String, Failure> {
        if !bounded(&self.tenant_id, 256)
            || !bounded(&self.context_key, 512)
            || !bounded(&self.page_node_key, 512)
            || !bounded(&self.locale, 32)
            || !bounded(&self.target_audience, 4096)
            || self.support.len() > 256
            || self.required_links.len() > 128
        {
            return Err(Failure::AdmissionRequired);
        }
        let mut canonical = self.clone();
        canonical
            .support
            .sort_by(|a, b| a.support.support_ref.cmp(&b.support.support_ref));
        canonical
            .required_links
            .sort_by(|a, b| a.target_page_key.cmp(&b.target_page_key));
        if canonical
            .support
            .windows(2)
            .any(|p| p[0].support.support_ref == p[1].support.support_ref)
            || canonical
                .required_links
                .windows(2)
                .any(|p| p[0].target_page_key == p[1].target_page_key)
            || canonical.support.iter().any(|e| {
                !bounded(&e.support.support_ref, 512)
                    || e.support.fragment_text.trim().is_empty()
                    || e.support.fragment_text.len() > 65_536
                    || !bounded(&e.support.role_type, 128)
                    || e.support.freshness_class != "fresh"
                    || !bounded(&e.support.source_url, 2048)
                    || !e.support.source_url.starts_with("https://")
                    || !digest(&e.provenance_hash)
            })
            || canonical.required_links.iter().any(|e| {
                !bounded(&e.target_page_key, 512)
                    || e.target_page_key == canonical.page_node_key
                    || !digest(&e.provenance_hash)
            })
        {
            return Err(Failure::AdmissionRequired);
        }
        let bytes = encode_editorial_evidence_snapshot(&canonical)?;
        Ok(format!(
            "editorial-evidence-v1:{}",
            owner_content_hash(&bytes)
        ))
    }

    /// The request may deliberately use a subset of the independently
    /// resolved support pool, but may neither add nor alter a support row.
    /// The full required-link set must match the independent observation.
    pub fn verify(
        &self,
        prepared: &PreparedEditorialGeneration,
        scope: &RunScope,
        context: &str,
    ) -> Result<(), Failure> {
        let input = prepared.input();
        let brief = &input.assembly.brief;
        if self.tenant_id != scope.tenant_id
            || input.scope.tenant_id != scope.tenant_id
            || input.scope.run_id != scope.run_id
            || self.context_key != context
            || self.page_node_key != brief.page_node_key
            || self.locale != brief.locale
            || self.target_audience != brief.target_audience
            || self.snapshot_ref()? != input.truth_snapshot_ref
        {
            return Err(Failure::AdmissionRequired);
        }
        let observed: BTreeMap<_, _> = self
            .support
            .iter()
            .map(|e| (&e.support.support_ref, &e.support))
            .collect();
        if input
            .assembly
            .candidate_support
            .iter()
            .any(|row| observed.get(&row.support_ref).copied() != Some(row))
        {
            return Err(Failure::AdmissionRequired);
        }
        let mut expected: Vec<_> = self
            .required_links
            .iter()
            .map(|e| e.target_page_key.as_str())
            .collect();
        let mut actual: Vec<_> = brief
            .required_link_targets
            .iter()
            .map(String::as_str)
            .collect();
        expected.sort_unstable();
        actual.sort_unstable();
        if expected != actual {
            return Err(Failure::AdmissionRequired);
        }
        Ok(())
    }
}

/// Exact source/command hashes and paid envelope, derived by an issuer from
/// independently read evidence and an operator-provisioned tariff. Only a
/// separately authenticated issuer may persist these fields in the ledger.
pub struct PreparedEditorialAdmission {
    pub source_hash: String,
    pub command_hash: String,
    pub evidence_ref: String,
    pub request: PreparedOpenAiEditorialRequest,
}

pub fn prepare_editorial_admission(
    source: &[u8],
    command: &[u8],
    scope: &RunScope,
    context: &str,
    expected_source_hash: &str,
    expected_command_hash: &str,
    evidence: &EditorialEvidenceObservationV1,
    tariff: &OpenAiEditorialTariffV1,
) -> Result<PreparedEditorialAdmission, Failure> {
    let source_hash = owner_content_hash(source);
    let command_hash = owner_content_hash(command);
    if command != b"{}"
        || source_hash != expected_source_hash
        || command_hash != expected_command_hash
    {
        return Err(Failure::AdmissionRequired);
    }
    let input = decode_editorial_generation_request(source, scope)?;
    let prepared = PreparedEditorialGeneration::prepare(input, scope)?;
    evidence.verify(&prepared, scope, context)?;
    let request = prepared.prepare_openai_chat(tariff)?;
    Ok(PreparedEditorialAdmission {
        source_hash,
        command_hash,
        evidence_ref: evidence.snapshot_ref()?,
        request,
    })
}
