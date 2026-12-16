// Shared typed fixture compiled only in native worker and real Temporal tests.
fn knowledge_operation_sample(tenant_id: &str) -> truth_domain::knowledge_operations::KnowledgeClaimSetV1 {
    use truth_domain::knowledge_model::{
        CardinalityV1, ClaimEvidenceV1, ClaimValidityV1, DecimalV1, EntityRefV1, EvidenceSectionV1,
        KnowledgeClaimV1, KnowledgeSchemaV1, KnowledgeScopeV1, KnowledgeValueTypeV1,
        KnowledgeValueV1, PredicateSpecV1, UnitSpecV1,
    };
    use truth_domain::knowledge_operations::{ClaimWithEvidenceV1, KnowledgeClaimSetV1};
    use truth_domain::operations::{FactApplicabilityV1, FactSourceV1};

    let scope = KnowledgeScopeV1 {
        tenant_id: tenant_id.into(),
        site_key: "furniture".into(),
        topic_key: "dimensions".into(),
    };
    let schema = KnowledgeSchemaV1 {
        scope: scope.clone(),
        schema_key: "products".into(),
        revision: 1,
        entity_types: vec!["table".into()],
        units: vec![UnitSpecV1 {
            key: "mm".into(),
            dimension_key: "length".into(),
        }],
        applicability_dimensions: Vec::new(),
        predicates: vec![PredicateSpecV1 {
            key: "width".into(),
            subject_type: "table".into(),
            value_type: KnowledgeValueTypeV1::Quantity {
                unit_key: "mm".into(),
            },
            cardinality: CardinalityV1::Single,
            applicability_dimensions: Vec::new(),
            global_allowed: true,
        }],
    };
    let claims = [("a", 1600), ("b", 1800)]
        .into_iter()
        .map(|(key, coefficient)| {
            let text = format!("Table width is {coefficient} mm.");
            let source = FactSourceV1 {
                source_key: "manufacturer".into(),
                snapshot_ref: format!("snapshot-{key}"),
                section_id: "dimensions".into(),
            };
            ClaimWithEvidenceV1 {
                claim: KnowledgeClaimV1 {
                    claim_key: key.into(),
                    scope: scope.clone(),
                    schema_key: "products".into(),
                    schema_revision: 1,
                    subject: EntityRefV1 {
                        entity_key: "table-a".into(),
                        entity_type: "table".into(),
                    },
                    predicate_key: "width".into(),
                    value: KnowledgeValueV1::Quantity {
                        value: DecimalV1 {
                            coefficient,
                            scale: 0,
                        },
                        unit_key: "mm".into(),
                    },
                    applicability: FactApplicabilityV1::Global,
                    validity: ClaimValidityV1::Timeless,
                    evidence: ClaimEvidenceV1 {
                        source: source.clone(),
                        section_content_hash: operation_protocol::owner_content_hash(
                            text.as_bytes(),
                        ),
                        quote: text.clone(),
                        byte_start: 0,
                        byte_end: text.len(),
                    },
                },
                section: EvidenceSectionV1 {
                    scope: scope.clone(),
                    source,
                    text,
                },
            }
        })
        .collect();
    KnowledgeClaimSetV1 { schema, claims }
}


fn knowledge_operation_samples(
    tenant_id: &str,
) -> Vec<(operation_protocol::OperationContract, Vec<u8>)> {
    use operation_protocol::Operation;
    use truth_domain::knowledge_operations::{
        AssessKnowledgeCoverage, ClassifyKnowledgeConflicts, CoverageExpectationV1,
        CoverageRequirementV1, KnowledgeCoverageInputV1, ValidateKnowledgeClaims,
        ValidateKnowledgeSchema,
    };
    let input = knowledge_operation_sample(tenant_id);
    let schema = serde_json::to_vec(&input.schema).unwrap();
    let claims = serde_json::to_vec(&input).unwrap();
    let coverage = KnowledgeCoverageInputV1 {
        requirements: vec![CoverageRequirementV1 {
            requirement_key: "width".into(),
            subject: input.claims[0].claim.subject.clone(),
            predicate_key: "width".into(),
            applicability: truth_domain::operations::FactApplicabilityV1::Global,
            expectation: CoverageExpectationV1::Required,
        }],
        schema: input.schema,
        claims: input.claims,
        as_of: truth_domain::knowledge_model::CalendarDateV1 { year: 2026, month: 12, day: 8 },
    };
    use truth_domain::knowledge_review::*;
    let set = ReviewSet { data: knowledge_operation_sample(tenant_id), expected_count: coverage.claims.len() as u32, read_complete: true, conversions: vec![], revision: 1 };
    let policy = CoverageInput { set: set.clone(), policy_key:"width".into(), policy_revision:1, as_of: coverage.as_of, requirements: coverage.requirements.clone(), observed_gaps:Default::default() };
    vec![
        (ValidateKnowledgeSchema::contract(), schema),
        (ValidateKnowledgeClaims::contract(), claims.clone()),
        (ClassifyKnowledgeConflicts::contract(), claims),
        (AssessKnowledgeCoverage::contract(), serde_json::to_vec(&coverage).unwrap()),
        (BuildAuthoredClaims::contract(), serde_json::to_vec(&set).unwrap()),
        (CompareClaims::contract(), serde_json::to_vec(&ConflictInput{set,pair_offset:0}).unwrap()),
        (AssessCoverage::contract(), serde_json::to_vec(&policy).unwrap()),
        (AssessAdmission::contract(), serde_json::to_vec(&AdmissionInput{coverage:policy,claim_key:coverage.claims[0].claim.claim_key.clone()}).unwrap()),
    ]
}
