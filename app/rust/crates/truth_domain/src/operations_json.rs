//! JSON is examined only in this owner-local test boundary. Production Truth
//! operations stay typed and provider-free (no generic Value dispatch).

use super::*;
use operation_protocol::{ContractCatalog, IdempotencyPolicy, PortId};
use schemars::schema_for;
use serde_json::{json, Value};

use crate::operation_owner_schema_json::truth_pure_operation_owner_schemas;

#[test]
fn truth_operations_have_distinct_pure_versioned_contracts() {
    let mut registry = ContractCatalog::default();
    registry.register::<JudgeCompletenessV1>().unwrap();
    registry.register::<DetectContradictionsV1>().unwrap();
    registry.register::<ValidateTruthCandidateV1>().unwrap();
    registry.register::<BuildFactAssertionsV1>().unwrap();
    registry.register::<ResolveFactConflictV1>().unwrap();
    registry.register::<AdjudicateFactsV1>().unwrap();
    for contract in [
        JudgeCompletenessV1::contract(),
        DetectContradictionsV1::contract(),
        ValidateTruthCandidateV1::contract(),
        BuildFactAssertionsV1::contract(),
        ResolveFactConflictV1::contract(),
        AdjudicateFactsV1::contract(),
    ] {
        assert_eq!(contract.reference.revision, 1);
        assert_eq!(contract.owner.0, TRUTH_PURE_OWNER);
        assert_eq!(
            contract.inputs.len(),
            if contract.reference == AdjudicateFactsV1::contract().reference {
                2
            } else {
                1
            }
        );
        assert_eq!(contract.outputs.len(), 1);
        assert!(contract.invalidates.is_empty());
        assert!(contract.effects.is_empty());
        assert_eq!(contract.idempotency, IdempotencyPolicy::Pure);
        assert!(!contract.fingerprint().unwrap().0.is_empty());
    }
    assert_ne!(
        JudgeCompletenessV1::contract().reference,
        DetectContradictionsV1::contract().reference
    );
}

#[test]
fn completeness_wire_rejects_unknown_and_ill_typed_fields() {
    let input = json!({
        "section_id":"s1",
        "raw_text":"Срок 15 дней, кроме студентов",
        "source_numeric_tokens":["15"],
        "extracted_numeric_tokens":[],
        "extracted_rule_keys":[]
    });
    let valid: CompletenessInputV1 = serde_json::from_value(input.clone()).unwrap();
    let assessed = JudgeCompletenessV1::evaluate(&valid);
    assert!(assessed.needs_hitl);
    assert!(assessed
        .missing_elements
        .iter()
        .any(|x| x.loss_type == "number"));

    let mut unexpected = input.clone();
    unexpected["parameter_not_defined_by_owner"] = json!(true);
    assert!(serde_json::from_value::<CompletenessInputV1>(unexpected).is_err());

    let mut wrong = input;
    wrong["source_numeric_tokens"] = json!([15]);
    assert!(serde_json::from_value::<CompletenessInputV1>(wrong).is_err());

    let encoded = serde_json::to_value(assessed).unwrap();
    let mut forged = encoded;
    forged["missing_elements"][0]["provider_receipt"] = json!("forged");
    assert!(serde_json::from_value::<CompletenessOutputV1>(forged).is_err());
}

#[test]
fn contradiction_wire_rejects_nested_unknown_fields() {
    let input = json!({
        "run_id":"r1",
        "facts":[{
            "subject_key":"fee",
            "predicate_key":"amount",
            "value_normalized":"80 EUR",
            "source_key":"official",
            "confidence":0.97
        }]
    });
    let valid: ContradictionInputV1 = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(DetectContradictionsV1::evaluate(&valid).decision, "pass");

    let mut unknown = input.clone();
    unknown["facts"][0]["untrusted_command"] = json!("mutate_truth");
    assert!(serde_json::from_value::<ContradictionInputV1>(unknown).is_err());
    let mut wrong = input;
    wrong["facts"][0]["confidence"] = json!("high");
    assert!(serde_json::from_value::<ContradictionInputV1>(wrong).is_err());
}

