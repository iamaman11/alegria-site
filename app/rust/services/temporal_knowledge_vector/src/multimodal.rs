//! Native non-paid multimodal operations on the existing vector queue.
use super::*;
use futures::TryStreamExt;
use knowledge_vector_core::embedding_storage::connect_qdrant;
use knowledge_vector_core::multimodal_storage::{read_reference, MultimodalCorpusSearch};
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use truth_domain::operation_owner_schema_json::{
    decode_multimodal_reference, decode_multimodal_search_policy, encode_multimodal_matches,
    encode_multimodal_set,
};
use truth_domain::vector_multimodal::{
    ComputeMultimodal, MultimodalReferenceV1, MultimodalSearchInputV1, MultimodalSetV1,
    ReadMultimodal, SearchMultimodal,
};

pub(super) fn read_contract() -> OperationContract {
    ReadMultimodal::contract()
}

pub(super) fn search_contract() -> OperationContract {
    SearchMultimodal::contract()
}

pub(super) fn is_read(operation: &OperationRef) -> bool {
    operation == &read_contract().reference
}

pub(super) fn is_search(operation: &OperationRef) -> bool {
    operation == &search_contract().reference
}

impl VectorActivities {
    pub(super) async fn execute_multimodal_read_or_search(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.multimodal.invalid_request");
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
        let search = is_search(&checked.operation);
        let installed = if search {
            search_contract()
        } else {
            read_contract()
        };
        let port = PortId::from(if search { "query" } else { "input" });
        let output = PortId::from("output");
        let bound = invocation.bound_inputs.get(&port).ok_or_else(denied)?;
        if checked.operation != installed.reference
            || checked.owner != installed.owner
            || checked.effects != installed.effects
            || checked.idempotency != installed.idempotency
            || invocation.command_bytes != b"{}"
            || invocation.bound_inputs.len() != installed.inputs.len()
        {
            return Err(denied());
        }
        let policy_port = PortId::from("policy");
        let policy_bytes = if search {
            let policy = invocation
                .bound_inputs
                .get(&policy_port)
                .ok_or_else(denied)?;
            if !matches!(&policy.source, ArtifactBinding::External { .. }) {
                return Err(denied());
            }
            Some(policy.artifact.payload.as_slice())
        } else {
            None
        };
        let producer = ComputeMultimodal::contract().reference;
        let required = if matches!(&bound.source, ArtifactBinding::Produced { .. }) {
            vec![temporal_owner_history::RequiredProducer {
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
        .map_err(|_| terminal("knowledge.multimodal.history_unverified"))?;
        let tenant = &checked.scope.tenant_id;
        let payload = &bound.artifact.payload;
        let reference = decode_multimodal_reference(payload, tenant).map_err(|_| denied())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        if let Some(evidence) = proof
            .verified_produced_input(invocation, &port)
            .map_err(|_| denied())?
        {
            let writer = self
                .history_writer
                .as_ref()
                .ok_or_else(|| terminal("knowledge.multimodal.history_writer_not_installed"))?;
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
            .fetch_one(writer)
            .await
            .map_err(read_error)?;
            if !saved {
                return Err(denied());
            }
        }
        let bytes = if let Some(policy_bytes) = policy_bytes {
            let policy = decode_multimodal_search_policy(policy_bytes).map_err(|_| denied())?;
            let input = MultimodalSearchInputV1 {
                query: reference.clone(),
                policy,
            };
            input.validate(tenant).map_err(|_| denied())?;
            let mut rows = sqlx::query_scalar::<_, sqlx::types::Json<MultimodalReferenceV1>>(
                "SELECT pipeline.authorize_multimodal_search_v1($1,$2,$3,$4,$5,$6)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(checked.instance.as_str())
            .bind(payload)
            .bind(policy_bytes)
            .fetch(&self.pool);
            // Even an empty corpus must complete SQL authorization before
            // accessing Qdrant. The single statement owns the snapshot.
            let mut next = rows
                .try_next()
                .await
                .map_err(|_| terminal("knowledge.multimodal.search_receipt_denied"))?;
            let qdrant = connect_qdrant(&self.provider.qdrant_url)
                .await
                .map_err(|_| terminal("knowledge.multimodal.qdrant_unavailable"))?;
            let mut scan = MultimodalCorpusSearch::start(&qdrant, input.clone(), tenant)
                .await
                .map_err(|_| terminal("knowledge.multimodal.query_unavailable"))?;
            let mut batch = Vec::with_capacity(16);
            while let Some(document) = next {
                batch.push(document.0);
                if batch.len() == 16 {
                    scan.push_batch(&qdrant, std::mem::take(&mut batch), tenant)
                        .await
                        .map_err(|_| terminal("knowledge.multimodal.corpus_incomplete"))?;
                }
                next = rows
                    .try_next()
                    .await
                    .map_err(|_| terminal("knowledge.multimodal.corpus_read_failed"))?;
            }
            if !batch.is_empty() {
                scan.push_batch(&qdrant, batch, tenant)
                    .await
                    .map_err(|_| terminal("knowledge.multimodal.corpus_incomplete"))?;
            }
            let matches = scan
                .finish(tenant)
                .map_err(|_| terminal("knowledge.multimodal.corpus_incomplete"))?;
            encode_multimodal_matches(&matches, &input, tenant).map_err(|_| denied())?
        } else {
            sqlx::query("SELECT pipeline.authorize_multimodal_read_v1($1,$2,$3,$4,$5)")
                .bind(run)
                .bind(&invocation.parent.run_id)
                .bind(proof.parent_start_bytes())
                .bind(checked.instance.as_str())
                .bind(payload)
                .execute(&self.pool)
                .await
                .map_err(|_| terminal("knowledge.multimodal.read_receipt_denied"))?;
            let qdrant = connect_qdrant(&self.provider.qdrant_url)
                .await
                .map_err(|_| terminal("knowledge.multimodal.qdrant_unavailable"))?;
            let vectors = read_reference(&qdrant, &reference, tenant)
                .await
                .map_err(|_| terminal("knowledge.multimodal.stored_result_unavailable"))?;
            encode_multimodal_set(
                &MultimodalSetV1 {
                    reference: reference.clone(),
                    vectors,
                },
                tenant,
            )
            .map_err(|_| denied())?
        };
        let receipt = format!(
            "{}:{}:{}:{}",
            checked.operation.id,
            checked.execution_key,
            reference.origin,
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
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "multimodal result")
            .map_err(|_| terminal("knowledge.multimodal.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| denied())?;
        Ok(result)
    }
}
