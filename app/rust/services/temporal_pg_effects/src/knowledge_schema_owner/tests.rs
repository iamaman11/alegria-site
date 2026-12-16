use super::super::cms_content_owner::CommitCmsContent;
use super::transactions::supplied_pdf_parse_failure;
use super::*;
use planning_contracts::site_project::{CommitSiteProject, ListSiteProjects};
use truth_domain::{
    authored_source::ImportAuthoredSource, knowledge_schema_store::ReadKnowledgeSchema,
};

fn decode(op: &OperationRef, bytes: &[u8], tenant: &str) -> Result<Request, InvocationFailure> {
    registration(op)
        .ok_or(Failure::WireInvalid)?
        .decode(bytes, tenant)
}

fn contracts() -> impl Iterator<Item = OperationContract> {
    REGISTRATIONS.iter().map(|entry| entry.contract.clone())
}

#[test]
fn all_registered_knowledge_operations_accept_only_structurally_valid_deferred_ports() {
    use operation_protocol::{
        operation_dag_parent_workflow_id_v2, PlanHash, RunScope, TemporalExecutionIdentityV4,
        OWNER_VALIDATION_SCHEMA_REVISION_V1,
    };
    for contract in contracts() {
        let scope = RunScope {
            tenant_id: "tenant".into(),
            run_id: "fixture-run".into(),
        };
        let mut request = OwnerValidationRequestV1 {
            schema_revision: OWNER_VALIDATION_SCHEMA_REVISION_V1,
            parent: TemporalExecutionIdentityV4 {
                workflow_id: operation_dag_parent_workflow_id_v2(&scope.run_id),
                run_id: "fixture-parent".into(),
            },
            plan_hash: PlanHash("fixture-plan".into()),
            scope,
            instance: "consumer".into(),
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            contract_hash: contract.fingerprint().unwrap(),
            command_bytes: b"{}".to_vec(),
            input_schemas: contract.inputs.clone(),
            external_inputs: std::collections::BTreeMap::new(),
            produced_input_ports: contract.inputs.keys().cloned().collect(),
        };
        assert!(validate_preflight(&request).is_ok());
        request.produced_input_ports.clear();
        assert!(validate_preflight(&request).is_err());
    }
}

#[test]
fn supplied_pdf_parse_diagnostics_distinguish_limits_identity_and_content() {
    use source_pdf::PdfParseFailureV1 as Pdf;

    for error in [
        Pdf::InputTooLarge,
        Pdf::ObjectLimitExceeded,
        Pdf::LoadStreamLimitExceeded,
        Pdf::PageStreamLimitExceeded { page: 2 },
        Pdf::PageCountOutOfRange,
        Pdf::TextLimitExceeded { page: 2 },
    ] {
        assert_eq!(supplied_pdf_parse_failure(error), Failure::ResultTooLarge);
    }
    assert_eq!(
        supplied_pdf_parse_failure(Pdf::InvalidDigest),
        Failure::ReceiptInvalid
    );
    for error in [
        Pdf::InvalidDocument,
        Pdf::UnreadablePage { page: 1 },
        Pdf::EmptyPage { page: 2 },
    ] {
        assert_eq!(supplied_pdf_parse_failure(error), Failure::InvalidInput);
    }
}

#[test]
fn authored_source_preflight_refuses_reserved_pdf_identity() {
    use truth_domain::{
        authored_source::{
            AuthoredSourceImportV1, AuthoredSourceOriginV1, DeclaredMaterialPermissionV1,
        },
        knowledge_model::KnowledgeScopeV1,
    };

    let operation = ImportAuthoredSource::contract().reference;
    let mut input = AuthoredSourceImportV1 {
        scope: KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "catalog".into(),
            topic_key: "furniture".into(),
        },
        origin: AuthoredSourceOriginV1::SuppliedDocument,
        origin_reference: "customer document".into(),
        permission: DeclaredMaterialPermissionV1::InternalResearch,
        observed_at_utc_seconds: 123,
        text: "Customer supplied text".into(),
    };
    let bytes = serde_json::to_vec(&input).unwrap();
    assert!(matches!(
        decode(&operation, &bytes, "tenant"),
        Ok(Request::ImportAuthoredSource(_))
    ));
    input.origin_reference = "media-pdf:forged".into();
    let bytes = serde_json::to_vec(&input).unwrap();
    assert!(matches!(
        decode(&operation, &bytes, "tenant"),
        Err(InvocationFailure::Storage(Failure::AdmissionDenied))
    ));
}

#[test]
fn cms_decode_preserves_structural_diagnostics() {
    use editorial_core::cms_content::ContentIssueCodeV1;
    let input = br#"{"page":{"tenant_id":"tenant","site_key":"catalog","page_key":"home"},"expected_revision_id":null,"reason":"Create","content":{"title":"Home","meta_description":null,"blocks":[{"key":"intro","body":{"kind":"text","runs":[{"kind":"text","text":"First"}]},"evidence":[]},{"key":"intro","body":{"kind":"text","runs":[{"kind":"text","text":"Second"}]},"evidence":[]}]}}"#;
    let failure = match decode(&CommitCmsContent::contract().reference, input, "tenant") {
        Err(InvocationFailure::Content(CmsContentFailureV1::Structure { issue })) => issue,
        _ => panic!("expected exact CMS structure failure"),
    };
    assert_eq!(failure.code, ContentIssueCodeV1::DuplicateBlock);
    assert_eq!(failure.block_index, Some(1));
    let failure = CmsContentFailureV1::Structure { issue: failure };
    assert!(!failure.retryable());
    assert!(failure.to_string().contains("DuplicateBlock"));
    assert!(failure.to_string().contains("Some(1)"));
}