#[test]
fn truth_owner_dto_schemas_match_concrete_strict_structures() {
    for schema in [
        serde_json::to_value(schema_for!(CompletenessInputV1)).unwrap(),
        serde_json::to_value(schema_for!(ContradictionInputV1)).unwrap(),
    ] {
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], Value::Bool(false));
    }
    let contradiction = serde_json::to_value(schema_for!(ContradictionInputV1)).unwrap();
    let nested = &contradiction["$defs"]["FactAssertionV1"];
    assert_eq!(nested["additionalProperties"], Value::Bool(false));
    assert_eq!(nested["properties"]["confidence"]["type"], "number");
    let output = serde_json::to_value(schema_for!(ContradictionOutputV1)).unwrap();
    assert_eq!(
        output["$defs"]["ConflictCaseV1"]["additionalProperties"],
        false
    );
}

#[test]
fn pinned_owner_schema_is_generated_and_rejects_tampered_nested_field_type() {
    let trusted = truth_pure_operation_owner_schemas().unwrap();
    assert_eq!(trusted.len(), 14);
    use crate::knowledge_operations::{
        AssessKnowledgeCoverage, ClassifyKnowledgeConflicts, ValidateKnowledgeClaims,
        ValidateKnowledgeSchema,
    };
    for operation in [
        ValidateKnowledgeSchema::contract(),
        ValidateKnowledgeClaims::contract(),
        ClassifyKnowledgeConflicts::contract(),
        AssessKnowledgeCoverage::contract(),
        JudgeCompletenessV1::contract(),
        DetectContradictionsV1::contract(),
        ValidateTruthCandidateV1::contract(),
        BuildFactAssertionsV1::contract(),
        ResolveFactConflictV1::contract(),
        AdjudicateFactsV1::contract(),
    ] {
        let pin = trusted.get(&operation.reference).unwrap();
        pin.validate(&operation).unwrap();
        assert_eq!(pin.schema.inputs.len(), operation.inputs.len());
        assert_eq!(pin.schema.outputs.len(), 1);
        assert_eq!(pin.schema.failure.descriptor_bytes.as_slice(), b"false");
        assert_eq!(
            pin.schema.v2_contract_fingerprint,
            operation.fingerprint().unwrap()
        );
        let mut mutated = pin.clone();
        mutated
            .schema
            .inputs
            .values_mut()
            .next()
            .unwrap()
            .descriptor_bytes = b"true".to_vec();
        assert!(mutated.validate(&operation).is_err());
    }
}

#[test]
fn contradiction_owner_adapter_preserves_deterministic_verdict() {
    let facts = vec![
        FactAssertionV1 {
            subject_key: "fee".into(),
            predicate_key: "amount".into(),
            value_normalized: "80 EUR".into(),
            source_key: Some("official".into()),
            confidence: 0.95,
        },
        FactAssertionV1 {
            subject_key: "fee".into(),
            predicate_key: "amount".into(),
            value_normalized: "120 EUR".into(),
            source_key: Some("other".into()),
            confidence: 0.91,
        },
    ];
    let first = DetectContradictionsV1::evaluate(&ContradictionInputV1 {
        run_id: "r1".into(),
        facts: facts.clone(),
    });
    let second = DetectContradictionsV1::evaluate(&ContradictionInputV1 {
        run_id: "r1".into(),
        facts: facts.into_iter().rev().collect(),
    });
    assert!(first.is_blocked);
    assert!(first.needs_hitl);
    assert_eq!(first.conflict_count, 1);
    assert_eq!(first.conflicts[0].severity, "critical");
    assert_eq!(first.decision, second.decision);
    assert_eq!(
        first.conflicts[0].value_left,
        second.conflicts[0].value_left
    );
}

