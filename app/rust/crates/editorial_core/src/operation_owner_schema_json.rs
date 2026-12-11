//! Typed editorial owner wire codec and common owner descriptor construction.
use std::collections::BTreeMap;

use operation_protocol::{
    ArtifactSchema, ArtifactTypeId, Operation, OperationRef, OwnerDtoDescriptorFormatV3,
    OwnerDtoDescriptorV3, OwnerOperationSchemaV3, OwnerSchemaErrorV3, PinnedOwnerOperationSchemaV3,
    PlanError, PortId, DAG_MAX_INPUT_BYTES, DAG_MAX_RESULT_BYTES,
    OWNER_SCHEMA_ATTESTATION_REVISION_V3,
};
use schemars::{generate::SchemaSettings, JsonSchema};
use serde::Serialize;

use crate::editorial_effect_contracts::{
    validate_generation_parameters, validate_manual_parameters, EditorialEffectFailureV1,
    GenerateEditorialDraft, GenerateEditorialDraftInputV1, SubmitManualEditorialDraft,
    SubmitManualEditorialDraftInputV1,
};
use crate::owner_pure_operations::EditorialDraftInputV1;

#[derive(Debug, Clone, Copy)]
pub enum WireRole {
    DeserializeInput,
    SerializeOutput,
    SerializeFailure,
}

pub fn descriptor<T: JsonSchema>(
    artifact: &ArtifactSchema,
    role: WireRole,
) -> Result<OwnerDtoDescriptorV3, OwnerSchemaErrorV3> {
    let settings = SchemaSettings::draft2020_12();
    let generator = match role {
        WireRole::DeserializeInput => settings.for_deserialize(),
        WireRole::SerializeOutput | WireRole::SerializeFailure => settings.for_serialize(),
    };
    let schema = generator.into_generator().into_root_schema_for::<T>();
    let descriptor_bytes = serde_json::to_vec(&schema).map_err(|error| {
        OwnerSchemaErrorV3::InvalidV2Contract(PlanError::Serialization(error.to_string()))
    })?;
    Ok(OwnerDtoDescriptorV3 {
        schema_id: artifact.id.clone(),
        revision: artifact.revision,
        format: OwnerDtoDescriptorFormatV3::JsonSchema2020_12,
        descriptor_bytes,
    })
}

pub fn owner_schema<O>(
    failure: OwnerDtoDescriptorV3,
) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
where
    O: Operation,
    O::Input: JsonSchema,
    O::Output: JsonSchema,
{
    let contract = O::contract();
    if contract.inputs.len() != 1 || contract.outputs.len() != 1 {
        return Err(OwnerSchemaErrorV3::PortDescriptorMismatch);
    }
    let (input_port, input_schema) = contract
        .inputs
        .iter()
        .next()
        .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
    let (output_port, output_schema) = contract
        .outputs
        .iter()
        .next()
        .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
    OwnerOperationSchemaV3 {
        schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
        operation: contract.reference.clone(),
        owner: contract.owner.clone(),
        v2_contract_fingerprint: contract.fingerprint()?,
        inputs: BTreeMap::<PortId, OwnerDtoDescriptorV3>::from([(
            input_port.clone(),
            descriptor::<O::Input>(input_schema, WireRole::DeserializeInput)?,
        )]),
        outputs: BTreeMap::<PortId, OwnerDtoDescriptorV3>::from([(
            output_port.clone(),
            descriptor::<O::Output>(output_schema, WireRole::SerializeOutput)?,
        )]),
        failure,
    }
    .seal(&contract)
}

/// ED-02 uses the existing descriptor generator. These effect schemas
/// are never registered by the pure worker and grant no execution authority.
pub fn editorial_effect_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    let failure = || {
        descriptor::<EditorialEffectFailureV1>(
            &ArtifactSchema {
                id: ArtifactTypeId::from("editorial.effect_failure"),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )
    };
    let entries = [
        owner_schema::<GenerateEditorialDraft>(failure()?)?,
        owner_schema::<SubmitManualEditorialDraft>(failure()?)?,
    ];
    Ok(entries
        .into_iter()
        .map(|entry| (entry.schema.operation.clone(), entry))
        .collect())
}

/// CMS contracts use the same per-port descriptor generator as the existing
/// editorial owner. A schema declaration does not install a runtime route.
pub fn cms_review_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    use crate::cms_review_contracts::{
        CheckCmsReviewDecision, CmsDecisionReceiptV1, CmsEditorDecisionV1, CmsReviewFailureV1,
        CmsReviewRequestV1, CommitCmsReviewDecision, RequestCmsReview, SelectCmsApprovedRevision,
    };
    use crate::owner_pure_operations::{
        EditorialNormalizedRevisionV1, EditorialPageAdmissibilityOutputV1,
    };

    let failure = || {
        descriptor::<CmsReviewFailureV1>(
            &ArtifactSchema {
                id: "cms.review_failure".into(),
                revision: 1,
            },
            WireRole::SerializeFailure,
        )
    };
    fn two_ports<A: JsonSchema, B: JsonSchema, O: Operation>(
        first: &str,
        second: &str,
        failure: OwnerDtoDescriptorV3,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Output: JsonSchema,
    {
        let contract = O::contract();
        let input = |port: &str| {
            contract
                .inputs
                .get(&PortId::from(port))
                .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)
        };
        let (output_port, output) = contract
            .outputs
            .iter()
            .next()
            .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
        OwnerOperationSchemaV3 {
            schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            v2_contract_fingerprint: contract.fingerprint()?,
            inputs: BTreeMap::from([
                (
                    first.into(),
                    descriptor::<A>(input(first)?, WireRole::DeserializeInput)?,
                ),
                (
                    second.into(),
                    descriptor::<B>(input(second)?, WireRole::DeserializeInput)?,
                ),
            ]),
            outputs: BTreeMap::from([(
                output_port.clone(),
                descriptor::<O::Output>(output, WireRole::SerializeOutput)?,
            )]),
            failure,
        }
        .seal(&contract)
    }
    let entries = [
        two_ports::<
            EditorialNormalizedRevisionV1,
            EditorialPageAdmissibilityOutputV1,
            RequestCmsReview,
        >("revision", "assessment", failure()?)?,
        two_ports::<CmsReviewRequestV1, CmsEditorDecisionV1, CheckCmsReviewDecision>(
            "request",
            "decision",
            failure()?,
        )?,
        owner_schema::<CommitCmsReviewDecision>(failure()?)?,
        two_ports::<EditorialNormalizedRevisionV1, CmsDecisionReceiptV1, SelectCmsApprovedRevision>(
            "revision",
            "decision",
            failure()?,
        )?,
    ];
    Ok(entries
        .into_iter()
        .map(|entry| (entry.schema.operation.clone(), entry))
        .collect())
}

/// Canonical full-revision wire hash, including metadata and support identity.
pub fn cms_revision_hash(
    revision: &crate::owner_pure_operations::EditorialNormalizedRevisionV1,
) -> Result<String, crate::cms_review_contracts::CmsReviewFailureV1> {
    use crate::cms_review_contracts::{validate_normalized_revision, CmsReviewFailureV1};
    validate_normalized_revision(revision)?;
    let bytes = serde_json::to_vec(revision).map_err(|_| CmsReviewFailureV1::InvalidRevision)?;
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(CmsReviewFailureV1::InvalidInput);
    }
    Ok(operation_protocol::owner_content_hash(&bytes))
}

pub fn decode_cms_port<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, crate::cms_review_contracts::CmsReviewFailureV1> {
    use crate::cms_review_contracts::CmsReviewFailureV1;
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(CmsReviewFailureV1::InvalidInput);
    }
    let value = operation_protocol::decode_unique_schema_json(bytes)
        .map_err(|_| CmsReviewFailureV1::InvalidInput)?;
    serde_json::from_value(value).map_err(|_| CmsReviewFailureV1::InvalidInput)
}

/// Non-wire, typed preparation for PG effects. Never evidence of an existing
/// request, authenticated reviewer, persisted revision or durable approval.
#[derive(Debug)]
pub enum PreparedCmsEffectV1 {
    Request {
        input: Box<crate::cms_review_contracts::CmsReviewRequestInputV1>,
        candidate: crate::cms_review_contracts::CmsRevisionIdentityV1,
    },
    Commit(Box<crate::cms_review_contracts::CmsCheckedDecisionV1>),
    Select(Box<crate::cms_review_contracts::CmsApprovedRevisionInputV1>),
}

/// The shared preflight for the three PostgreSQL-owned CMS operations. The
/// owner must separately authenticate History and inspect the canonical rows
/// under its transaction before using any of these values.
pub fn prepare_cms_effect(
    operation: &OperationRef,
    inputs: &BTreeMap<PortId, &[u8]>,
) -> Result<PreparedCmsEffectV1, crate::cms_review_contracts::CmsReviewFailureV1> {
    use crate::cms_review_contracts::{
        prepare_review_candidate, validate_checked_decision, validate_selection,
        CmsApprovedRevisionInputV1, CmsCheckedDecisionV1, CmsReviewFailureV1 as Failure,
        CmsReviewRequestInputV1, CommitCmsReviewDecision, RequestCmsReview,
        SelectCmsApprovedRevision,
    };

    let size = inputs
        .values()
        .try_fold(0usize, |total, bytes| total.checked_add(bytes.len()))
        .ok_or(Failure::InvalidInput)?;
    if size > DAG_MAX_INPUT_BYTES {
        return Err(Failure::InvalidInput);
    }
    let bytes = |name: &str| {
        inputs
            .get(&PortId::from(name))
            .copied()
            .ok_or(Failure::InvalidInput)
    };
    if operation == &RequestCmsReview::contract().reference && inputs.len() == 2 {
        let input = CmsReviewRequestInputV1 {
            revision: decode_cms_port(bytes("revision")?)?,
            assessment: decode_cms_port(bytes("assessment")?)?,
        };
        let hash = cms_revision_hash(&input.revision)?;
        let candidate = prepare_review_candidate(&input, hash)?;
        return Ok(PreparedCmsEffectV1::Request {
            input: Box::new(input),
            candidate,
        });
    }
    if operation == &CommitCmsReviewDecision::contract().reference && inputs.len() == 1 {
        let checked: CmsCheckedDecisionV1 = decode_cms_port(bytes("decision")?)?;
        validate_checked_decision(&checked)?;
        return Ok(PreparedCmsEffectV1::Commit(Box::new(checked)));
    }
    if operation == &SelectCmsApprovedRevision::contract().reference && inputs.len() == 2 {
        let input = CmsApprovedRevisionInputV1 {
            revision: decode_cms_port(bytes("revision")?)?,
            decision: decode_cms_port(bytes("decision")?)?,
        };
        let hash = cms_revision_hash(&input.revision)?;
        validate_selection(&input, &hash)?;
        return Ok(PreparedCmsEffectV1::Select(Box::new(input)));
    }
    Err(Failure::InvalidInput)
}

