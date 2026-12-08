//! Source-vector search uses previously computed vectors, never Voyage AI.
use super::*;
use knowledge_vector_core::source_retrieval::{search_source_text, search_source_vectors};
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use truth_domain::operation_owner_schema_json::{
    decode_embedding_reference, decode_source_search_policy, decode_source_text_search,
    encode_source_search_matches, encode_source_text_matches,
};
use truth_domain::vector_embedding_contract::ComputeEmbeddings;
use truth_domain::vector_sources::{
    source_vector_collection, SearchSourceText, SearchSourceVectors, SourceVectorSearchV1,
};

pub(super) fn contract() -> OperationContract {
    SearchSourceVectors::contract()
}

pub(super) fn is_source_search(operation: &OperationRef) -> bool {
    operation == &contract().reference
}

pub(super) fn text_contract() -> OperationContract {
    SearchSourceText::contract()
}

pub(super) fn is_text_search(operation: &OperationRef) -> bool {
    operation == &text_contract().reference
}

impl VectorActivities {
    pub(super) async fn execute_text_search(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.source_text.invalid_request");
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
        let installed = text_contract();
        let port = PortId::from("input");
        let output = PortId::from("output");
        let bound = invocation.bound_inputs.get(&port).ok_or_else(denied)?;
        if checked.operation != installed.reference
            || checked.owner != installed.owner
            || checked.effects != installed.effects
            || checked.idempotency != installed.idempotency
            || invocation.command_bytes != b"{}"
            || invocation.bound_inputs.len() != 1
            || !matches!(&bound.source, ArtifactBinding::External { .. })
        {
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
        .map_err(|_| terminal("knowledge.source_text.history_unverified"))?;
        let tenant = &checked.scope.tenant_id;
        let bytes = &bound.artifact.payload;
        let request = decode_source_text_search(bytes, tenant).map_err(|_| denied())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        sqlx::query("SELECT pipeline.authorize_source_text_search_v1($1,$2,$3,$4,$5)")
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(bytes)
            .bind(checked.instance.as_str())
            .execute(&self.pool)
            .await
            .map_err(|_| terminal("knowledge.source_text.policy_denied"))?;
        let qdrant =
            knowledge_vector_core::source_retrieval::connect_qdrant(&self.provider.qdrant_url)
                .await
                .map_err(|_| terminal("knowledge.source_text.transport_unavailable"))?;
        let matches = search_source_text(&qdrant, &request, tenant)
            .await
            .map_err(|_| terminal("knowledge.source_text.retrieval_failed"))?;
        let bytes = encode_source_text_matches(&matches)
            .map_err(|_| terminal("knowledge.source_text.result_invalid"))?;
        let receipt = format!(
            "knowledge.source_text.search:{}:{}:{}",
            checked.execution_key,
            source_vector_collection(request.profile),
            owner_content_hash(&bytes)
        );
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                output.clone(),
                AdmittedArtifactV1 {
                    schema: installed.outputs[&output].clone(),
                    scope: checked.scope.clone(),
                    provenance: receipt.clone(),
                    payload: bytes,
                },
            )]),
            receipt_bytes: receipt.into_bytes(),
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "source text result")
            .map_err(|_| terminal("knowledge.source_text.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| denied())?;
        Ok(result)
    }

    pub(super) async fn execute_source_search(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.source_vectors.invalid_request");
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
        let installed = contract();
        let query_port = PortId::from("query");
        let output_port = PortId::from("output");
        let query = invocation
            .bound_inputs
            .get(&query_port)
            .ok_or_else(denied)?;
        let policy = invocation
            .bound_inputs
            .get(&PortId::from("policy"))
            .ok_or_else(denied)?;
        if checked.operation != installed.reference
            || checked.owner != installed.owner
            || checked.effects != installed.effects
            || checked.idempotency != installed.idempotency
            || invocation.command_bytes != b"{}"
            || invocation.bound_inputs.len() != 2
            || !matches!(&policy.source, ArtifactBinding::External { .. })
        {
            return Err(denied());
        }
        let producer = ComputeEmbeddings::contract().reference;
        let required = if matches!(&query.source, ArtifactBinding::Produced { .. }) {
            vec![temporal_owner_history::RequiredProducer {
                consumer_port: &query_port,
                operation: &producer,
                output_port: &output_port,
            }]
        } else {
            Vec::new()
        };
        let proof = temporal_owner_history::attest_owner_invocation_with_producers(
            &self.client,
            &self.namespace,
            invocation,
            &execution,
            &self.routes,
            &required,
        )
        .await
        .map_err(|_| terminal("knowledge.source_vectors.history_unverified"))?;
        let tenant = &checked.scope.tenant_id;
        let reference =
            decode_embedding_reference(&query.artifact.payload, tenant).map_err(|_| denied())?;
        let policy = decode_source_search_policy(&policy.artifact.payload).map_err(|_| denied())?;
        if reference.profile.mode != truth_domain::vector_embedding_contract::EmbeddingModeV1::Query
            || reference.items.len() != 1
        {
            return Err(denied());
        }
        policy
            .validate_query(&reference.items[0])
            .map_err(|_| denied())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        let context = format!(
            "topic|{}|{}",
            reference.scope.site_key, reference.scope.topic_key
        );
        sqlx::query("SELECT pipeline.authorize_source_vector_search_v1($1,$2,$3,$4,$5,$6)")
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(checked.instance.as_str())
            .bind(&context)
            .bind(&query.artifact.payload)
            .execute(&self.pool)
            .await
            .map_err(|_| terminal("knowledge.source_vectors.policy_denied"))?;
        let collection = source_vector_collection(reference.profile);
        let qdrant =
            knowledge_vector_core::source_retrieval::connect_qdrant(&self.provider.qdrant_url)
                .await
                .map_err(|_| terminal("knowledge.source_vectors.transport_unavailable"))?;
        let query = knowledge_vector_core::embedding_storage::read_embedding_reference(
            &qdrant, &reference, tenant,
        )
        .await
        .map_err(|_| terminal("knowledge.source_vectors.reference_unavailable"))?;
        let request = SourceVectorSearchV1 { query, policy };
        let matches = search_source_vectors(&qdrant, &collection, &request, tenant)
            .await
            .map_err(|_| terminal("knowledge.source_vectors.retrieval_failed"))?;
        let bytes = encode_source_search_matches(&matches)
            .map_err(|_| terminal("knowledge.source_vectors.result_invalid"))?;
        let receipt = format!(
            "knowledge.source_vectors.search:{}:{}:{}",
            checked.execution_key,
            collection,
            owner_content_hash(&bytes)
        );
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                output_port.clone(),
                AdmittedArtifactV1 {
                    schema: installed.outputs[&output_port].clone(),
                    scope: checked.scope.clone(),
                    provenance: receipt.clone(),
                    payload: bytes,
                },
            )]),
            receipt_bytes: receipt.into_bytes(),
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "source vector search result")
            .map_err(|_| terminal("knowledge.source_vectors.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| terminal("knowledge.source_vectors.result_invalid"))?;
        Ok(result)
    }
}