#[test]
fn candidate_validation_reports_evidence_without_verifying_the_source() {
    let valid = r#"{"candidate":{"rule_candidate_id":"candidate-1","context_key":"context-1","role":"DOCUMENT_REQUIRED","concept_canonical_key":"passport","raw_mention":"valid passport","params":{"document":"passport"},"scope":{},"unresolved_applicability":false,"severity":"required","derivation_type":"deterministic","confidence":0.9,"evidence_section_id":1,"evidence_quote":"The applicant must submit a valid passport.","span_start":0,"span_end":43,"source_key":"source-1","source_tier":"official","source_snapshot_hash":"fixture-snapshot","is_numeric":false,"is_range":false,"is_incomplete":false,"uncertainty_flags":[]},"raw_text":"The applicant must submit a valid passport."}"#;
    let input: CandidateValidationInputV1 = serde_json::from_str(valid).unwrap();
    let result = ValidateTruthCandidateV1::evaluate(&input);
    assert_eq!(result.status, CandidateValidationStatusV1::Structured);
    assert_eq!(
        result.evidence_basis,
        CandidateEvidenceBasisV1::CallerSupplied
    );
    assert_eq!(result, ValidateTruthCandidateV1::evaluate(&input));
    let mut wrong = input.clone();
    wrong.candidate.evidence_quote = "invented quote".into();
    let rejected = ValidateTruthCandidateV1::evaluate(&wrong);
    assert_eq!(rejected.status, CandidateValidationStatusV1::Rejected);
    assert!(rejected
        .issues
        .iter()
        .any(|issue| issue.code == "evidence_quote_mismatch"));
    let mut unresolved = input;
    unresolved.candidate.unresolved_applicability = true;
    assert_eq!(
        ValidateTruthCandidateV1::evaluate(&unresolved).status,
        CandidateValidationStatusV1::NeedsHitl
    );
    use crate::operation_owner_schema_json::{validate_truth_pure_input, TruthPureWireError};
    let operation = ValidateTruthCandidateV1::contract().reference;
    validate_truth_pure_input(&operation, valid.as_bytes()).unwrap();
    let duplicate = valid.replace(
        r#""document":"passport""#,
        r#""document":"passport","document":"other""#,
    );
    assert_ne!(valid, duplicate);
    assert_eq!(
        validate_truth_pure_input(&operation, duplicate.as_bytes()),
        Err(TruthPureWireError::InvalidInput)
    );
    assert_eq!(
        validate_truth_pure_input(&operation, br#"{"candidate":{"rule_candidate_id":"candidate-1","context_key":"context-1","role":"DOCUMENT_REQUIRED","concept_canonical_key":"passport","raw_mention":"valid passport","params":{"document":"passport"},"scope":{},"unresolved_applicability":false,"severity":"required","derivation_type":"deterministic","confidence":0.9,"evidence_section_id":1,"evidence_quote":"The applicant must submit a valid passport.","span_start":0,"span_end":43,"source_key":"source-1","source_tier":"official","source_snapshot_hash":"fixture-snapshot","is_numeric":false,"is_range":false,"is_incomplete":false,"uncertainty_flags":[],"verified":true},"raw_text":"The applicant must submit a valid passport."}"#),
        Err(TruthPureWireError::InvalidInput)
    );
}

#[test]
fn build_fact_assertions_preserves_generic_scope_and_exact_caller_evidence() {
    let source = "Мебель: 5 лет. Фурнитура: 2 года.";
    let mut input: BuildFactAssertionsInputV1 = serde_json::from_str(
        r#"{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","facts":[{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}]}"#,
    )
    .unwrap();
    input.raw_text = source.into();
    let mut furniture = input.facts[0].clone();
    furniture.evidence_quote = "Мебель: 5 лет.".into();
    furniture.span_end = furniture.evidence_quote.len();
    let mut hardware = furniture.clone();
    hardware.candidate_id = "hardware-1".into();
    hardware.object = TruthParamValue::object([
        ("amount", TruthParamValue::Integer(2)),
        ("unit", TruthParamValue::Text("year".into())),
    ]);
    hardware.applicability = FactApplicabilityV1::Scoped {
        dimensions: BTreeMap::from([("component".into(), "hardware".into())]),
    };
    hardware.evidence_quote = "Фурнитура: 2 года.".into();
    hardware.span_start = source.find(&hardware.evidence_quote).unwrap();
    hardware.span_end = hardware.span_start + hardware.evidence_quote.len();
    let mut unknown = hardware.clone();
    unknown.candidate_id = "unknown-scope".into();
    unknown.applicability = FactApplicabilityV1::Unknown;
    unknown.uncertainty_flags = vec!["applicability_unresolved".into()];
    input.facts = vec![hardware.clone(), unknown.clone(), furniture.clone()];
    let output = BuildFactAssertionsV1::evaluate(&input);
    assert_eq!(
        output.evidence_basis,
        CandidateEvidenceBasisV1::CallerSupplied
    );
    assert_eq!(
        output.assertions,
        vec![furniture.clone(), hardware, unknown]
    );
    assert!(output.rejected.is_empty());
    input.facts.reverse();
    assert_eq!(output, BuildFactAssertionsV1::evaluate(&input));

    let mut forged = furniture.clone();
    forged.candidate_id = "forged".into();
    forged.span_start = 1; // not a UTF-8 character boundary
    let mut scope = furniture.clone();
    scope.candidate_id = "empty-scope".into();
    scope.applicability = FactApplicabilityV1::Scoped {
        dimensions: BTreeMap::new(),
    };
    let mut nonfinite = furniture.clone();
    nonfinite.candidate_id = "nonfinite".into();
    nonfinite.object = TruthParamValue::Decimal(f64::NAN);
    input.facts = vec![furniture.clone(), forged, scope, furniture, nonfinite];
    let rejected = BuildFactAssertionsV1::evaluate(&input);
    assert!(rejected.assertions.is_empty());
    assert_eq!(rejected.rejected.len(), 4);
    let reasons: Vec<_> = rejected.rejected.iter().map(|item| item.reason).collect();
    assert!(reasons.contains(&FactBuildRejectionV1::InvalidEvidenceSpan));
    assert!(reasons.contains(&FactBuildRejectionV1::InvalidApplicability));
    assert!(reasons.contains(&FactBuildRejectionV1::InvalidObject));
    assert!(reasons.contains(&FactBuildRejectionV1::DuplicateCandidateId));
}

#[test]
fn build_fact_assertions_wire_rejects_duplicate_keys_and_forged_authority() {
    use crate::operation_owner_schema_json::{validate_truth_pure_input, TruthPureWireError};
    let operation = BuildFactAssertionsV1::contract().reference;
    let valid = r#"{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","facts":[{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}]}"#;
    validate_truth_pure_input(&operation, valid.as_bytes()).unwrap();
    for invalid in [
        valid.replace(r#""amount":5"#, r#""amount":5,"amount":2"#),
        valid.replace(
            r#""candidate_id":"furniture-1""#,
            r#""candidate_id":"furniture-1","verified":true"#,
        ),
    ] {
        assert_ne!(valid, invalid);
        assert_eq!(
            validate_truth_pure_input(&operation, invalid.as_bytes()),
            Err(TruthPureWireError::InvalidInput)
        );
    }
}

#[test]
fn conflict_resolution_requires_explicit_disjointness_and_never_chooses_a_winner() {
    use FactConflictDispositionV1 as Disposition;
    use FactConflictReasonV1 as Reason;

    let mut input: ResolveFactConflictInputV1 = serde_json::from_str(
        r#"{"left":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"furniture warranty is 5 years.","fact":{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"right":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty-hardware"},"raw_text":"hardware warranty is 2 years.","fact":{"candidate_id":"hardware-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":2,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"hardware"}},"evidence_quote":"hardware warranty is 2 years.","span_start":0,"span_end":29,"uncertainty_flags":[]}},"single_value_dimensions":["component"]}"#,
    )
    .unwrap();
    let result = ResolveFactConflictV1::evaluate(&input);
    assert_eq!(
        result.disposition,
        Disposition::DistinctApplicabilityUnderSuppliedPolicy
    );
    assert_eq!(result.reason, Reason::MutuallyExclusiveDimension);
    assert_eq!(result.exclusive_dimension.as_deref(), Some("component"));
    assert_eq!(
        result.evidence_basis,
        CandidateEvidenceBasisV1::CallerSupplied
    );
    std::mem::swap(&mut input.left, &mut input.right);
    let reversed = ResolveFactConflictV1::evaluate(&input);
    assert_eq!(reversed.disposition, result.disposition);
    assert_eq!(reversed.exclusive_dimension, result.exclusive_dimension);

    input.single_value_dimensions.clear();
    let unresolved = ResolveFactConflictV1::evaluate(&input);
    assert_eq!(unresolved.disposition, Disposition::NeedsReview);
    assert_eq!(unresolved.reason, Reason::ScopeDisjointnessNotEstablished);

    input.right.fact.applicability = input.left.fact.applicability.clone();
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).reason,
        Reason::DifferentValues
    );
    input.right.fact.applicability = FactApplicabilityV1::Global;
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).reason,
        Reason::DifferentValues
    );
    input.right.fact.applicability = input.left.fact.applicability.clone();
    input.right.fact.object = input.left.fact.object.clone();
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).disposition,
        Disposition::SameTypedValue
    );
    input.right.fact.object = TruthParamValue::Decimal(35.000000001);
    input.left.fact.object = TruthParamValue::Decimal(35.000000002);
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).reason,
        Reason::DifferentValues
    );
    input.right.fact.applicability = FactApplicabilityV1::Unknown;
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).reason,
        Reason::UncertainEvidenceOrApplicability
    );

    input.right.fact.evidence_quote = "invented quote".into();
    let rejected = ResolveFactConflictV1::evaluate(&input);
    assert_eq!(rejected.disposition, Disposition::InvalidInput);
    assert_eq!(
        rejected.right_rejection,
        Some(FactBuildRejectionV1::InvalidEvidenceSpan)
    );
}

