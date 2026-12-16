//! Owner-issued schemas of the *actual* semantic operation Rust DTOs.
//!
//! Descriptors are generated from `JsonSchema` derives on domain Input and
//! Output types. A compiler error, rather than a silently stale hand-written
//! shape, results if a new operation DTO lacks a generated descriptor.
//! This owner-local function is for trusted installation at deployment; a
//! caller-supplied copy must never become the authoritative schema catalog.
//! Existing V1 Protobuf, V2 plan fingerprints and V3 History stay unchanged.

use std::collections::BTreeMap;
use std::convert::Infallible;

use operation_protocol::{
    named_owner_schema,
    owner_schema_json::{infallible_owner_schema, typed_owner_schema},
    OperationRef, OwnerSchemaErrorV3, PinnedOwnerOperationSchemaV3,
};
use schemars::JsonSchema;
use seo_domain::extraction::contextual::{LocateSpans, MatchMentions};
use seo_domain::extraction::operations::{
    CanonicalizeMentions, EditorialTopics, EntitySpans, LayerRoute, OperationalEntities,
    PureExtractionOperation,
};
use seo_domain::extraction::signal_owner_operations::{
    ExtractCommercialSignals, ExtractSeoSignals,
};

fn extraction_schema<O>() -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
where
    O: PureExtractionOperation<Failure = Infallible>,
    O::Input: JsonSchema,
    O::Output: JsonSchema,
{
    infallible_owner_schema::<O>("semantic.infallible_failure", 1)
}

/// Complete owner-originated structural attestations for all installed
/// `semantic.*` operations. A trusted deployment can register these beside
/// owner routes, without permitting authoring clients to mint descriptors.
pub fn semantic_extraction_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    let schemas = [
        extraction_schema::<LayerRoute>()?,
        extraction_schema::<EntitySpans>()?,
        extraction_schema::<LocateSpans>()?,
        extraction_schema::<MatchMentions>()?,
        extraction_schema::<CanonicalizeMentions>()?,
        extraction_schema::<EditorialTopics>()?,
        extraction_schema::<OperationalEntities>()?,
    ];
    Ok(schemas
        .into_iter()
        .map(|schema| (schema.schema.operation.clone(), schema))
        .collect())
}

/// V3 DTO schemas for the two independent EX-07 signal owners. Their routes
/// are installed by their own workers, so this does not alter the semantic
/// worker's existing operation set or Temporal history.
pub fn signal_extraction_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    let schemas = [
        extraction_schema::<ExtractSeoSignals>()?,
        extraction_schema::<ExtractCommercialSignals>()?,
    ];
    Ok(schemas
        .into_iter()
        .map(|schema| (schema.schema.operation.clone(), schema))
        .collect())
}

/// Source-owned descriptors for independent Knowledge ports. Unlike the
/// historical one-port helper, the enrichment input is two actual artifacts.
pub fn knowledge_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    use seo_domain::knowledge_operations::{EnrichCanonicalMappings, LoadVerifiedRules};
    let schemas = [
        truth_domain::operation_owner_schema_json::knowledge_vector_owner_schema()?,
        named_owner_schema!(EnrichCanonicalMappings, mentions, matches)?,
        typed_owner_schema::<LoadVerifiedRules>()?,
    ];
    Ok(schemas
        .into_iter()
        .map(|schema| (schema.schema.operation.clone(), schema))
        .collect())
}

#[cfg(test)]
mod knowledge_schema_tests {
    use super::*;
    use operation_protocol::Operation;
    use seo_domain::knowledge_operations::{
        EnrichCanonicalMappings, LoadVerifiedRules, SearchCanonicalVectorCandidates,
    };

    #[test]
    fn exact_separate_input_descriptors_match_existing_artifact_identity() {
        let schemas = knowledge_owner_schemas().unwrap();
        let search = SearchCanonicalVectorCandidates::contract();
        let enrich = EnrichCanonicalMappings::contract();
        schemas[&search.reference].validate(&search).unwrap();
        schemas[&enrich.reference].validate(&enrich).unwrap();
        let read = LoadVerifiedRules::contract();
        schemas[&read.reference].validate(&read).unwrap();
        assert_eq!(schemas[&read.reference].schema.inputs.len(), 1);
        assert_eq!(schemas[&enrich.reference].schema.inputs.len(), 2);
        let semantic = CanonicalizeMentions::contract();
        assert_eq!(
            semantic.outputs[&"output".into()],
            enrich.inputs[&"mentions".into()]
        );
    }
}

#[cfg(test)]
#[path = "owner_dto_json.rs"]
mod tests;