#[test]
fn exact_contract_schemas_and_scoped_decode() {
    let writers = functions(Access::Writer);
    let readers = functions(Access::Reader);
    let unique: std::collections::BTreeSet<_> = writers.iter().chain(&readers).collect();
    let declared: std::collections::BTreeSet<_> =
        REGISTRATIONS.iter().map(|r| r.sql_function).collect();
    assert_eq!(unique.len(), declared.len() + 1);
    assert_eq!(writers.len() + readers.len(), unique.len());
    let refs: std::collections::BTreeSet<_> =
        contracts().map(|contract| contract.reference).collect();
    assert_eq!(refs.len(), REGISTRATIONS.len());
    let catalog = catalog_document(&"a".repeat(40)).unwrap();
    for contract in contracts() {
        (registration(&contract.reference).unwrap().schema)()
            .unwrap()
            .validate(&contract)
            .unwrap();
        assert!(catalog.contains(contract.reference.id.as_str()));
        assert_eq!(contract.owner.0, "postgres_store");
        assert_eq!(contract.inputs.len(), 1);
        assert_eq!(contract.outputs.len(), 1);
        assert_eq!(contract.effects.len(), 1);
        assert!(decode(&contract.reference, br#"{"scope":{},"scope":{}}"#, "tenant").is_err());
        assert!(decode(
            &contract.reference,
            br#"{"scope":{"tenant_id":"foreign","context_key":"context"},"page":{"limit":0}}"#,
            "tenant"
        )
        .is_err());
    }
    assert!(catalog_document("dev").is_err());
    let read = br#"{"scope":{"tenant_id":"tenant","site_key":"catalog","topic_key":"furniture"},"schema_key":"products","version":{"kind":"exact","revision":1}}"#;
    let operation = ReadKnowledgeSchema::contract().reference;
    assert!(matches!(
        decode(&operation, read, "tenant"),
        Ok(Request::ReadKnowledgeSchema(_))
    ));
    assert!(decode(&operation, read, "foreign").is_err());
    let zero = br#"{"scope":{"tenant_id":"tenant","site_key":"catalog","topic_key":"furniture"},"schema_key":"products","version":{"kind":"exact","revision":0}}"#;
    assert!(decode(&operation, zero, "tenant").is_err());
    assert!(!Failure::OutcomeUnknown.retryable());
    assert!(!Failure::RevisionConflict.retryable());
}

#[test]
fn projects_validate_before_a_site_or_database_exists() {
    let list = ListSiteProjects::contract().reference;
    let commit = CommitSiteProject::contract().reference;
    assert!(matches!(
        registration(&list).unwrap().access,
        Access::Reader
    ));
    assert!(matches!(
        registration(&commit).unwrap().access,
        Access::Writer
    ));
    let query = br#"{"tenant_id":"demo","limit":10}"#;
    assert!(matches!(
        decode(&list, query, "demo"),
        Ok(Request::ListSiteProjects(_))
    ));
    assert!(decode(&list, query, "foreign").is_err());
    assert!(decode(&commit, query, "demo").is_err());
    for bytes in [
        br#"{"tenant_id":"demo","limit":51}"#.as_slice(),
        br#"{"tenant_id":"demo","limit":1,"revision":1}"#,
        br#"{"tenant_id":"demo","limit":1,"limit":2}"#,
        br#"{"tenant_id":"demo","limit":"1"}"#,
        br#"{"tenant_id":"demo","limit":1,"extra":false}"#,
    ] {
        assert!(decode(&list, bytes, "demo").is_err());
    }
    let create = r#"{"tenant_id":"demo","expected_revision":0,"project":{"site_key":"demo","revision":1,"title":"Demo","purpose":"Test","locales":["ru"]}}"#;
    assert!(matches!(
        decode(&commit, create.as_bytes(), "demo"),
        Ok(Request::CommitSiteProject(_))
    ));
    let skipped = create.replace(r#""revision":1"#, r#""revision":3"#);
    assert!(decode(&commit, skipped.as_bytes(), "demo").is_err());
    let update = skipped.replace(r#""expected_revision":0"#, r#""expected_revision":2"#);
    assert!(decode(&commit, update.as_bytes(), "demo").is_ok());
    let invalid = create.replace(r#"["ru"]"#, r#"["ru","ru"]"#);
    assert!(decode(&commit, invalid.as_bytes(), "demo").is_err());
    let mut unknown = list;
    unknown.revision = 0;
    assert!(!supports(&unknown));
    assert!(decode(&unknown, query, "demo").is_err());
}