#[test]
fn conflict_resolution_does_not_treat_duplicate_evidence_as_corroboration() {
    use FactConflictReasonV1 as Reason;

    let mut input: ResolveFactConflictInputV1 = serde_json::from_str(
        r#"{"left":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"furniture warranty is 5 years.","fact":{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"right":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty-hardware"},"raw_text":"hardware warranty is 2 years.","fact":{"candidate_id":"hardware-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":2,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"hardware"}},"evidence_quote":"hardware warranty is 2 years.","span_start":0,"span_end":29,"uncertainty_flags":[]}},"single_value_dimensions":["component"]}"#,
    )
    .unwrap();
    input.right = input.left.clone();
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).reason,
        Reason::DuplicateCandidateIdentity
    );
    input.right.raw_text.push_str(" Other text.");
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).reason,
        Reason::InconsistentSectionEvidence
    );
    input.right = input.left.clone();
    input.right.fact.candidate_id = "other-id".into();
    input.right.fact.predicate_key = "delivery_time".into();
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).reason,
        Reason::DifferentSubjectOrPredicate
    );
    input.single_value_dimensions.insert(" ".into());
    assert_eq!(
        ResolveFactConflictV1::evaluate(&input).reason,
        Reason::InvalidScopePolicy
    );
}

#[test]
fn conflict_resolution_wire_rejects_authority_and_duplicate_scope_keys() {
    use crate::operation_owner_schema_json::{validate_truth_pure_input, TruthPureWireError};
    let operation = ResolveFactConflictV1::contract().reference;
    let valid = r#"{"left":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty"},"raw_text":"furniture warranty is 5 years.","fact":{"candidate_id":"furniture-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"right":{"source":{"source_key":"manufacturer","snapshot_ref":"caller-snapshot-1","section_id":"warranty-hardware"},"raw_text":"hardware warranty is 2 years.","fact":{"candidate_id":"hardware-1","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":2,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"hardware"}},"evidence_quote":"hardware warranty is 2 years.","span_start":0,"span_end":29,"uncertainty_flags":[]}},"single_value_dimensions":["component"]}"#;
    validate_truth_pure_input(&operation, valid.as_bytes()).unwrap();
    for invalid in [
        valid.replace(
            r#""component":"furniture""#,
            r#""component":"furniture","component":"hardware""#,
        ),
        valid.replace(
            r#""candidate_id":"furniture-1""#,
            r#""candidate_id":"furniture-1","verified":true"#,
        ),
    ] {
        assert_ne!(valid, invalid);
        assert_eq!(
            validate_truth_pure_input(&operation, invalid.as_bytes()),
            Err(TruthPureWireError::InvalidInput)
        );
    }
}