fn pg_cms_contract(operation: &OperationRef) -> Option<operation_protocol::OperationContract> {
    use crate::cms_review_contracts::{
        CommitCmsReviewDecision, RequestCmsReview, SelectCmsApprovedRevision,
    };
    [
        RequestCmsReview::contract(),
        CommitCmsReviewDecision::contract(),
        SelectCmsApprovedRevision::contract(),
    ]
    .into_iter()
    .find(|contract| &contract.reference == operation)
}

/// ValidateOnly verifies the exact external port set and typed input; the
/// decision is not a permission to execute a database mutation.
pub fn validate_pg_cms_request(
    request: &operation_protocol::OwnerValidationRequestV1,
) -> Result<
    operation_protocol::OwnerValidationResultV1,
    crate::cms_review_contracts::CmsReviewFailureV1,
> {
    use crate::cms_review_contracts::CmsReviewFailureV1 as Failure;
    request
        .validate_shape()
        .map_err(|_| Failure::InvalidInput)?;
    let contract = pg_cms_contract(&request.operation).ok_or(Failure::InvalidInput)?;
    if request.owner != contract.owner
        || request.contract_hash != contract.fingerprint().map_err(|_| Failure::InvalidInput)?
        || request.input_schemas != contract.inputs
        || request.command_bytes != b"{}"
        || !request.produced_input_ports.is_empty()
        || request.parent.workflow_id
            != operation_protocol::operation_dag_parent_workflow_id_v2(&request.scope.run_id)
    {
        return Err(Failure::InvalidInput);
    }
    let inputs = request
        .external_inputs
        .iter()
        .map(|(port, artifact)| (port.clone(), artifact.payload.as_slice()))
        .collect();
    prepare_cms_effect(&request.operation, &inputs)?;
    operation_protocol::OwnerValidationResultV1::accepted(request)
        .map_err(|_| Failure::InvalidInput)
}

/// Repeat all local shape and semantic checks immediately before the PG
/// adapter. The caller must still verify invocation integrity against the
/// trusted catalog, reciprocal server History, and independent SQL authority.
pub fn prepare_pg_cms_invocation(
    invocation: &operation_protocol::OwnerInvocationV1,
) -> Result<PreparedCmsEffectV1, crate::cms_review_contracts::CmsReviewFailureV1> {
    use crate::cms_review_contracts::CmsReviewFailureV1 as Failure;
    use operation_protocol::ArtifactBinding;

    let checked = &invocation.checked_dispatch;
    let contract = pg_cms_contract(&checked.operation).ok_or(Failure::InvalidInput)?;
    if checked.owner != contract.owner
        || checked.effects != contract.effects
        || checked.idempotency != contract.idempotency
        || invocation.command_bytes != b"{}"
        || invocation.bound_inputs.len() != contract.inputs.len()
        || invocation.parent.workflow_id
            != operation_protocol::operation_dag_parent_workflow_id_v2(&checked.scope.run_id)
    {
        return Err(Failure::InvalidInput);
    }
    let mut inputs = BTreeMap::new();
    for (port, schema) in &contract.inputs {
        let bound = invocation
            .bound_inputs
            .get(port)
            .ok_or(Failure::InvalidInput)?;
        if !matches!(&bound.source, ArtifactBinding::External { artifact }
            if artifact == &bound.artifact_id)
            || bound.produced_evidence.is_some()
            || bound.artifact.scope != checked.scope
            || &bound.artifact.schema != schema
        {
            return Err(Failure::InvalidInput);
        }
        inputs.insert(port.clone(), bound.artifact.payload.as_slice());
    }
    prepare_cms_effect(&checked.operation, &inputs)
}

#[cfg(test)]
mod cms_contract_tests {
    use super::*;
    use crate::cms_review_contracts::{
        CheckCmsReviewDecision, CmsEditorDecisionV1, CmsReviewFailureV1, CommitCmsReviewDecision,
        RequestCmsReview, SelectCmsApprovedRevision,
    };

    #[test]
    fn cms_schema_descriptors_cover_all_four_exact_contracts() {
        let schemas = cms_review_owner_schemas().unwrap();
        assert_eq!(schemas.len(), 4);
        for contract in [
            RequestCmsReview::contract(),
            CheckCmsReviewDecision::contract(),
            CommitCmsReviewDecision::contract(),
            SelectCmsApprovedRevision::contract(),
        ] {
            schemas[&contract.reference].validate(&contract).unwrap();
        }
    }

    #[test]
    fn pg_cms_preflight_binds_full_revision_and_rechecks_independent_inputs() {
        use crate::cms_review_contracts::{
            CmsCheckedDecisionV1, CmsDecisionReceiptV1, CmsEditorDecisionV1, CmsReviewRequestV1,
        };
        use crate::owner_pure_operations::{
            EditorialContractEvidenceV1, EditorialDraftInputV1, EditorialPageAdmissibilityOutputV1,
            EditorialPageAdmissibilityStatusV1, NormalizeEditorialDraft,
        };
        use editorial_domain::review_decision::HumanReviewDecision;
        use operation_protocol::OwnerPureOperation;

        let draft: EditorialDraftInputV1 = serde_json::from_slice(
            br###"{"page_node_key":"page","draft_key":"draft","title":"Warranty","meta_description":"Terms","draft":{"body_markdown":"# Warranty\n\n## Coverage\n\nFive years\n","locale":"en","truth_snapshot_ref":"snapshot-1","schema_markup_json":"","sections":[{"role":"overview","heading":"Coverage","body_markdown":"Five years","support_refs":["source-1"],"required":true}],"expected_required_sections":["overview"],"blocks":[{"role":"overview","block_type":"prose","heading":"Coverage","markdown":"Five years","support_refs":["source-1"],"required":true}],"claims":[],"traceability":[],"verified_support":[],"supported_fragments":[]}}"###,
        )
        .unwrap();
        let revision = NormalizeEditorialDraft::evaluate(&draft).unwrap();
        let revision_bytes = serde_json::to_vec(&revision).unwrap();
        let assessment = EditorialPageAdmissibilityOutputV1 {
            page_node_key: "page".into(),
            revision_id: "revision-1".into(),
            status: EditorialPageAdmissibilityStatusV1::ConditionallyEligible,
            evidence_basis: EditorialContractEvidenceV1::CallerSupplied,
            issues: Vec::new(),
        };
        let assessment_bytes = serde_json::to_vec(&assessment).unwrap();
        let request_ports = BTreeMap::from([
            ("revision".into(), revision_bytes.as_slice()),
            ("assessment".into(), assessment_bytes.as_slice()),
        ]);
        let PreparedCmsEffectV1::Request { candidate, .. } =
            prepare_cms_effect(&RequestCmsReview::contract().reference, &request_ports).unwrap()
        else {
            panic!("expected prepared review request");
        };
        assert_eq!(
            candidate.revision_hash,
            cms_revision_hash(&revision).unwrap()
        );
        assert_eq!(candidate.revision_id, "revision-1");
        let checked = CmsCheckedDecisionV1 {
            request: CmsReviewRequestV1 {
                request_key: "request".into(),
                candidate: candidate.clone(),
            },
            decision: CmsEditorDecisionV1 {
                request_key: "request".into(),
                candidate,
                actor_role: "editor".into(),
                decision: HumanReviewDecision::Approved,
                reason: "checked".into(),
                source: "cms".into(),
            },
        };
        let checked_bytes = serde_json::to_vec(&checked).unwrap();
        let commit_ports = BTreeMap::from([("decision".into(), checked_bytes.as_slice())]);
        assert!(matches!(
            prepare_cms_effect(
                &CommitCmsReviewDecision::contract().reference,
                &commit_ports
            ),
            Ok(PreparedCmsEffectV1::Commit(_))
        ));
        let mut receipt = CmsDecisionReceiptV1 {
            checked,
            decision_key: "decision".into(),
            decided_at: "2026-12-04T00:00:00Z".into(),
        };
        let select = |revision: &[u8], receipt: &CmsDecisionReceiptV1| {
            let bytes = serde_json::to_vec(receipt).unwrap();
            prepare_cms_effect(
                &SelectCmsApprovedRevision::contract().reference,
                &BTreeMap::from([
                    ("revision".into(), revision),
                    ("decision".into(), bytes.as_slice()),
                ]),
            )
        };
        assert!(matches!(
            select(&revision_bytes, &receipt),
            Ok(PreparedCmsEffectV1::Select(_))
        ));
        let mut altered = revision.clone();
        altered.normalized.meta_description = "Changed metadata".into();
        assert_ne!(
            cms_revision_hash(&altered).unwrap(),
            cms_revision_hash(&revision).unwrap()
        );
        assert!(matches!(
            select(&serde_json::to_vec(&altered).unwrap(), &receipt),
            Err(CmsReviewFailureV1::IdentityMismatch)
        ));
        receipt.checked.decision.decision = HumanReviewDecision::Blocked;
        assert!(matches!(
            select(&revision_bytes, &receipt),
            Err(CmsReviewFailureV1::ApprovalRequired)
        ));
        assert!(matches!(
            prepare_cms_effect(
                &CommitCmsReviewDecision::contract().reference,
                &request_ports
            ),
            Err(CmsReviewFailureV1::InvalidInput)
        ));
    }

