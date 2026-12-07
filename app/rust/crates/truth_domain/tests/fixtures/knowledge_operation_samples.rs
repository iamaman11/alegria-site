// Shared test fixture for native worker and real Temporal independent starts.
// No fixture code is linked into the production owner.

fn knowledge_operation_samples(
    tenant_id: &str,
) -> Vec<(operation_protocol::OperationContract, Vec<u8>)> {
    use operation_protocol::{owner_content_hash, Operation};
    use serde_json::json;
    use truth_domain::knowledge_operations::{
        ClassifyKnowledgeConflicts, ValidateKnowledgeClaims, ValidateKnowledgeSchema,
    };

    let scope = json!({
        "tenant_id": tenant_id, "site_key": "furniture", "topic_key": "dimensions"
    });
    let schema = json!({
        "scope": scope, "schema_key": "products", "revision": 1,
        "entity_types": ["table"],
        "units": [{"key":"mm","dimension_key":"length"}],
        "applicability_dimensions": [],
        "predicates": [{
            "key":"width","subject_type":"table",
            "value_type":{"kind":"quantity","unit_key":"mm"},
            "cardinality":"single","applicability_dimensions":[],"global_allowed":true
        }]
    });
    let claims = [("a", 1600), ("b", 1800)]
        .into_iter()
        .map(|(key, coefficient)| {
            let text = format!("Table width is {coefficient} mm.");
            let source = json!({
                "source_key":"manufacturer","snapshot_ref":format!("snapshot-{key}"),
                "section_id":"dimensions"
            });
            json!({
                "claim": {
                    "claim_key":key,"scope":scope,"schema_key":"products","schema_revision":1,
                    "subject":{"entity_key":"table-a","entity_type":"table"},
                    "predicate_key":"width",
                    "value":{"kind":"quantity","value":{"coefficient":coefficient,"scale":0},"unit_key":"mm"},
                    "applicability":{"kind":"global"},"validity":{"kind":"timeless"},
                    "evidence":{
                        "source":source,"section_content_hash":owner_content_hash(text.as_bytes()),
                        "quote":text,"byte_start":0,"byte_end":text.len()
                    }
                },
                "section":{"scope":scope,"source":source,"text":text}
            })
        })
        .collect::<Vec<_>>();
    let schema_bytes = serde_json::to_vec(&schema).unwrap();
    let claim_set = serde_json::to_vec(&json!({"schema":schema,"claims":claims})).unwrap();
    vec![
        (ValidateKnowledgeSchema::contract(), schema_bytes),
        (ValidateKnowledgeClaims::contract(), claim_set.clone()),
        (ClassifyKnowledgeConflicts::contract(), claim_set),
    ]
}