fn adjudication_fixture() -> AdjudicateFactsInputV1 {
    serde_json::from_str(
        r#"{"candidates":[{"candidate":{"source":{"source_key":"manufacturer","snapshot_ref":"manufacturer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","fact":{"candidate_id":"a","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"freshness":"fresh","completeness":"complete"},{"candidate":{"source":{"source_key":"installer","snapshot_ref":"installer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","fact":{"candidate_id":"b","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"freshness":"fresh","completeness":"complete"}],"source_policy":{"manufacturer":{"authority_class":"primary_authority","trust_level":5,"independence_group_key":"group-a"},"installer":{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"group-b"}}}"#,
    )
    .unwrap()
}

#[test]
fn adjudication_never_promotes_caller_supplied_policy_to_verified_truth() {
    use FactAdjudicationStatusV1 as Status;

    let mut input = adjudication_fixture();
    let result = evaluate_adjudication(&input);
    assert_eq!(result.status, Status::ConditionalSupport);
    assert_eq!(
        result.evidence_basis,
        CandidateEvidenceBasisV1::CallerSupplied
    );
    assert_eq!(result.decisions.len(), 2);
    assert!(result
        .decisions
        .iter()
        .all(|decision| decision.status == Status::ConditionalSupport));
    assert_eq!(
        AdjudicateFactsV1::contract().outputs[&"output".into()]
            .id
            .as_str(),
        "truth.adjudication_preview"
    );
    let encoded = serde_json::to_string(&result).unwrap();
    assert!(!encoded.contains("\"verified\""));
    input.candidates.reverse();
    assert_eq!(result, evaluate_adjudication(&input));

    input.source_policy.remove("installer");
    assert_eq!(evaluate_adjudication(&input).status, Status::NeedsReview);
    input = adjudication_fixture();
    input
        .source_policy
        .get_mut("installer")
        .unwrap()
        .independence_group_key = Some("group-a".into());
    assert_eq!(evaluate_adjudication(&input).status, Status::NeedsReview);
    input = adjudication_fixture();
    input.candidates.pop();
    assert_eq!(evaluate_adjudication(&input).status, Status::NeedsReview);
}

