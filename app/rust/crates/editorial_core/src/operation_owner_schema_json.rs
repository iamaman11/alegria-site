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
                "headline": "Expert travel visa guide",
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