    #[test]
    fn cms_wire_rejects_duplicate_or_unknown_authority_fields() {
        for input in [
            br#"{"request_key":"one","request_key":"two"}"#.as_slice(),
            br#"{"request_key":"one","human_authenticated":true}"#.as_slice(),
        ] {
            assert_eq!(
                decode_cms_port::<CmsEditorDecisionV1>(input),
                Err(CmsReviewFailureV1::InvalidInput)
            );
        }
    }
}

/// Preflight only: scope must come from the independently attested execution,
/// not from the task issuance or from the submitted bytes.
pub fn decode_manual_editorial_submission(
    bytes: &[u8],
    scope: &operation_protocol::RunScope,
) -> Result<SubmitManualEditorialDraftInputV1, EditorialEffectFailureV1> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(EditorialEffectFailureV1::InvalidSubmission);
    }
    let value = operation_protocol::decode_unique_schema_json(bytes)
        .map_err(|_| EditorialEffectFailureV1::InvalidSubmission)?;
    let input =
        serde_json::from_value(value).map_err(|_| EditorialEffectFailureV1::InvalidSubmission)?;
    validate_manual_parameters(&input, scope)?;
    Ok(input)
}

pub fn decode_editorial_generation_request(
    bytes: &[u8],
    scope: &operation_protocol::RunScope,
) -> Result<GenerateEditorialDraftInputV1, EditorialEffectFailureV1> {
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(EditorialEffectFailureV1::InvalidRequest);
    }
    let value = operation_protocol::decode_unique_schema_json(bytes)
        .map_err(|_| EditorialEffectFailureV1::InvalidRequest)?;
    let input =
        serde_json::from_value(value).map_err(|_| EditorialEffectFailureV1::InvalidRequest)?;
    validate_generation_parameters(&input, scope)?;
    Ok(input)
}

/// Convert the SQL-authenticated task bytes and independently attested
/// submission into the complete canonical draft. The expected hashes must
/// come from the sealed SQL grant, never from the user or a recomputed plan.
/// This function grants no persistence or execution authority.
pub fn prepare_manual_editorial_completion(
    stored_task_bytes: &[u8],
    submission_bytes: &[u8],
    command_bytes: &[u8],
    expected_source_hash: &str,
    expected_command_hash: &str,
    scope: &operation_protocol::RunScope,
) -> Result<(Vec<u8>, String), EditorialEffectFailureV1> {
    use contracts::generated::alegria::temporal::v1::EditorialDraftGenerateInputPayload;
    use EditorialEffectFailureV1 as Failure;

    if command_bytes != b"{}"
        || operation_protocol::owner_content_hash(command_bytes) != expected_command_hash
        || operation_protocol::owner_content_hash(submission_bytes) != expected_source_hash
    {
        return Err(Failure::AdmissionRequired);
    }
    let submission = decode_manual_editorial_submission(submission_bytes, scope)?;
    if stored_task_bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::TaskConflict);
    }
    let value = operation_protocol::decode_unique_schema_json(stored_task_bytes)
        .map_err(|_| Failure::TaskConflict)?;
    let task: EditorialDraftGenerateInputPayload =
        serde_json::from_value(value).map_err(|_| Failure::TaskConflict)?;
    let request = task.request.as_ref().ok_or(Failure::TaskConflict)?;
    if task.run_id.is_empty()
        || task.run_id == scope.run_id
        || request.run_id != task.run_id
        || task.provider_policy != "chat_manual"
        || request.provider_policy != "chat_manual"
        || request.output_contract != "llm_draft_candidate@2"
    {
        return Err(Failure::TaskConflict);
    }
    let draft = crate::editorial_renderer::render_native_manual_draft(
        &task,
        &submission.model,
        &submission.response,
    )
    .map_err(|_| Failure::InvalidDraft)?;
    encode_editorial_draft_result(&draft)
}

/// Exact durable SQL receipt plus canonical owner content hash.
#[derive(Serialize)]
struct ManualCompletionReceiptV1<'a> {
    grant_id: &'a str,
    dispatch_execution_key: &'a str,
    result_sha256: &'a str,
    result_content_hash: &'a str,
}

pub fn encode_manual_completion_receipt(
    grant_id: &str,
    dispatch_execution_key: &str,
    result_sha256: &str,
    result_content_hash: &str,
) -> Result<Vec<u8>, EditorialEffectFailureV1> {
    serde_json::to_vec(&ManualCompletionReceiptV1 {
        grant_id,
        dispatch_execution_key,
        result_sha256,
        result_content_hash,
    })
    .map_err(|_| EditorialEffectFailureV1::InvalidDraft)
}

/// Persist the exact complete artifact bytes with the admitted receipt,
/// rather than identifying a full revision by its body hash alone.
pub fn encode_editorial_draft_result(
    draft: &EditorialDraftInputV1,
) -> Result<(Vec<u8>, String), EditorialEffectFailureV1> {
    let bytes = serde_json::to_vec(draft).map_err(|_| EditorialEffectFailureV1::InvalidDraft)?;
    if bytes.len() > DAG_MAX_RESULT_BYTES {
        return Err(EditorialEffectFailureV1::InvalidDraft);
    }
    let hash = operation_protocol::owner_content_hash(&bytes);
    Ok((bytes, hash))
}

/// Integrity only, not provenance or execution authority.
pub fn decode_editorial_draft_result(
    bytes: &[u8],
    expected_hash: &str,
) -> Result<EditorialDraftInputV1, EditorialEffectFailureV1> {
    if bytes.len() > DAG_MAX_RESULT_BYTES
        || operation_protocol::owner_content_hash(bytes) != expected_hash
    {
        return Err(EditorialEffectFailureV1::InvalidDraft);
    }
    let draft =
        serde_json::from_slice(bytes).map_err(|_| EditorialEffectFailureV1::InvalidDraft)?;
    let (canonical, _) = encode_editorial_draft_result(&draft)?;
    if canonical != bytes {
        return Err(EditorialEffectFailureV1::InvalidDraft);
    }
    Ok(draft)
}

/// Historical wire markup retained byte-for-byte; the renderer never
/// parses JSON. Native typed candidates clear the legacy placeholder.
pub(crate) fn encode_legacy_editorial_markup(
    support: &[contracts::generated::alegria::temporal::v1::SeoVerifiedFactSupportState],
    headline: &str,
) -> (String, String) {
    let faq_items = support
        .iter()
        .take(6)
        .map(|support| {
            serde_json::json!({
                "@type": "Question",
                "name": "What does the verified source say?",
                "acceptedAnswer": {
                    "@type": "Answer",
                    "text": support.fragment_text,
                }
            })
        })
        .collect::<Vec<_>>();
    let faq_json = serde_json::to_string(&faq_items).unwrap_or_else(|_| "[]".to_string());
    let schema_markup_json = serde_json::to_string(&serde_json::json!({
        "@context": "https://schema.org",
        "@graph": [
            {
                "@type": "Article",
                "headline": headline,
            },
            {
                "@type": "FAQPage",
                "mainEntity": faq_items,
            }
        ]
    }))
    .unwrap_or_else(|_| "{}".to_string());
    (faq_json, schema_markup_json)
}

/// Typed editorial claims are converted to schema.org FAQ JSON only at
/// this existing owner wire boundary.
pub(crate) fn encode_typed_editorial_faq(
    claims: &[contracts::generated::alegria::temporal::v1::ClaimLedgerEntry],
) -> Result<String, primitives::errors::DomainError> {
    use primitives::errors::DomainError;
    use serde_json::json;

    let faq = claims
        .iter()
        .filter(|claim| claim.source_section_key == "faq")
        .filter_map(|claim| claim.editorial_proposal.as_ref())
        .map(|proposal| {
            json!({"@type": "Question", "name": proposal.question,
            "acceptedAnswer": {"@type": "Answer", "text": proposal.text}})
        })
        .collect::<Vec<_>>();
    serde_json::to_string(&faq).map_err(|err| DomainError::ValidationFailure {
        message: format!("FAQ serialization failed: {err}"),
    })
}

// Shared prompt wire format; the existing infrastructure adapter imports
// this implementation. No credentials, transport, retry or pricing here.
use crate::editorial_wire::{block_plan as planned_content_blocks, supports_for_role};
use contracts::generated::alegria::temporal::v1::EditorialDraftGenerateInputPayload;
use editorial_domain::editorial::factual_role;
use primitives::errors::DomainError;
use serde_json::{json, Value};

pub fn editorial_allowed_support(
    brief: &contracts::generated::alegria::temporal::v1::EditorialBrief,
) -> BTreeMap<String, Vec<Value>> {
    planned_content_blocks(
        &brief.section_templates,
        &brief.verified_support,
        &brief.required_links,
    )
    .into_iter()
    .filter(|block| factual_role(&block.section_role))
    .map(|block| {
        let entries = supports_for_role(&brief.verified_support, &block.section_role)
            .into_iter()
            .map(|s| json!({"support_ref":s.support_ref,"fragment_text":s.fragment_text}))
            .collect::<Vec<_>>();
        (block.section_role, entries)
    })
    .collect()
}