#[test]
fn adjudication_rechecks_evidence_identity_scope_and_exact_values() {
    use FactAdjudicationIssueV1 as Issue;
    use FactAdjudicationStatusV1 as Status;

    let mut input = adjudication_fixture();
    input.candidates[1].candidate.fact.object = TruthParamValue::Integer(3);
    let result = evaluate_adjudication(&input);
    assert_eq!(result.status, Status::NeedsReview);
    assert_eq!(result.contradiction_count, 1);
    input.candidates[1].candidate.fact.applicability = FactApplicabilityV1::Global;
    assert_eq!(
        evaluate_adjudication(&input).group_issue,
        Some(Issue::MixedIdentityOrApplicability)
    );
    input = adjudication_fixture();
    input.candidates[1].freshness = FactFreshnessV1::Stale;
    assert_eq!(evaluate_adjudication(&input).status, Status::NeedsReview);
    input.candidates[1].candidate.fact.evidence_quote = "forged".into();
    let result = evaluate_adjudication(&input);
    assert_eq!(result.status, Status::Rejected);
    assert_eq!(result.group_issue, Some(Issue::InvalidEvidence));
    assert_eq!(
        result.decisions[1].rejection,
        Some(FactBuildRejectionV1::InvalidEvidenceSpan)
    );
    input = adjudication_fixture();
    input.candidates.push(input.candidates[0].clone());
    assert_eq!(
        evaluate_adjudication(&input).group_issue,
        Some(Issue::DuplicateCandidateIdentity)
    );
}

