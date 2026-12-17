use super::*;
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use truth_domain::{
    operation_owner_schema_json::{
        decode_entity_vector_query, decode_scoped_multimodal_search, encode_scoped_entity_hits,
        encode_scoped_multimodal_hits,
    },
    scoped_multimodal_search::SearchScopedMultimodal,
    scoped_vector_candidates::SearchEntityVectorCandidates,
};

fn contract(operation: &OperationRef) -> Option<OperationContract> {
    [
        SearchEntityVectorCandidates::contract(),
        SearchScopedMultimodal::contract(),
    ]
    .into_iter()
    .find(|contract| &contract.reference == operation)
}

pub(super) fn handles(operation: &OperationRef) -> bool {
    contract(operation).is_some()
}

pub(super) fn validate(
    request: &OwnerValidationRequestV1,
) -> Result<OwnerValidationResultV1, WorkflowTermination> {
    let contract = contract(&request.operation).ok_or_else(invalid_validation)?;
    let bytes = request
        .single_input_payload(&contract, b"{}")
        .map_err(|_| invalid_validation())?
        .ok_or_else(invalid_validation)?;
    let tenant = &request.scope.tenant_id;
    if request.operation == SearchEntityVectorCandidates::contract().reference {
        decode_entity_vector_query(bytes, tenant).map_err(|_| invalid_validation())?;
    } else {
        decode_scoped_multimodal_search(bytes, tenant).map_err(|_| invalid_validation())?;
    }
    OwnerValidationResultV1::accepted(request).map_err(|_| invalid_validation())
}

fn invalid_validation() -> WorkflowTermination {
    WorkflowTermination::failed_application(ApplicationFailure::non_retryable(diagnostic_error(
        "knowledge.scoped_search.invalid_request",
    )))
}

impl VectorActivities {
    pub(super) async fn execute_scoped_search(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.scoped_search.invalid_request");
        let info = ctx.info();
        if info.workflow_type.as_deref() != Some(OWNER_OPERATION_CHILD_TYPE_V1)
            || info.task_queue != QUEUE
        {
            return Err(denied());
        }
        let execution = TemporalExecutionIdentityV4 {
            workflow_id: info.workflow_id.clone().ok_or_else(denied)?,
            run_id: info.workflow_run_id.clone().ok_or_else(denied)?,
        };
        invocation
            .verify_integrity(&self.routes)
            .map_err(|_| denied())?;
        let checked = &invocation.checked_dispatch;
        let installed = contract(&checked.operation).ok_or_else(denied)?;
        let bound = invocation
            .single_bound_input(&installed, b"{}")
            .map_err(|_| denied())?;
        if !matches!(&bound.source, ArtifactBinding::External { .. }) {
            return Err(denied());
        }
        let proof = temporal_owner_history::attest_owner_invocation_with_producers(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            &self.routes,
            &[],
        )
        .await
        .map_err(|_| terminal("knowledge.scoped_search.history_unverified"))?;
        let tenant = &checked.scope.tenant_id;
        let payload = &bound.artifact.payload;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        let entity = checked.operation == SearchEntityVectorCandidates::contract().reference;
        let statement = if entity {
            decode_entity_vector_query(payload, tenant).map_err(|_| denied())?;
            "SELECT pipeline.authorize_scoped_entity_vectors_v2($1,$2,$3,$4,$5)"
        } else {
            decode_scoped_multimodal_search(payload, tenant).map_err(|_| denied())?;
            "SELECT pipeline.authorize_scoped_multimodal_search_v2($1,$2,$3,$4,$5)"
        };
        sqlx::query(statement)
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(payload)
            .bind(checked.instance.as_str())
            .execute(&self.pool)
            .await
            .map_err(|_| terminal("knowledge.scoped_search.policy_denied"))?;
        let client =
            knowledge_vector_core::source_retrieval::connect_qdrant(&self.provider.qdrant_url)
                .await
                .map_err(|_| terminal("knowledge.scoped_search.transport_unavailable"))?;
        let bytes = if entity {
            let input = decode_entity_vector_query(payload, tenant).map_err(|_| denied())?;
            let hits =
                knowledge_vector_core::entity_retrieval::search_dictionary(&client, &input, tenant)
                    .await
                    .map_err(|_| terminal("knowledge.scoped_search.dictionary_unavailable"))?;
            encode_scoped_entity_hits(&hits).map_err(|_| denied())?
        } else {
            let input = decode_scoped_multimodal_search(payload, tenant).map_err(|_| denied())?;
            let hits = knowledge_vector_core::multimodal_storage::search_scoped_media(
                &client, &input, tenant,
            )
            .await
            .map_err(|_| terminal("knowledge.scoped_search.media_unavailable"))?;
            encode_scoped_multimodal_hits(&hits).map_err(|_| denied())?
        };
        let port = PortId::from("output");
        let receipt = format!(
            "{}@{}:{}:{}",
            checked.operation.id.as_str(),
            checked.operation.revision,
            checked.execution_key,
            owner_content_hash(&bytes)
        );
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: installed.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: receipt.clone(),
                    payload: bytes,
                },
            )]),
            receipt_bytes: receipt.into_bytes(),
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "scoped retrieval result")
            .map_err(|_| terminal("knowledge.scoped_search.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| denied())?;
        Ok(result)
    }
}