pub fn prompt_from_input(
    input: &EditorialDraftGenerateInputPayload,
) -> Result<String, DomainError> {
    let Some(request) = input.request.as_ref() else {
        return Err(DomainError::ValidationFailure {
            message: "editorial draft generation requires LlmDraftRequest".to_string(),
        });
    };
    let Some(brief) = request.editorial_brief.as_ref() else {
        return Err(DomainError::ValidationFailure {
            message: "editorial draft generation requires EditorialBrief".to_string(),
        });
    };
    let typed = request.output_contract == "llm_draft_candidate@2";
    let roles = planned_content_blocks(
        &brief.section_templates,
        &brief.verified_support,
        &brief.required_links,
    )
    .into_iter()
    .filter(|block| {
        if typed {
            factual_role(&block.section_role)
        } else {
            !block.deterministic_only || block.section_role == "cta_disclaimer"
        }
    })
    .map(|block| {
        let supports = supports_for_role(&brief.verified_support, &block.section_role);
        let support_lines = supports
            .iter()
            .take(if typed { usize::MAX } else { 8 })
            .map(|support| {
                format!(
                    "- [{}] {}",
                    support.support_ref,
                    support.fragment_text.trim()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "SECTION_ROLE: {}\nHEADING: {}\nALLOWED_SUPPORT:\n{}\n",
            block.section_role,
            block.heading,
            if support_lines.is_empty() {
                "- no direct support lines available; keep this section procedural and cautious"
            } else {
                &support_lines
            }
        )
    })
    .collect::<Vec<_>>()
    .join("\n");
    let source_context =
        brief
            .source_context_chunks
            .iter()
            .take(12)
            .map(|chunk| {
                format!(
                "- SOURCE_CONTEXT [{} | {} | score={} | policy={}]\n  Heading: {}\n  Excerpt: {}",
                chunk.chunk_key,
                chunk.source_domain,
                chunk.retrieval_score,
                chunk.usage_policy,
                chunk.heading_path,
                chunk.content_md.trim().chars().take(900).collect::<String>()
            )
            })
            .collect::<Vec<_>>()
            .join("\n");

    let instructions = if typed {
        "Return JSON exactly {claims: {section_role: [{support_ref, text, question?, evidence_spans?}]}, metadata: {title, description}} with quoted JSON keys. Use the requested locale. Each entry paraphrases only its exact allowed support, preserves all scope, conditions, exceptions, and ASCII numeric values. For a composite quote containing facts about distinct subjects, optionally provide evidence_spans as non-overlapping, complete verbatim lines or paragraphs from that very support quotation; include all relevant conditions and exceptions, omit only genuinely unrelated lines. Numeric values in text must exactly equal those in the selected spans. Without evidence_spans all numbers in the full quote remain mandatory. One entry per support ref; cover every support ref in each direct factual section. Overview and FAQ may select a subset. FAQ requires one question ending in '?'; no question in other sections. Text and questions must be plain text, without Markdown, HTML or URLs. Source links are resolved by the application. No invented facts, no external context as proof. Title 15-110 and description 45-190 characters. No prose outside JSON."
    } else {
        "Return a JSON object with two top-level keys: sections (role -> markdown) and metadata (title 15-110 chars, description 45-190 chars).\nDo not include any prose outside JSON. Do not invent facts. Paraphrase only the supplied support lines.\nSupplemental source context is for topic coverage and structure only; do not treat it as factual proof.\nDo not mention support refs explicitly in the final text. Keep each section concise and expert."
    };
    // One machine-readable representation of the same allowed evidence.
    // Strings are JSON escaped, so multiline evidence cannot change its role.
    let allowed = if typed {
        let map = editorial_allowed_support(brief);
        format!(
            "ALLOWED_CLAIMS_JSON: {}\n",
            serde_json::to_string(&map).map_err(|err| DomainError::ValidationFailure {
                message: format!("serialize editorial support: {err}")
            })?
        )
    } else {
        String::new()
    };
    Ok(format!(
        "{}\nPage node: {}\nEditorial locale: {}\nCanonical URL path: {}\nTarget audience: {}\nExpertise goal: {}\nPrompt version: {}\n{}\n{}",
        instructions,
        brief.page_node_key,
        brief.locale_code,
        brief.canonical_url_path,
        brief.target_audience,
        brief.expertise_goal,
        request.prompt_version,
        allowed,
        format!(
            "{}\nSUPPLEMENTAL_SOURCE_CONTEXT:\n{}",
            if typed { "" } else { &roles },
            if source_context.is_empty() {
                "- none"
            } else {
                &source_context
            }
        )
    ))
}

/// Strict native provider response: no Markdown envelope, duplicate keys,
/// legacy free-form sections or additional fields.
pub fn decode_native_editorial_response(
    bytes: &[u8],
) -> Result<crate::editorial_renderer::TypedEditorialResponse, EditorialEffectFailureV1> {
    if bytes.is_empty() || bytes.len() > DAG_MAX_RESULT_BYTES {
        return Err(EditorialEffectFailureV1::InvalidDraft);
    }
    let value = operation_protocol::decode_unique_schema_json(bytes)
        .map_err(|_| EditorialEffectFailureV1::InvalidDraft)?;
    serde_json::from_value(value).map_err(|_| EditorialEffectFailureV1::InvalidDraft)
}

// Native OpenAI wire contract: one text-only, bounded non-streaming request.
// Do not use the historical retry/fallback clients for this paid effect.
#[derive(Serialize)]
struct OpenAiEditorialChatRequest<'a> {
    model: &'a str,
    max_completion_tokens: u32,
    n: u8,
    stream: bool,
    store: bool,
    service_tier: &'static str,
    response_format: OpenAiEditorialResponseFormat,
    messages: [OpenAiEditorialMessage<'a>; 2],
}

#[derive(Serialize)]
struct OpenAiEditorialResponseFormat {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Serialize)]
struct OpenAiEditorialMessage<'a> {
    role: &'static str,
    content: &'a str,
}

pub(crate) fn encode_openai_editorial_request(
    prompt: &str,
    model: &str,
    max_completion_tokens: u32,
) -> Result<Vec<u8>, EditorialEffectFailureV1> {
    if prompt.is_empty()
        || prompt.len() > DAG_MAX_INPUT_BYTES
        || model.is_empty()
        || !(1..=16_384).contains(&max_completion_tokens)
    {
        return Err(EditorialEffectFailureV1::InvalidRequest);
    }
    let body = serde_json::to_vec(&OpenAiEditorialChatRequest {
        model,
        max_completion_tokens,
        n: 1,
        stream: false,
        store: false,
        service_tier: "default",
        response_format: OpenAiEditorialResponseFormat {
            kind: "json_object",
        },
        messages: [
            OpenAiEditorialMessage {
                role: "system",
                content: crate::editorial_renderer::EDITORIAL_SYSTEM_INSTRUCTION,
            },
            OpenAiEditorialMessage {
                role: "user",
                content: prompt,
            },
        ],
    })
    .map_err(|_| EditorialEffectFailureV1::InvalidRequest)?;
    if body.len() > 1_048_576 {
        return Err(EditorialEffectFailureV1::InvalidRequest);
    }
    Ok(body)
}

/// Strict required fields. Provider metadata may evolve; duplicate keys,
/// another model/tier, incomplete choice, tool calls, refusal and missing
/// usage are never accepted as a completed typed draft.
#[derive(serde::Deserialize)]
struct OpenAiEditorialChatResponse {
    id: String,
    object: String,
    model: String,
    service_tier: String,
    choices: Vec<OpenAiEditorialChoice>,
    usage: OpenAiEditorialTokenUsage,
}

#[derive(serde::Deserialize)]
struct OpenAiEditorialChoice {
    index: u32,
    finish_reason: String,
    message: OpenAiEditorialResponseMessage,
}

#[derive(serde::Deserialize)]
struct OpenAiEditorialResponseMessage {
    role: String,
    content: String,
    #[serde(default)]
    refusal: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    function_call: Option<serde_json::Value>,
    #[serde(default)]
    audio: Option<serde_json::Value>,
}

#[derive(serde::Deserialize)]
struct OpenAiEditorialTokenUsage {
    prompt_tokens: u64,
    completion_tokens: u32,
    total_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: Option<OpenAiEditorialInputDetails>,
    #[serde(default)]
    completion_tokens_details: Option<OpenAiEditorialOutputDetails>,
}

#[derive(serde::Deserialize)]
struct OpenAiEditorialInputDetails {
    #[serde(default)]
    audio_tokens: u64,
    #[serde(default)]
    cached_tokens: u64,
}

#[derive(serde::Deserialize)]
struct OpenAiEditorialOutputDetails {
    #[serde(default)]
    audio_tokens: u32,
    #[serde(default)]
    reasoning_tokens: u32,
    #[serde(default)]
    accepted_prediction_tokens: u32,
    #[serde(default)]
    rejected_prediction_tokens: u32,
}

pub(crate) fn decode_openai_editorial_response(
    raw: &[u8],
    model: &str,
) -> Result<(String, String, crate::generation::EditorialUsageV1), EditorialEffectFailureV1> {
    use EditorialEffectFailureV1 as Failure;
    if raw.is_empty() || raw.len() > 4_194_304 {
        return Err(Failure::OutcomeUnknown);
    }
    let value =
        operation_protocol::decode_unique_schema_json(raw).map_err(|_| Failure::OutcomeUnknown)?;
    let response: OpenAiEditorialChatResponse =
        serde_json::from_value(value).map_err(|_| Failure::OutcomeUnknown)?;
    let usage = response.usage;
    if response.id.is_empty()
        || response.id.len() > 256
        || response
            .id
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        || response.object != "chat.completion"
        || response.model != model
        || response.service_tier != "default"
        || response.choices.len() != 1
        || usage.prompt_tokens == 0
        || usage
            .prompt_tokens
            .checked_add(u64::from(usage.completion_tokens))
            != Some(usage.total_tokens)
        || usage
            .prompt_tokens_details
            .is_some_and(|d| d.audio_tokens != 0 || d.cached_tokens > usage.prompt_tokens)
        || usage.completion_tokens_details.is_some_and(|d| {
            d.audio_tokens != 0
                || d.reasoning_tokens > usage.completion_tokens
                || d.accepted_prediction_tokens != 0
                || d.rejected_prediction_tokens != 0
        })
    {
        return Err(Failure::OutcomeUnknown);
    }
    let choice = response
        .choices
        .into_iter()
        .next()
        .ok_or(Failure::OutcomeUnknown)?;
    if choice.index != 0
        || choice.finish_reason != "stop"
        || choice.message.role != "assistant"
        || choice.message.refusal.is_some()
        || choice.message.tool_calls.is_some()
        || choice.message.function_call.is_some()
        || choice.message.audio.is_some()
        || choice.message.content.is_empty()
        || choice.message.content.len() > DAG_MAX_RESULT_BYTES
    {
        return Err(Failure::OutcomeUnknown);
    }
    Ok((
        response.id,
        choice.message.content,
        crate::generation::EditorialUsageV1 {
            billable_input_tokens: usage.prompt_tokens,
            billable_output_tokens: usage.completion_tokens,
        },
    ))
}