#[test]
fn adjudication_wire_rejects_caller_override_and_duplicate_registry_keys() {
    use crate::operation_owner_schema_json::{validate_truth_pure_port, TruthPureWireError};
    let operation = AdjudicateFactsV1::contract().reference;
    let valid = r#"{"assertion_freshness":"fresh","assertion_completeness":"complete","additional_candidates":[{"candidate":{"source":{"source_key":"installer","snapshot_ref":"installer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","fact":{"candidate_id":"b","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"freshness":"fresh","completeness":"complete"}],"source_policy":{"manufacturer":{"authority_class":"primary_authority","trust_level":5,"independence_group_key":"group-a"},"installer":{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"group-b"}}}"#;
    let port = PortId::from("context");
    validate_truth_pure_port(&operation, &port, valid.as_bytes()).unwrap();
    for invalid in [
        valid.replace(
            r#""trust_level":5"#,
            r#""trust_level":5,"override_eligible":true"#,
        ),
        valid.replace(r#""trust_level":5"#, r#""trust_level":5,"trust_level":1"#),
    ] {
        assert_ne!(valid, invalid);
        assert_eq!(
            validate_truth_pure_port(&operation, &port, invalid.as_bytes()),
            Err(TruthPureWireError::InvalidInput)
        );
    }
}

#[test]
fn produced_assertions_are_scoped_to_the_exact_registered_operation_and_port() {
    use crate::operation_owner_schema_json::{supports_produced, truth_pure_contract};
    let contract = AdjudicateFactsV1::contract();
    let mut reference = contract.reference.clone();
    assert_eq!(truth_pure_contract(&reference), Some(&contract));
    let assertions = PortId::from("assertions");
    assert!(supports_produced(&reference, &assertions));
    assert!(!supports_produced(&reference, &PortId::from("context")));
    assert!(!supports_produced(&reference, &PortId::from("input")));
    assert!(!supports_produced(
        &BuildFactAssertionsV1::contract().reference,
        &assertions
    ));
    reference.revision += 1;
    assert!(truth_pure_contract(&reference).is_some());
    assert!(!supports_produced(&reference, &assertions));
    reference.revision += 1;
    assert!(!supports_produced(&reference, &assertions));
    assert!(truth_pure_contract(&reference).is_none());
}

#[test]
fn adjudication_ports_reuse_exact_assertion_set_and_preserve_rejections() {
    use crate::operation_owner_schema_json::{
        execute_truth_pure_ports, validate_truth_pure_port, TruthPureWireError,
    };
    let build: BuildFactAssertionsInputV1 = serde_json::from_str(
        r#"{"source":{"source_key":"manufacturer","snapshot_ref":"manufacturer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","facts":[{"candidate_id":"a","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}]}"#,
    )
    .unwrap();
    let mut input = AdjudicateFactsPortsV1 {
        assertions: BuildFactAssertionsV1::evaluate(&build),
        context: serde_json::from_str(r#"{"assertion_freshness":"fresh","assertion_completeness":"complete","additional_candidates":[{"candidate":{"source":{"source_key":"installer","snapshot_ref":"installer-snapshot","section_id":"warranty"},"raw_text":"Furniture warranty is 5 years.","fact":{"candidate_id":"b","subject_key":"kitchen","predicate_key":"warranty","object":{"amount":5,"unit":"year"},"applicability":{"kind":"scoped","dimensions":{"component":"furniture"}},"evidence_quote":"Furniture warranty is 5 years.","span_start":0,"span_end":30,"uncertainty_flags":[]}},"freshness":"fresh","completeness":"complete"}],"source_policy":{"manufacturer":{"authority_class":"primary_authority","trust_level":5,"independence_group_key":"group-a"},"installer":{"authority_class":"official_publisher","trust_level":4,"independence_group_key":"group-b"}}}"#).unwrap(),
    };
    let operation = AdjudicateFactsV1::contract();
    assert_eq!(
        operation.inputs[&"assertions".into()],
        BuildFactAssertionsV1::contract().outputs[&"output".into()]
    );
    let assertions = serde_json::to_vec(&input.assertions).unwrap();
    let context = serde_json::to_vec(&input.context).unwrap();
    let ports = BTreeMap::from([
        (PortId::from("assertions"), assertions.as_slice()),
        (PortId::from("context"), context.as_slice()),
    ]);
    for (port, payload) in &ports {
        validate_truth_pure_port(&operation.reference, port, payload).unwrap();
    }
    let output = execute_truth_pure_ports(&operation.reference, &ports).unwrap();
    assert_eq!(
        serde_json::from_slice::<AdjudicateFactsOutputV1>(&output).unwrap(),
        AdjudicateFactsV1::evaluate(&input)
    );
    assert_eq!(
        AdjudicateFactsV1::evaluate(&input).status,
        FactAdjudicationStatusV1::ConditionalSupport
    );
    let mut wrong_port = ports.clone();
    wrong_port.remove(&PortId::from("context"));
    wrong_port.insert(PortId::from("input"), context.as_slice());
    let mut extra = ports.clone();
    extra.insert(PortId::from("extra"), context.as_slice());
    let swapped = BTreeMap::from([
        (PortId::from("assertions"), context.as_slice()),
        (PortId::from("context"), assertions.as_slice()),
    ]);
    for invalid in [wrong_port, extra, swapped] {
        assert_eq!(
            execute_truth_pure_ports(&operation.reference, &invalid),
            Err(TruthPureWireError::InvalidInput)
        );
    }
    let incomplete = BTreeMap::from([(PortId::from("assertions"), assertions.as_slice())]);
    assert_eq!(
        execute_truth_pure_ports(&operation.reference, &incomplete),
        Err(TruthPureWireError::InvalidInput)
    );
    input.assertions.rejected.push(RejectedFactV1 {
        candidate_id: "bad".into(),
        reason: FactBuildRejectionV1::InvalidEvidenceSpan,
    });
    let result = AdjudicateFactsV1::evaluate(&input);
    assert_eq!(result.status, FactAdjudicationStatusV1::Rejected);
    assert_eq!(
        result.group_issue,
        Some(FactAdjudicationIssueV1::RejectedAssertionSet)
    );
    assert_eq!(result.decisions.len(), 3);
    assert!(result
        .decisions
        .iter()
        .all(|decision| decision.status == FactAdjudicationStatusV1::Rejected));
}

#[test]
fn generic_knowledge_wire_rejects_unknown_nested_fields_and_untyped_values() {
    use crate::knowledge_model::KnowledgeValueV1;
    assert!(serde_json::from_str::<KnowledgeValueV1>(
        r#"{"kind":"quantity","value":{"coefficient":1,"scale":0,"unknown":true},"unit_key":"mm"}"#
    )
    .is_err());
    assert!(serde_json::from_str::<KnowledgeValueV1>(r#"{"kind":"integer","value":"1"}"#).is_err());
    assert!(
        serde_json::from_str::<KnowledgeValueV1>(r#"{"kind":"truth","verified":true}"#).is_err()
    );
}

#[test]
fn authored_source_wire_rejects_manual_identity() {
    use crate::authored_source::AuthoredSourceImportV1;
    let input = json!({
        "scope": {"tenant_id":"tenant","site_key":"catalog","topic_key":"furniture"},
        "origin":"customer_question",
        "origin_reference":"interview 1",
        "permission":"internal_research",
        "observed_at_utc_seconds":123,
        "text":"Exact material"
    });
    let valid: AuthoredSourceImportV1 = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(valid.validate("tenant"), Ok(()));
    for field in ["source_key", "snapshot_key"] {
        let mut forged = input.clone();
        forged[field] = json!("manual");
        assert!(serde_json::from_value::<AuthoredSourceImportV1>(forged).is_err());
    }
}

#[test]
fn edition_metadata_can_describe_market_or_language_independently() {
    use crate::knowledge_editions::{Edition, SourceEvidenceQuery, Window};
    use crate::knowledge_model::KnowledgeScopeV1;

    let query = |edition| SourceEvidenceQuery {
        window: Window {
            scope: KnowledgeScopeV1 {
                tenant_id: "tenant".into(),
                site_key: "catalog".into(),
                topic_key: "furniture".into(),
            },
            edition,
            snapshot: None,
            offset: 0,
            limit: 1,
        },
        source_key: None,
        snapshot_ref: None,
    };
    assert!(query(None).validate("tenant").is_ok());
    for json in [
        serde_json::json!({"market": "pl"}),
        serde_json::json!({"language": "de"}),
        serde_json::json!({"market": "ch", "language": "fr"}),
    ] {
        let edition: Edition = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&edition).unwrap(), json);
        assert!(query(Some(edition)).validate("tenant").is_ok());
    }
    let empty: Edition = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(query(Some(empty)).validate("tenant").is_err());
}
