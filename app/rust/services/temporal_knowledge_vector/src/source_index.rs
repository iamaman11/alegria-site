//! Index only material prepared by PostgreSQL and actually embedded in the
//! same or a prior checked Temporal plan. No paid call or unverified vector.
use super::*;
use knowledge_vector_core::source_retrieval::{connect_qdrant, index_source_vectors};
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use temporal_owner_history::RequiredProducer;
use truth_domain::operation_owner_schema_json::{
    decode_embedding_request, decode_embedding_set, encode_source_index_receipt,
};
use truth_domain::vector_embedding_contract::{embedding_result_sha256, ComputeEmbeddings};
use truth_domain::vector_sources::{
    IndexSourceVectors, PrepareSourceEmbeddings, SourceVectorIndexV1,
};

pub(super) fn contract() -> OperationContract {
    IndexSourceVectors::contract()
}

pub(super) fn is_source_index(operation: &OperationRef) -> bool {
    operation == &contract().reference
}

impl VectorActivities {
    pub(super) async fn execute_source_index(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.source_vectors.index_invalid");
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
        let request_port = PortId::from("request");
        let embedding_port = PortId::from("embeddings");
        let output = PortId::from("output");
        let request = invocation
            .bound_inputs
            .get(&request_port)
            .ok_or_else(denied)?;
        let embeddings = invocation
            .bound_inputs
            .get(&embedding_port)
            .ok_or_else(denied)?;
        if checked.operation != installed.reference
            || checked.owner != installed.owner
            || checked.effects != installed.effects
            || checked.idempotency != installed.idempotency
            || invocation.command_bytes != b"{}"
            || invocation.bound_inputs.len() != 2
        {
            return Err(denied());
        }
        let produced = matches!(&request.source, ArtifactBinding::Produced { .. })
            && matches!(&embeddings.source, ArtifactBinding::Produced { .. });
        let external = matches!(&request.source, ArtifactBinding::External { .. })
            && matches!(&embeddings.source, ArtifactBinding::External { .. });
        if !produced && !external {
            return Err(denied());
        }
        let prepare = PrepareSourceEmbeddings::contract().reference;
        let compute = ComputeEmbeddings::contract().reference;
        let required = if produced {
            vec![
                RequiredProducer {
                    consumer_port: &request_port,
                    operation: &prepare,
                    output_port: &output,
                },
                RequiredProducer {
                    consumer_port: &embedding_port,
                    operation: &compute,
                    output_port: &output,
                },
            ]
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
        .map_err(|_| terminal("knowledge.source_vectors.index_history_unverified"))?;
        if produced {
            proof
                .verify_link(
                    &embedding_port,
                    &PortId::from("input"),
                    &request_port,
                    &output,
                )
                .map_err(|_| denied())?;
        }
        let tenant = &checked.scope.tenant_id;
        let input = SourceVectorIndexV1 {
            request: decode_embedding_request(&request.artifact.payload, tenant)
                .map_err(|_| denied())?,
            embeddings: decode_embedding_set(&embeddings.artifact.payload).map_err(|_| denied())?,
        };
        let sections = input.sections(tenant).map_err(|_| denied())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        let context = format!(
            "topic|{}|{}",
            input.request.scope.site_key, input.request.scope.topic_key
        );
        let origin: String = sqlx::query_scalar(
            "SELECT pipeline.authorize_source_vector_index_v1($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(proof.parent_start_bytes())
        .bind(checked.instance.as_str())
        .bind(&context)
        .bind(embedding_result_sha256(&request.artifact.payload))
        .bind(embedding_result_sha256(&embeddings.artifact.payload))
        .fetch_one(&self.pool)
        .await
        .map_err(read_error)?;
        let qdrant = connect_qdrant(&self.provider.qdrant_url)
            .await
            .map_err(|_| terminal("knowledge.source_vectors.index_transport_unavailable"))?;
        let indexed = index_source_vectors(
            &qdrant,
            &input.request,
            &input.embeddings,
            &sections,
            &origin,
            tenant,
        )
        .await
        .map_err(|_| terminal("knowledge.source_vectors.index_unconfirmed"))?;
        let bytes = encode_source_index_receipt(&indexed).map_err(|_| denied())?;
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                output.clone(),
                AdmittedArtifactV1 {
                    schema: installed.outputs[&output].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("knowledge.source_vectors.index:{}", checked.execution_key),
                    payload: bytes.clone(),
                },
            )]),
            receipt_bytes: bytes,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "source vector index receipt")
            .map_err(|_| denied())?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| denied())?;
        Ok(result)
    }
}
