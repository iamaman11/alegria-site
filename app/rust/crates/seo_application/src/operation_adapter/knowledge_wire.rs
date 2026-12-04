//! Strict, independent Knowledge port codec. This does not install a route
//! or grant provider execution authority.
use std::collections::BTreeMap;

use operation_protocol::{
    Operation, OperationContract, OwnerPureOperation, PortId, DAG_MAX_INPUT_BYTES,
    DAG_MAX_RESULT_BYTES,
};
use seo_domain::canonical_mapping::CanonicalMappingOutput;
use seo_domain::knowledge_operations::{
    unresolved_texts, CandidateMatchesV1, CandidateQueryV1, CanonicalEnrichmentInputV1,
    EnrichCanonicalMappings, KnowledgeFailureV1, VerifiedSupportResultV1, VerifiedSupportScopeV1,
};
use serde::{de::DeserializeOwned, Serialize};

fn decode<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T, KnowledgeFailureV1> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(KnowledgeFailureV1::WireInvalid);
    }
    crate::typed_json::decode_lossless(bytes).map_err(|_| KnowledgeFailureV1::WireInvalid)
}

pub fn canonical_enrichment_contract() -> OperationContract {
    EnrichCanonicalMappings::contract()
}

pub fn decode_verified_support_scope(
    bytes: &[u8],
) -> Result<VerifiedSupportScopeV1, KnowledgeFailureV1> {
    let scope: VerifiedSupportScopeV1 = decode(bytes)?;
    scope.validate()?;
    Ok(scope)
}

pub fn encode_verified_support(
    scope: &VerifiedSupportScopeV1,
    result: &VerifiedSupportResultV1,
) -> Result<Vec<u8>, KnowledgeFailureV1> {
    result.validate_for(scope)?;
    encode(result)
}

pub fn decode_candidate_query(bytes: &[u8]) -> Result<CandidateQueryV1, KnowledgeFailureV1> {
    let query: CandidateQueryV1 = decode(bytes)?;
    query.validate()?;
    Ok(query)
}

pub fn encode_candidate_matches(
    query: &CandidateQueryV1,
    matches: &CandidateMatchesV1,
) -> Result<Vec<u8>, KnowledgeFailureV1> {
    matches.validate_for(query)?;
    encode(matches)
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, KnowledgeFailureV1> {
    let bytes = serde_json::to_vec(value).map_err(|_| KnowledgeFailureV1::WireInvalid)?;
    if bytes.len() > DAG_MAX_RESULT_BYTES {
        return Err(KnowledgeFailureV1::ResultTooLarge);
    }
    Ok(bytes)
}

/// For ValidateOnly: check each external port separately. Actual complete
/// coverage is checked when both ports are available at Child execution.
pub fn validate_enrichment_port(port: &PortId, bytes: &[u8]) -> Result<(), KnowledgeFailureV1> {
    match port.as_str() {
        "mentions" => {
            let mentions: CanonicalMappingOutput = decode(bytes)?;
            unresolved_texts(&mentions)?;
        }
        "matches" => {
            let matches: CandidateMatchesV1 = decode(bytes)?;
            matches.validate()?;
        }
        _ => return Err(KnowledgeFailureV1::WireInvalid),
    }
    Ok(())
}

pub fn execute_canonical_enrichment(
    inputs: &BTreeMap<PortId, Vec<u8>>,
) -> Result<Vec<u8>, KnowledgeFailureV1> {
    if inputs.len() != 2 || inputs.values().map(Vec::len).sum::<usize>() > DAG_MAX_INPUT_BYTES {
        return Err(KnowledgeFailureV1::WireInvalid);
    }
    let mentions = inputs
        .get(&PortId::from("mentions"))
        .ok_or(KnowledgeFailureV1::WireInvalid)?;
    let matches = inputs
        .get(&PortId::from("matches"))
        .ok_or(KnowledgeFailureV1::WireInvalid)?;
    let input = CanonicalEnrichmentInputV1 {
        mentions: decode(mentions)?,
        matches: decode(matches)?,
    };
    encode(&EnrichCanonicalMappings::evaluate(&input)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_ports_reject_unknown_and_duplicate_fields_without_serde_loss() {
        assert!(decode_candidate_query(br#"{"texts":["x"],"texts":["y"]}"#).is_err());
        assert!(decode_candidate_query(br#"{"texts":["x"],"extra":1}"#).is_err());
        assert!(decode_candidate_query(br#"{"texts":["x"]}"#).is_ok());
        assert!(
            validate_enrichment_port(&"mentions".into(), br#"{"mappings":[],"extra":1}"#).is_err()
        );
        assert!(validate_enrichment_port(&"unknown".into(), b"{}").is_err());
    }

    #[test]
    fn complete_two_port_evaluation_and_missing_port_denial() {
        let mut inputs = BTreeMap::from([
            ("mentions".into(), br#"{"mappings":[]}"#.to_vec()),
            ("matches".into(), br#"{"collection":"kb_canonical_4","embedding_model":"voyage-4-large","groups":[]}"#.to_vec()),
        ]);
        assert_eq!(
            execute_canonical_enrichment(&inputs).unwrap(),
            br#"{"mappings":[]}"#
        );
        inputs.remove(&PortId::from("matches"));
        assert_eq!(
            execute_canonical_enrichment(&inputs),
            Err(KnowledgeFailureV1::WireInvalid)
        );
    }
}