/// The generation owner emits the same central typed DTO descriptor and
/// a receipt containing exact provider response/result identity.
pub fn encode_editorial_generation_catalog(
    route: &operation_protocol::PinnedOwnerRouteV1,
) -> Result<String, EditorialEffectFailureV1> {
    let contract = GenerateEditorialDraft::contract();
    let schemas =
        editorial_effect_owner_schemas().map_err(|_| EditorialEffectFailureV1::InvalidRequest)?;
    serde_json::to_string(&serde_json::json!({
        "schema_revision": 3,
        "entries": [{
            "contract": contract,
            "route": route,
            "parameter_schema": {"type": "object", "additionalProperties": false},
            "owner_schema": schemas[&contract.reference],
        }],
    }))
    .map_err(|_| EditorialEffectFailureV1::InvalidRequest)
}

#[derive(Serialize)]
struct EditorialGenerationReceipt<'a> {
    grant_id: &'a str,
    dispatch_execution_key: &'a str,
    provider: &'static str,
    model: &'a str,
    response_id: &'a str,
    response_content_hash: &'a str,
    result_sha256: &'a str,
    result_content_hash: &'a str,
    billable_input_tokens: u64,
    billable_output_tokens: u32,
    calculated_cost_usd_micros: u64,
}

pub fn encode_editorial_generation_receipt(
    grant_id: &str,
    dispatch_execution_key: &str,
    model: &str,
    result_sha256: &str,
    result: &crate::generation::ValidatedOpenAiEditorialResult,
) -> Result<Vec<u8>, EditorialEffectFailureV1> {
    serde_json::to_vec(&EditorialGenerationReceipt {
        grant_id,
        dispatch_execution_key,
        provider: "openai",
        model,
        response_id: &result.response_id,
        response_content_hash: &result.response_content_hash,
        result_sha256,
        result_content_hash: &result.draft_content_hash,
        billable_input_tokens: result.usage.billable_input_tokens,
        billable_output_tokens: result.usage.billable_output_tokens,
        calculated_cost_usd_micros: result.actual_cost_usd_micros,
    })
    .map_err(|_| EditorialEffectFailureV1::InvalidDraft)
}

pub(crate) fn encode_editorial_evidence_snapshot(
    snapshot: &crate::admission::EditorialEvidenceObservationV1,
) -> Result<Vec<u8>, EditorialEffectFailureV1> {
    let bytes =
        serde_json::to_vec(snapshot).map_err(|_| EditorialEffectFailureV1::AdmissionRequired)?;
    if bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(EditorialEffectFailureV1::AdmissionRequired);
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) fn encode_generation_admission_input(
    input: &GenerateEditorialDraftInputV1,
) -> Result<Vec<u8>, EditorialEffectFailureV1> {
    serde_json::to_vec(input).map_err(|_| EditorialEffectFailureV1::InvalidRequest)
}

/// Decode the bounded PostgreSQL observation from the restricted reader.
/// The reader's authenticated connection, not this decoder, establishes
/// provenance. Do not expose this as a caller authorization API.
pub fn decode_editorial_evidence_observation(
    bytes: &[u8],
) -> Result<crate::admission::EditorialEvidenceObservationV1, EditorialEffectFailureV1> {
    use EditorialEffectFailureV1 as Failure;
    if bytes.is_empty() || bytes.len() > DAG_MAX_INPUT_BYTES {
        return Err(Failure::AdmissionRequired);
    }
    let value = operation_protocol::decode_unique_schema_json(bytes)
        .map_err(|_| Failure::AdmissionRequired)?;
    let observation: crate::admission::EditorialEvidenceObservationV1 =
        serde_json::from_value(value).map_err(|_| Failure::AdmissionRequired)?;
    observation.snapshot_ref()?;
    Ok(observation)
}

/// The tariff is deployment-owned configuration, never a request parameter.
/// The issuer must read it from its separately provisioned private file.
pub fn decode_openai_editorial_tariff(
    bytes: &[u8],
) -> Result<crate::generation::OpenAiEditorialTariffV1, EditorialEffectFailureV1> {
    use EditorialEffectFailureV1 as Failure;
    if bytes.is_empty() || bytes.len() > 4096 {
        return Err(Failure::InvalidBudget);
    }
    let value =
        operation_protocol::decode_unique_schema_json(bytes).map_err(|_| Failure::InvalidBudget)?;
    serde_json::from_value(value).map_err(|_| Failure::InvalidBudget)
}

/// Canonical digest of the complete typed render candidate, not an IO receipt.
pub fn publishing_candidate_hash(
    candidate: &crate::publishing_contracts::RenderedCandidateV1,
) -> Result<String, crate::publishing_contracts::PublishingFailureV1> {
    let bytes = serde_json::to_vec(candidate)
        .map_err(|_| crate::publishing_contracts::PublishingFailureV1::InvalidInput)?;
    if bytes.len() > operation_protocol::DAG_MAX_INPUT_BYTES {
        return Err(crate::publishing_contracts::PublishingFailureV1::InputTooLarge);
    }
    Ok(operation_protocol::owner_content_hash(&bytes))
}

/// Prepare the exact bounded storage locator. This has no filesystem effect.
/// The runtime must independently establish admission and verify stored bytes.
pub fn prepare_publishing_materialization(
    candidate: &crate::publishing_contracts::RenderedCandidateV1,
) -> Result<
    crate::publishing_contracts::ReleaseArtifactV1,
    crate::publishing_contracts::PublishingFailureV1,
> {
    use crate::publishing_contracts::{
        validate_rendered_candidate, PublishingFailureV1 as F, ReleaseArtifactV1,
    };
    validate_rendered_candidate(candidate)?;
    let candidate_hash = publishing_candidate_hash(candidate)?;
    let artifact = ReleaseArtifactV1 {
        materialization_key: format!("candidate-{candidate_hash}"),
        candidate_hash,
        candidate: candidate.clone(),
    };
    let bytes = serde_json::to_vec(&artifact).map_err(|_| F::InvalidInput)?;
    if bytes.len() > DAG_MAX_INPUT_BYTES.min(DAG_MAX_RESULT_BYTES) {
        return Err(F::InputTooLarge);
    }
    Ok(artifact)
}

/// Schema declarations for the independent publication and media effect operations. These
/// descriptors are not installed routes and do not authorize any effect.
pub fn publishing_effect_owner_schemas(
) -> Result<BTreeMap<OperationRef, PinnedOwnerOperationSchemaV3>, OwnerSchemaErrorV3> {
    use crate::browser_quality::{BrowserObserveRequestV1, ObserveBrowserQuality};
    use crate::cms_review_contracts::CmsApprovedRevisionV1;
    use crate::media_asset::{
        ImageRenditionRequestV1, InspectMediaAsset, MaterializeMediaAsset, RenderImageRendition,
        SiteMediaSourceV2,
    };
    use crate::publishing_contracts::*;
    fn schema<O: Operation>(
        inputs: BTreeMap<PortId, OwnerDtoDescriptorV3>,
    ) -> Result<PinnedOwnerOperationSchemaV3, OwnerSchemaErrorV3>
    where
        O::Output: JsonSchema,
    {
        let contract = O::contract();
        let (output_port, output) = contract
            .outputs
            .iter()
            .next()
            .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
        OwnerOperationSchemaV3 {
            schema_revision: OWNER_SCHEMA_ATTESTATION_REVISION_V3,
            operation: contract.reference.clone(),
            owner: contract.owner.clone(),
            v2_contract_fingerprint: contract.fingerprint()?,
            inputs,
            outputs: BTreeMap::from([(
                output_port.clone(),
                descriptor::<O::Output>(output, WireRole::SerializeOutput)?,
            )]),
            failure: descriptor::<PublishingFailureV1>(
                &ArtifactSchema {
                    id: "publishing.failure".into(),
                    revision: 1,
                },
                WireRole::SerializeFailure,
            )?,
        }
        .seal(&contract)
    }
    fn port<O: Operation, T: JsonSchema>(
        name: &str,
    ) -> Result<(PortId, OwnerDtoDescriptorV3), OwnerSchemaErrorV3> {
        let contract = O::contract();
        let id = PortId::from(name);
        let artifact = contract
            .inputs
            .get(&id)
            .ok_or(OwnerSchemaErrorV3::PortDescriptorMismatch)?;
        Ok((id, descriptor::<T>(artifact, WireRole::DeserializeInput)?))
    }
    let entries = [
        schema::<RenderPublishingCandidate>(BTreeMap::from([port::<
            RenderPublishingCandidate,
            CmsApprovedRevisionV1,
        >("approved")?]))?,
        schema::<MaterializePublishingArtifact>(BTreeMap::from([port::<
            MaterializePublishingArtifact,
            RenderedCandidateV1,
        >("candidate")?]))?,
        schema::<CheckPublishingRelease>(BTreeMap::from([
            port::<CheckPublishingRelease, CmsApprovedRevisionV1>("approved")?,
            port::<CheckPublishingRelease, ReleaseArtifactV1>("artifact")?,
            port::<CheckPublishingRelease, PreviewAssessmentV1>("preview")?,
        ]))?,
        schema::<DeliverPublishingRelease>(BTreeMap::from([
            port::<DeliverPublishingRelease, ReleaseAdmissionV1>("admission")?,
            port::<DeliverPublishingRelease, ReleaseArtifactV1>("artifact")?,
        ]))?,
        schema::<VerifyPublishingRelease>(BTreeMap::from([
            port::<VerifyPublishingRelease, DeliveryReceiptV1>("delivery")?,
            port::<VerifyPublishingRelease, ReleaseArtifactV1>("artifact")?,
        ]))?,
        schema::<RollbackPublishingRelease>(BTreeMap::from([
            port::<RollbackPublishingRelease, DeliveryReceiptV1>("delivery")?,
            port::<RollbackPublishingRelease, ReleaseVerificationV1>("previous")?,
        ]))?,
        schema::<InspectMediaAsset>(BTreeMap::from([port::<
            InspectMediaAsset,
            SiteMediaSourceV2,
        >("input")?]))?,
        schema::<MaterializeMediaAsset>(BTreeMap::from([port::<
            MaterializeMediaAsset,
            SiteMediaSourceV2,
        >("input")?]))?,
        schema::<RenderImageRendition>(BTreeMap::from([port::<
            RenderImageRendition,
            ImageRenditionRequestV1,
        >("input")?]))?,
        schema::<crate::astro_snapshot::BuildPrivateAstroPreview>(BTreeMap::from([port::<
            crate::astro_snapshot::BuildPrivateAstroPreview,
            crate::astro_snapshot::AstroBuildRequestV1,
        >(
            "input"
        )?]))?,
        schema::<crate::astro_snapshot::ReadPrivateAstroPage>(BTreeMap::from([port::<
            crate::astro_snapshot::ReadPrivateAstroPage,
            crate::astro_snapshot::PrivateAstroPageReadV1,
        >(
            "input"
        )?]))?,
        schema::<crate::astro_snapshot::CheckAstroRelease>(BTreeMap::from([port::<
            crate::astro_snapshot::CheckAstroRelease,
            crate::astro_snapshot::AstroReleaseCheckRequestV1,
        >("input")?]))?,
        schema::<crate::astro_snapshot::VerifyAstroRelease>(BTreeMap::from([port::<
            crate::astro_snapshot::VerifyAstroRelease,
            crate::astro_snapshot::AstroDeliveryReceiptV1,
        >("input")?]))?,
        schema::<crate::astro_snapshot::DeliverAstroRelease>(BTreeMap::from([port::<
            crate::astro_snapshot::DeliverAstroRelease,
            crate::astro_snapshot::AstroReleaseAdmissionV1,
        >("input")?]))?,
        schema::<crate::astro_snapshot::PrepareAstroRelease>(BTreeMap::from([port::<
            crate::astro_snapshot::PrepareAstroRelease,
            crate::astro_snapshot::AstroCandidateReferenceV1,
        >("input")?]))?,
        schema::<crate::astro_snapshot::ObservePrivateAstroPage>(BTreeMap::from([port::<
            crate::astro_snapshot::ObservePrivateAstroPage,
            crate::astro_snapshot::PrivateAstroBrowserRequestV1,
        >(
            "input"
        )?]))?,
        schema::<ObserveBrowserQuality>(BTreeMap::from([port::<
            ObserveBrowserQuality,
            BrowserObserveRequestV1,
        >("input")?]))?,
    ];
    Ok(entries
        .into_iter()
        .map(|entry| (entry.schema.operation.clone(), entry))
        .collect())
}

