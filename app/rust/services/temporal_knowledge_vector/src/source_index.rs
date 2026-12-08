//! Reference-only indexing and explicit bounded materialization. No paid call.
use super::*;
use knowledge_vector_core::embedding_storage::{connect_qdrant, read_embedding_reference};
use knowledge_vector_core::source_retrieval::index_source_vectors;
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use temporal_owner_history::RequiredProducer;
use truth_domain::operation_owner_schema_json::{
    decode_embedding_reference, encode_materialized_embeddings, encode_source_index_receipt,
};
use truth_domain::vector_embedding_contract::{ComputeEmbeddings, ReadEmbeddingResult};
use truth_domain::vector_sources::IndexSourceVectors;

pub(super) fn contract() -> OperationContract {
    IndexSourceVectors::contract()
}

pub(super) fn is_source_index(operation: &OperationRef) -> bool {
    operation == &contract().reference
}

pub(super) fn is_embedding_read(operation: &OperationRef) -> bool {
    operation == &ReadEmbeddingResult::contract().reference
}

impl VectorActivities {
    pub(super) async fn execute_reference_operation(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.embedding_reference.invalid");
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
        let index = is_source_index(&checked.operation);
        let installed = if index {
            contract()
        } else {
            ReadEmbeddingResult::contract()
        };
        let port = PortId::from("input");
        let output = PortId::from("output");
        let bound = invocation.bound_inputs.get(&port).ok_or_else(denied)?;
        if checked.operation != installed.reference
            || checked.owner != installed.owner
            || checked.effects != installed.effects
            || checked.idempotency != installed.idempotency
            || invocation.command_bytes != b"{}"
            || invocation.bound_inputs.len() != 1
        {
            return Err(denied());
        }
        let producer = ComputeEmbeddings::contract().reference;
        let required = if matches!(&bound.source, ArtifactBinding::Produced { .. }) {
            vec![RequiredProducer {
                consumer_port: &port,
                operation: &producer,
                output_port: &output,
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
        .map_err(|_| terminal("knowledge.embedding_reference.history_unverified"))?;
        let tenant = &checked.scope.tenant_id;
        let payload = &bound.artifact.payload;
        let reference = decode_embedding_reference(payload, tenant).map_err(|_| denied())?;
        if index {
            reference.validate_source(tenant).map_err(|_| denied())?;
        }
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        if let Some(evidence) = proof
            .verified_produced_input(invocation, &port)
            .map_err(|_| denied())?
        {
            let history_writer = self.history_writer.as_ref().ok_or_else(|| {
                terminal("knowledge.embedding_reference.history_writer_not_installed")
            })?;
            let saved: bool = sqlx::query_scalar(
                "SELECT pipeline.record_site_architect_produced_input_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(checked.instance.as_str())
            .bind(port.as_str())
            .bind(bound.artifact.schema.id.as_str())
            .bind(i32::try_from(bound.artifact.schema.revision).map_err(|_| denied())?)
            .bind(payload)
            .bind(sqlx::types::Json(evidence))
            .fetch_one(history_writer)
            .await
            .map_err(read_error)?;
            if !saved {
                return Err(denied());
            }
        }
        let context = format!(
            "topic|{}|{}",
            reference.scope.site_key, reference.scope.topic_key
        );
        let sql = if index {
            "SELECT pipeline.authorize_source_vector_index_v1($1,$2,$3,$4,$5,$6)"
        } else {
            "SELECT pipeline.authorize_embedding_read_v1($1,$2,$3,$4,$5,$6)"
        };
        sqlx::query(sql)
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(checked.instance.as_str())
            .bind(&context)
            .bind(payload)
            .execute(&self.pool)
            .await
            .map_err(|_| terminal("knowledge.embedding_reference.receipt_denied"))?;
        let qdrant = connect_qdrant(&self.provider.qdrant_url)
            .await
            .map_err(|_| terminal("knowledge.embedding_reference.transport_unavailable"))?;
        let bytes = if index {
            let receipt = index_source_vectors(&qdrant, &reference, tenant)
                .await
                .map_err(|_| terminal("knowledge.source_vectors.index_unconfirmed"))?;
            encode_source_index_receipt(&receipt).map_err(|_| denied())?
        } else {
            let set = read_embedding_reference(&qdrant, &reference, tenant)
                .await
                .map_err(|_| terminal("knowledge.embedding_reference.stored_result_unavailable"))?;
            encode_materialized_embeddings(&set, tenant)
                .map_err(|_| terminal("knowledge.embeddings.read.result_too_large"))?
        };
        let receipt = format!(
            "knowledge.embedding_reference:{}:{}:{}",
            checked.execution_key, reference.origin, reference.result_sha256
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
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "embedding reference result")
            .map_err(|_| denied())?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| denied())?;
        Ok(result)
    }
}