/// Owner-local typed inputs. All effect authority must still be independently
/// established from the existing admission and canonical state.
#[derive(Debug)]
pub enum PreparedPublishingEffectV1 {
    Render(Box<crate::cms_review_contracts::CmsApprovedRevisionV1>),
    Materialize(Box<crate::publishing_contracts::RenderedCandidateV1>),
    Check(Box<crate::publishing_contracts::ReleaseCheckInputV1>),
    Deliver(Box<crate::publishing_contracts::ReleaseDeliverInputV1>),
    Verify(Box<crate::publishing_contracts::ReleaseVerifyInputV1>),
    Rollback(Box<crate::publishing_contracts::ReleaseRollbackInputV1>),
    InspectMedia(Box<crate::media_asset::SiteMediaSourceV2>),
    MaterializeMedia(Box<crate::media_asset::SiteMediaSourceV2>),
    ImageRendition(Box<crate::media_asset::ImageRenditionRequestV1>),
    AstroPreview(Box<crate::astro_snapshot::AstroBuildRequestV1>),
    AstroPageRead(Box<crate::astro_snapshot::PrivateAstroPageReadV1>),
    AstroObserve(Box<crate::astro_snapshot::PrivateAstroBrowserRequestV1>),
    AstroReleasePrepare(Box<crate::astro_snapshot::AstroCandidateReferenceV1>),
    AstroReleaseCheck(Box<crate::astro_snapshot::AstroReleaseCheckRequestV1>),
    AstroReleaseDeliver(Box<crate::astro_snapshot::AstroReleaseAdmissionV1>),
    AstroReleaseVerify(Box<crate::astro_snapshot::AstroDeliveryReceiptV1>),
    ObserveBrowser(Box<crate::browser_quality::BrowserObserveRequestV1>),
}

pub fn prepare_publishing_effect(
    operation: &OperationRef,
    inputs: &BTreeMap<PortId, &[u8]>,
) -> Result<PreparedPublishingEffectV1, crate::publishing_contracts::PublishingFailureV1> {
    use crate::browser_quality::{BrowserObserveRequestV1, ObserveBrowserQuality};
    use crate::media_asset::{
        ImageRenditionRequestV1, InspectMediaAsset, MaterializeMediaAsset, RenderImageRendition,
        SiteMediaSourceV2,
    };
    use crate::publishing_contracts::*;
    use PreparedPublishingEffectV1 as Prepared;
    use PublishingFailureV1 as F;
    fn decode<T: serde::de::DeserializeOwned>(
        inputs: &BTreeMap<PortId, &[u8]>,
        port: &str,
    ) -> Result<T, PublishingFailureV1> {
        let bytes = inputs.get(&PortId::from(port)).ok_or(F::InvalidInput)?;
        let value =
            operation_protocol::decode_unique_schema_json(bytes).map_err(|_| F::InvalidInput)?;
        serde_json::from_value(value).map_err(|_| F::InvalidInput)
    }
    let size = inputs
        .values()
        .try_fold(0usize, |total, bytes| total.checked_add(bytes.len()))
        .ok_or(F::InputTooLarge)?;
    if size > DAG_MAX_INPUT_BYTES {
        return Err(F::InputTooLarge);
    }
    if operation == &ObserveBrowserQuality::contract().reference && inputs.len() == 1 {
        let input: BrowserObserveRequestV1 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::ObserveBrowser(Box::new(input)));
    }
    if operation == &InspectMediaAsset::contract().reference && inputs.len() == 1 {
        let input: SiteMediaSourceV2 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::InspectMedia(Box::new(input)));
    }
    if operation == &MaterializeMediaAsset::contract().reference && inputs.len() == 1 {
        let input: SiteMediaSourceV2 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::MaterializeMedia(Box::new(input)));
    }
    if operation == &RenderImageRendition::contract().reference && inputs.len() == 1 {
        let input: ImageRenditionRequestV1 = decode(inputs, "input")?;
        input.validate(&input.site.tenant_id)?;
        return Ok(Prepared::ImageRendition(Box::new(input)));
    }
    if operation == &crate::astro_snapshot::BuildPrivateAstroPreview::contract().reference
        && inputs.len() == 1
    {
        let input: crate::astro_snapshot::AstroBuildRequestV1 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::AstroPreview(Box::new(input)));
    }
    if operation == &crate::astro_snapshot::ReadPrivateAstroPage::contract().reference
        && inputs.len() == 1
    {
        let input: crate::astro_snapshot::PrivateAstroPageReadV1 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::AstroPageRead(Box::new(input)));
    }
    if operation == &crate::astro_snapshot::ObservePrivateAstroPage::contract().reference
        && inputs.len() == 1
    {
        let input: crate::astro_snapshot::PrivateAstroBrowserRequestV1 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::AstroObserve(Box::new(input)));
    }
    if operation == &crate::astro_snapshot::PrepareAstroRelease::contract().reference
        && inputs.len() == 1
    {
        let input: crate::astro_snapshot::AstroCandidateReferenceV1 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::AstroReleasePrepare(Box::new(input)));
    }
    if operation == &crate::astro_snapshot::CheckAstroRelease::contract().reference
        && inputs.len() == 1
    {
        let input: crate::astro_snapshot::AstroReleaseCheckRequestV1 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::AstroReleaseCheck(Box::new(input)));
    }
    if operation == &crate::astro_snapshot::DeliverAstroRelease::contract().reference
        && inputs.len() == 1
    {
        let input: crate::astro_snapshot::AstroReleaseAdmissionV1 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::AstroReleaseDeliver(Box::new(input)));
    }
    if operation == &crate::astro_snapshot::VerifyAstroRelease::contract().reference
        && inputs.len() == 1
    {
        let input: crate::astro_snapshot::AstroDeliveryReceiptV1 = decode(inputs, "input")?;
        input.validate()?;
        return Ok(Prepared::AstroReleaseVerify(Box::new(input)));
    }
    if operation == &RenderPublishingCandidate::contract().reference && inputs.len() == 1 {
        let input = decode(inputs, "approved")?;
        validate_publishing_approval(&input)?;
        return Ok(Prepared::Render(Box::new(input)));
    }
    if operation == &MaterializePublishingArtifact::contract().reference && inputs.len() == 1 {
        let input = decode(inputs, "candidate")?;
        prepare_publishing_materialization(&input)?;
        return Ok(Prepared::Materialize(Box::new(input)));
    }
    if operation == &CheckPublishingRelease::contract().reference && inputs.len() == 3 {
        let input = ReleaseCheckInputV1 {
            approved: decode(inputs, "approved")?,
            artifact: decode(inputs, "artifact")?,
            preview: decode(inputs, "preview")?,
        };
        validate_release_check(&input)?;
        return Ok(Prepared::Check(Box::new(input)));
    }
    if operation == &DeliverPublishingRelease::contract().reference && inputs.len() == 2 {
        let input = ReleaseDeliverInputV1 {
            admission: decode(inputs, "admission")?,
            artifact: decode(inputs, "artifact")?,
        };
        validate_release_delivery(&input)?;
        return Ok(Prepared::Deliver(Box::new(input)));
    }
    if operation == &VerifyPublishingRelease::contract().reference && inputs.len() == 2 {
        let input = ReleaseVerifyInputV1 {
            delivery: decode(inputs, "delivery")?,
            artifact: decode(inputs, "artifact")?,
        };
        validate_release_verification(&input)?;
        return Ok(Prepared::Verify(Box::new(input)));
    }
    if operation == &RollbackPublishingRelease::contract().reference && inputs.len() == 2 {
        let input = ReleaseRollbackInputV1 {
            delivery: decode(inputs, "delivery")?,
            previous: decode(inputs, "previous")?,
        };
        validate_release_rollback(&input)?;
        return Ok(Prepared::Rollback(Box::new(input)));
    }
    Err(F::InvalidInput)
}

/// All effect contracts, without a new route or executable authority.
pub fn publishing_effect_contracts() -> [operation_protocol::OperationContract; 17] {
    use crate::browser_quality::ObserveBrowserQuality;
    use crate::media_asset::{InspectMediaAsset, MaterializeMediaAsset, RenderImageRendition};
    use crate::publishing_contracts::*;
    [
        RenderPublishingCandidate::contract(),
        MaterializePublishingArtifact::contract(),
        CheckPublishingRelease::contract(),
        DeliverPublishingRelease::contract(),
        VerifyPublishingRelease::contract(),
        RollbackPublishingRelease::contract(),
        InspectMediaAsset::contract(),
        MaterializeMediaAsset::contract(),
        RenderImageRendition::contract(),
        crate::astro_snapshot::BuildPrivateAstroPreview::contract(),
        crate::astro_snapshot::ReadPrivateAstroPage::contract(),
        crate::astro_snapshot::ObservePrivateAstroPage::contract(),
        crate::astro_snapshot::PrepareAstroRelease::contract(),
        crate::astro_snapshot::CheckAstroRelease::contract(),
        crate::astro_snapshot::DeliverAstroRelease::contract(),
        crate::astro_snapshot::VerifyAstroRelease::contract(),
        ObserveBrowserQuality::contract(),
    ]
}

fn publishing_effect_contract(
    operation: &OperationRef,
) -> Option<operation_protocol::OperationContract> {
    publishing_effect_contracts()
        .into_iter()
        .find(|contract| &contract.reference == operation)
}

/// Gate A: external artifacts only. This is a local typed preflight, not
/// authentication of the caller or evidence of any physical effect.
pub fn validate_publishing_effect_request(
    request: &operation_protocol::OwnerValidationRequestV1,
) -> Result<
    operation_protocol::OwnerValidationResultV1,
    crate::publishing_contracts::PublishingFailureV1,
> {
    use crate::publishing_contracts::PublishingFailureV1 as F;
    request.validate_shape().map_err(|_| F::InvalidInput)?;
    let contract = publishing_effect_contract(&request.operation).ok_or(F::InvalidInput)?;
    if request.owner != contract.owner
        || request.contract_hash != contract.fingerprint().map_err(|_| F::InvalidInput)?
        || request.input_schemas != contract.inputs
        || request.command_bytes != b"{}"
        || !request.produced_input_ports.is_empty()
        || request.parent.workflow_id
            != operation_protocol::operation_dag_parent_workflow_id_v2(&request.scope.run_id)
    {
        return Err(F::InvalidInput);
    }
    let inputs = request
        .external_inputs
        .iter()
        .map(|(port, artifact)| (port.clone(), artifact.payload.as_slice()))
        .collect();
    prepare_publishing_effect(&request.operation, &inputs)?;
    operation_protocol::OwnerValidationResultV1::accepted(request).map_err(|_| F::InvalidInput)
}

/// Repeat all contract/port checks before entering the private runtime.
/// Actual worker integrity, reciprocal History and durable authority still
/// have to be checked by the owner at the execution boundary.
pub fn prepare_publishing_effect_invocation(
    invocation: &operation_protocol::OwnerInvocationV1,
) -> Result<PreparedPublishingEffectV1, crate::publishing_contracts::PublishingFailureV1> {
    use crate::publishing_contracts::PublishingFailureV1 as F;
    use operation_protocol::ArtifactBinding;
    let checked = &invocation.checked_dispatch;
    let contract = publishing_effect_contract(&checked.operation).ok_or(F::InvalidInput)?;
    if checked.owner != contract.owner
        || checked.effects != contract.effects
        || checked.idempotency != contract.idempotency
        || invocation.command_bytes != b"{}"
        || invocation.bound_inputs.len() != contract.inputs.len()
        || invocation.parent.workflow_id
            != operation_protocol::operation_dag_parent_workflow_id_v2(&checked.scope.run_id)
    {
        return Err(F::InvalidInput);
    }
    let mut inputs = BTreeMap::new();
    for (port, schema) in &contract.inputs {
        let bound = invocation.bound_inputs.get(port).ok_or(F::InvalidInput)?;
        if !matches!(&bound.source, ArtifactBinding::External { artifact }
            if artifact == &bound.artifact_id)
            || bound.produced_evidence.is_some()
            || bound.artifact.scope != checked.scope
            || &bound.artifact.schema != schema
        {
            return Err(F::InvalidInput);
        }
        inputs.insert(port.clone(), bound.artifact.payload.as_slice());
    }
    prepare_publishing_effect(&checked.operation, &inputs)
}

/// Exact Start authority returned by the existing one-step grant/governance
/// check. This data is not itself a capability; the owner must establish
/// reciprocal server History and use the restricted SQL boundary.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishingStartAuthorityV1 {
    pub tenant_id: String,
    pub context_key: String,
    pub run_id: String,
    pub parent_run_id: String,
    pub operation_id: String,
    pub source_payload_hashes: BTreeMap<String, String>,
    pub command_hash: String,
    /// The installed site-media policy independently compares exact Start
    /// bytes and uses PostgreSQL SHA-256, not the legacy grant's BLAKE3.
    #[serde(default)]
    pub site_media: bool,
    #[serde(default)]
    pub browser_egress: Option<crate::browser_quality::BrowserEgressAuthorityV1>,
}

fn site_media_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(64);
    for &byte in Sha256::digest(bytes).iter() {
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 15)]));
    }
    result
}

impl PublishingStartAuthorityV1 {
    pub fn verify(
        &self,
        invocation: &operation_protocol::OwnerInvocationV1,
    ) -> Result<(), crate::publishing_contracts::PublishingFailureV1> {
        use crate::publishing_contracts::PublishingFailureV1 as F;
        let checked = &invocation.checked_dispatch;
        let prepared = prepare_publishing_effect_invocation(invocation)?;
        let media_site = match &prepared {
            PreparedPublishingEffectV1::InspectMedia(input)
            | PreparedPublishingEffectV1::MaterializeMedia(input) => Some(&input.site),
            PreparedPublishingEffectV1::ImageRendition(input) => Some(&input.site),
            _ => None,
        };
        let astro_scope = match &prepared {
            PreparedPublishingEffectV1::AstroPreview(input) => Some(&input.scope),
            PreparedPublishingEffectV1::AstroPageRead(input) => Some(&input.scope),
            PreparedPublishingEffectV1::AstroObserve(input) => Some(&input.page.scope),
            PreparedPublishingEffectV1::AstroReleasePrepare(input) => Some(&input.scope),
            PreparedPublishingEffectV1::AstroReleaseCheck(input) => Some(&input.prepared.scope),
            PreparedPublishingEffectV1::AstroReleaseDeliver(input) => {
                Some(&input.request.prepared.scope)
            }
            PreparedPublishingEffectV1::AstroReleaseVerify(input) => {
                Some(&input.admission.request.prepared.scope)
            }
            _ => None,
        };
        if self.site_media != (media_site.is_some() || astro_scope.is_some())
            || astro_scope.is_some_and(|scope| {
                !scope.valid_for(&checked.scope.tenant_id)
                    || format!("site|{}", scope.site_key) != self.context_key
            })
            || media_site.is_some_and(|site| {
                !site.valid_for(&checked.scope.tenant_id) || site.context() != self.context_key
            })
        {
            return Err(F::AuthorityMissing);
        }
        let hash = |bytes: &[u8]| {
            if self.site_media {
                site_media_sha256(bytes)
            } else {
                operation_protocol::owner_content_hash(bytes)
            }
        };
        let actual: BTreeMap<_, _> = invocation
            .bound_inputs
            .values()
            .map(|bound| {
                (
                    bound.artifact_id.as_str().to_owned(),
                    hash(&bound.artifact.payload),
                )
            })
            .collect();
        if self.tenant_id != checked.scope.tenant_id
            || self.run_id != checked.scope.run_id
            || self.parent_run_id != invocation.parent.run_id
            || self.operation_id != checked.operation.id.as_str()
            || self.context_key.trim().is_empty()
            || (self.browser_egress.is_some() && self.operation_id != "quality.browser.observe")
            || actual.len() != invocation.bound_inputs.len()
            || self.source_payload_hashes != actual
            || self.command_hash != hash(&invocation.command_bytes)
        {
            return Err(F::AuthorityMissing);
        }
        Ok(())
    }
}

/// Pass the exact immutable input bytes by port, without converting them
/// into a lossy generic DTO. SQL corroborates them against the server Start.
pub fn publishing_start_source_bytes(
    invocation: &operation_protocol::OwnerInvocationV1,
) -> Result<BTreeMap<PortId, Vec<u8>>, crate::publishing_contracts::PublishingFailureV1> {
    prepare_publishing_effect_invocation(invocation)?;
    Ok(invocation
        .bound_inputs
        .iter()
        .map(|(port, bound)| (port.clone(), bound.artifact.payload.clone()))
        .collect())
}

/// Strict output union. Neither the runtime nor a caller chooses the port
/// independently of the concrete result variant.
pub enum PublishingEffectOutputV1 {
    Candidate(Box<crate::publishing_contracts::RenderedCandidateV1>),
    Artifact(Box<crate::publishing_contracts::ReleaseArtifactV1>),
    Admission(Box<crate::publishing_contracts::ReleaseAdmissionV1>),
    Delivery(Box<crate::publishing_contracts::DeliveryReceiptV1>),
    Verification(Box<crate::publishing_contracts::ReleaseVerificationV1>),
    Rollback(Box<crate::publishing_contracts::RollbackReceiptV1>),
    MediaInspection(Box<crate::media_asset::MediaInspectionV1>),
    MediaManifest(Box<crate::media_asset::MediaManifestV1>),
    ImageRendition(Box<crate::media_asset::ImageRenditionV1>),
    AstroPreview(Box<crate::astro_snapshot::PrivateAstroCandidateV1>),
    AstroPage(Box<crate::astro_snapshot::PrivateAstroPageV1>),
    AstroObservation(Box<crate::astro_snapshot::PrivateAstroBrowserObservationV1>),
    AstroReleasePrepared(Box<crate::astro_snapshot::PreparedAstroReleaseV1>),
    AstroReleaseAdmission(Box<crate::astro_snapshot::AstroReleaseAdmissionV1>),
    AstroDelivery(Box<crate::astro_snapshot::AstroDeliveryReceiptV1>),
    AstroVerification(Box<crate::astro_snapshot::AstroReleaseVerificationV1>),
    BrowserObservation(Box<crate::browser_quality::BrowserObservationV1>),
}

impl PublishingEffectOutputV1 {
    pub fn encode(
        &self,
        operation: &OperationRef,
    ) -> Result<(PortId, Vec<u8>), crate::publishing_contracts::PublishingFailureV1> {
        use crate::browser_quality::ObserveBrowserQuality;
        use crate::media_asset::{InspectMediaAsset, MaterializeMediaAsset, RenderImageRendition};
        use crate::publishing_contracts::*;
        use PublishingFailureV1 as F;
        let (expected, port, bytes) = match self {
            Self::BrowserObservation(value) => (
                ObserveBrowserQuality::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::MediaInspection(value) => (
                InspectMediaAsset::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::MediaManifest(value) => (
                MaterializeMediaAsset::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::ImageRendition(value) => (
                RenderImageRendition::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::AstroPreview(value) => (
                crate::astro_snapshot::BuildPrivateAstroPreview::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::AstroPage(value) => (
                crate::astro_snapshot::ReadPrivateAstroPage::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::AstroReleaseAdmission(value) => (
                crate::astro_snapshot::CheckAstroRelease::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::AstroVerification(value) => (
                crate::astro_snapshot::VerifyAstroRelease::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::AstroDelivery(value) => (
                crate::astro_snapshot::DeliverAstroRelease::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::AstroReleasePrepared(value) => (
                crate::astro_snapshot::PrepareAstroRelease::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::AstroObservation(value) => (
                crate::astro_snapshot::ObservePrivateAstroPage::contract(),
                "output",
                serde_json::to_vec(value),
            ),
            Self::Candidate(value) => (
                RenderPublishingCandidate::contract(),
                "candidate",
                serde_json::to_vec(value),
            ),
            Self::Artifact(value) => (
                MaterializePublishingArtifact::contract(),
                "artifact",
                serde_json::to_vec(value),
            ),
            Self::Admission(value) => (
                CheckPublishingRelease::contract(),
                "admission",
                serde_json::to_vec(value),
            ),
            Self::Delivery(value) => (
                DeliverPublishingRelease::contract(),
                "delivery",
                serde_json::to_vec(value),
            ),
            Self::Verification(value) => (
                VerifyPublishingRelease::contract(),
                "proof",
                serde_json::to_vec(value),
            ),
            Self::Rollback(value) => (
                RollbackPublishingRelease::contract(),
                "receipt",
                serde_json::to_vec(value),
            ),
        };
        if &expected.reference != operation {
            return Err(F::IdentityMismatch);
        }
        let bytes = bytes.map_err(|_| F::InvalidInput)?;
        if bytes.is_empty() || bytes.len() > DAG_MAX_RESULT_BYTES {
            return Err(F::InputTooLarge);
        }
        Ok((PortId::from(port), bytes))
    }
}

#[cfg(test)]
mod publishing_effect_tests {
    use super::*;
    use crate::cms_review_contracts::CmsRevisionIdentityV1;
    use crate::publishing_contracts::*;

    fn candidate() -> RenderedCandidateV1 {
        let content = "page";
        RenderedCandidateV1 {
            revision: CmsRevisionIdentityV1 {
                page_node_key: "page".into(),
                revision_id: "revision".into(),
                draft_key: "draft".into(),
                revision_hash: "a".repeat(64),
            },
            decision_key: "decision".into(),
            scope_signature: "scope".into(),
            builder_version: "builder".into(),
            base_url: "https://example.test".into(),
            files: vec![RenderedReleaseFileV1 {
                relative_path: "index.html".into(),
                content: content.into(),
                content_hash: operation_protocol::owner_content_hash(content.as_bytes()),
            }],
            pages: vec![ReleasePreviewPageV1 {
                page_node_key: "page".into(),
                revision_id: "revision".into(),
                canonical_url_path: "/".into(),
                relative_path: "index.html".into(),
                required_link_paths: Vec::new(),
            }],
        }
    }

    #[test]
    fn typed_output_cannot_be_substituted_across_operations() {
        let candidate = candidate();
        let operation = RenderPublishingCandidate::contract().reference;
        let output = PublishingEffectOutputV1::Candidate(Box::new(candidate.clone()));
        let (port, bytes) = output.encode(&operation).unwrap();
        assert_eq!(port, PortId::from("candidate"));
        assert_eq!(
            serde_json::from_slice::<RenderedCandidateV1>(&bytes).unwrap(),
            candidate
        );
        assert_eq!(
            output.encode(&MaterializePublishingArtifact::contract().reference),
            Err(PublishingFailureV1::IdentityMismatch)
        );
        let contracts = publishing_effect_contracts();
        assert_eq!(contracts.len(), 17);
        let preview = crate::astro_snapshot::BuildPrivateAstroPreview::contract();
        assert!(contracts.iter().any(|contract| contract == &preview));
        assert_eq!(
            output.encode(&preview.reference),
            Err(PublishingFailureV1::IdentityMismatch)
        );
        assert_eq!(
            contracts
                .iter()
                .filter(|contract| contract.owner.as_str() == "postgres_store")
                .count(),
            1
        );
    }

    #[test]
    fn exact_effect_schemas_and_verification_to_rollback_port() {
        let schemas = publishing_effect_owner_schemas().unwrap();
        assert_eq!(schemas.len(), publishing_effect_contracts().len());
        let preview = crate::astro_snapshot::BuildPrivateAstroPreview::contract();
        assert!(schemas.contains_key(&preview.reference));
        let check = crate::astro_snapshot::CheckAstroRelease::contract();
        let deliver = crate::astro_snapshot::DeliverAstroRelease::contract();
        assert_eq!(
            check.outputs.get(&PortId::from("output")),
            deliver.inputs.get(&PortId::from("input"))
        );
        let astro_verify = crate::astro_snapshot::VerifyAstroRelease::contract();
        assert_eq!(
            deliver.outputs.get(&PortId::from("output")),
            astro_verify.inputs.get(&PortId::from("input"))
        );
        let verification = VerifyPublishingRelease::contract();
        let rollback = RollbackPublishingRelease::contract();
        assert_eq!(
            verification.outputs.get(&PortId::from("proof")),
            rollback.inputs.get(&PortId::from("previous"))
        );
        assert_eq!(
            schemas[&verification.reference].schema.outputs[&PortId::from("proof")].schema_id,
            schemas[&rollback.reference].schema.inputs[&PortId::from("previous")].schema_id
        );
    }

    #[test]
    fn materialization_rejects_altered_bytes_paths_and_wire_authority() {
        let operation = MaterializePublishingArtifact::contract().reference;
        let prepare = |input: &RenderedCandidateV1| {
            let bytes = serde_json::to_vec(input).unwrap();
            prepare_publishing_effect(
                &operation,
                &BTreeMap::from([("candidate".into(), bytes.as_slice())]),
            )
        };
        let mut input = candidate();
        assert!(matches!(
            prepare(&input),
            Ok(PreparedPublishingEffectV1::Materialize(_))
        ));
        input.files[0].content.push('!');
        assert!(matches!(
            prepare(&input),
            Err(PublishingFailureV1::ContentMismatch)
        ));
        let mut input = candidate();
        let mut extra = input.files[0].clone();
        extra.relative_path = "index.html/child.txt".into();
        input.files.push(extra);
        assert!(matches!(
            prepare(&input),
            Err(PublishingFailureV1::InvalidPath)
        ));
        let duplicate = br#"{"revision":{},"revision":{}}"#;
        assert!(matches!(
            prepare_publishing_effect(
                &operation,
                &BTreeMap::from([("candidate".into(), duplicate.as_slice())]),
            ),
            Err(PublishingFailureV1::InvalidInput)
        ));
    }
}

#[cfg(test)]
#[test]
fn authored_design_snapshot_roundtrip_uses_the_canonical_wire_shape() {
    use crate::site_design::SiteDesignV2;

    let bytes = br#"{"colors":{"ink":{"red":0,"green":0,"blue":0},"paper":{"red":255,"green":255,"blue":255}},"fonts":{"body":{"kind":"system","family":"sans_serif"}},"spacing_px":{"space":16},"radius_px":{"none":0},"typography":{"body":{"font":"body","size_px":16,"weight":400,"line_height_percent":150,"foreground":"ink","background":"paper"}},"grid":[{"key":"base","min_width_px":0,"columns":1,"max_content_width_px":720,"gutter":"space","gap":"space"}],"components":{"heading":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"text":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"list":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"table":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"media":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"cards":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"faq":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"quote":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"chart":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"},"call_to_action":{"typography":"body","padding":"space","gap":"space","radius":"none","width":"full","alignment":"start"}},"templates":{"default":{"body_typography":"body","header":true,"navigation":true,"footer":true,"components":{}}},"default_template":"default"}"#;
    let design: SiteDesignV2 = serde_json::from_slice(bytes).unwrap();
    design.validate().unwrap();
    let encoded = serde_json::to_vec(&design).unwrap();
    assert_eq!(
        serde_json::from_slice::<SiteDesignV2>(&encoded).unwrap(),
        design
    );
}
