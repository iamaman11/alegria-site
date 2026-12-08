//! Installed-policy execution of independent paid embeddings.
use super::*;
use knowledge_vector_core::embedding::{execute_admitted_embedding, EmbeddingBudget};
use knowledge_vector_core::embedding_storage::{
    check_embedding_storage, connect_qdrant, persist_embedding_result, prepare_embedding_storage,
    read_embedding_result,
};
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use truth_domain::operation_owner_schema_json::{
    decode_embedding_request, encode_embedding_receipt, encode_embedding_reference,
    EmbeddingReceiptV1,
};
use truth_domain::vector_embedding_contract::{
    ComputeEmbeddings, EmbeddingReferenceV1, EmbeddingRequestV1,
};
use truth_domain::vector_sources::PrepareSourceEmbeddings;

pub(super) fn contract() -> OperationContract {
    ComputeEmbeddings::contract()
}

pub(super) fn is_embedding(operation: &OperationRef) -> bool {
    operation == &contract().reference
}

#[derive(sqlx::FromRow)]
struct Reservation {
    state: String,
    send_permit: Option<Uuid>,
    result_origin: Option<String>,
    result_hash: Option<String>,
    tokens: Option<i64>,
    cost: Option<i64>,
    reservation: i64,
    token_ceiling: i64,
    token_rate: i64,
    reused_from: Option<String>,
}

impl Reservation {
    fn budget(&self, request: &EmbeddingRequestV1) -> Result<EmbeddingBudget> {
        let budget = EmbeddingBudget {
            tariff: ModelTariff {
                model: request.profile.model.id().into(),
                max_tokens_per_request: u64::try_from(self.token_ceiling)?,
                usd_micros_per_million_tokens: u64::try_from(self.token_rate)?,
            },
            max_cost_usd_micros: u64::try_from(self.reservation)?,
        };
        ensure!(
            budget.maximum_cost(request, &request.scope.tenant_id)? == budget.max_cost_usd_micros,
            "embedding reservation mismatch"
        );
        Ok(budget)
    }
}

impl VectorActivities {
    pub(super) async fn execute_embedding(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.embeddings.invalid_request");
        let unknown = || terminal("knowledge.embeddings.outcome_unknown");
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
        let bound = invocation
            .bound_inputs
            .get(&PortId::from("input"))
            .ok_or_else(denied)?;
        if checked.operation != installed.reference
            || checked.owner != installed.owner
            || checked.effects != installed.effects
            || checked.idempotency != installed.idempotency
            || invocation.command_bytes != b"{}"
            || invocation.bound_inputs.len() != 1
        {
            return Err(denied());
        }
        let input_port = PortId::from("input");
        let output_port = PortId::from("output");
        let producer = PrepareSourceEmbeddings::contract().reference;
        let required = if matches!(&bound.source, ArtifactBinding::Produced { .. }) {
            vec![temporal_owner_history::RequiredProducer {
                consumer_port: &input_port,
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
        .map_err(|_| terminal("knowledge.embeddings.history_unverified"))?;
        let source = &bound.artifact.payload;
        let tenant = &checked.scope.tenant_id;
        let request = decode_embedding_request(source, tenant).map_err(|_| denied())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        // A confirmed exact reuse needs no provider credential. SQL never
        // reserves a new send when the transport is not configured.
        let key = self.provider.api_key.as_deref();
        let qdrant = connect_qdrant(&self.provider.qdrant_url)
            .await
            .map_err(|_| terminal("knowledge.embeddings.qdrant_unavailable"))?;
        check_embedding_storage(&qdrant, &request)
            .await
            .map_err(|_| terminal("knowledge.embeddings.storage_profile_unavailable"))?;
        let instance = checked.instance.as_str();
        if let Some(evidence) = proof
            .verified_produced_input(invocation, &input_port)
            .map_err(|_| denied())?
        {
            let history_writer = self
                .history_writer
                .as_ref()
                .ok_or_else(|| terminal("knowledge.embeddings.history_writer_not_installed"))?;
            let revision = i32::try_from(bound.artifact.schema.revision).map_err(|_| denied())?;
            let saved: bool = sqlx::query_scalar(
                "SELECT pipeline.record_site_architect_produced_input_v1($1,$2,$3,$4,$5,$6,$7,$8,$9)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(instance)
            .bind(input_port.as_str())
            .bind(bound.artifact.schema.id.as_str())
            .bind(revision)
            .bind(source)
            .bind(sqlx::types::Json(evidence))
            .fetch_one(history_writer)
            .await
            .map_err(read_error)?;
            if !saved {
                return Err(denied());
            }
        }
        let mut tx = self.pool.begin().await.map_err(read_error)?;
        let reservation: Reservation = sqlx::query_as(
            "SELECT * FROM pipeline.begin_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(run)
        .bind(instance)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .bind(request.profile.model.id())
        .bind(key.is_some())
        .fetch_one(&mut *tx)
        .await
        .map_err(read_error)?;
        let reused = reservation.state == "reused";
        let origin = reservation.reused_from.clone();
        let budget = match reservation.state.as_str() {
            "prior_unconfirmed" => {
                return Err(terminal("knowledge.embeddings.prior_request_unconfirmed"));
            }
            "transport_unavailable" => {
                return Err(terminal("knowledge.embeddings.transport_unavailable"));
            }
            "reused" if origin.is_some() && reservation.reservation == 0 => None,
            "started" | "confirmed" | "uncertain" if origin.is_none() => {
                Some(reservation.budget(&request).map_err(|_| denied())?)
            }
            _ => return Err(unknown()),
        };
        let token_ceiling = u64::try_from(reservation.token_ceiling).map_err(|_| unknown())?;
        let token_rate = u64::try_from(reservation.token_rate).map_err(|_| unknown())?;
        let reserved_cost = u64::try_from(reservation.reservation).map_err(|_| unknown())?;
        if reservation.state == "started" {
            prepare_embedding_storage(&qdrant, &request)
                .await
                .map_err(|_| terminal("knowledge.embeddings.storage_preparation_unconfirmed"))?;
        }
        tx.commit().await.map_err(read_error)?;
        let (reference, tokens, cost) = match (
            reservation.state.as_str(),
            reservation.send_permit,
            reservation.result_origin,
            reservation.result_hash,
            reservation.tokens,
            reservation.cost,
        ) {
            ("started", Some(nonce), None, None, None, None) if !nonce.is_nil() => {
                let key = key.ok_or_else(unknown)?;
                let budget = budget.as_ref().ok_or_else(unknown)?;
                let metered = execute_admitted_embedding(&request, tenant, key, budget)
                    .await
                    .map_err(|_| unknown())?;
                let stored = persist_embedding_result(
                    &qdrant,
                    &request,
                    &metered.embeddings,
                    &checked.execution_key,
                    tenant,
                )
                .await
                .map_err(|_| unknown())?;
                let reference = EmbeddingReferenceV1::from_result(
                    source,
                    &stored,
                    &checked.execution_key,
                    tenant,
                )
                .map_err(|_| unknown())?;
                let hash = &reference.result_sha256;
                let mut tx = self.pool.begin().await.map_err(read_error)?;
                let saved: String = sqlx::query_scalar(
                    "SELECT pipeline.confirm_knowledge_embedding_v2($1,$2,$3,$4,$5,$6,$7,$8)",
                )
                .bind(run)
                .bind(instance)
                .bind(nonce)
                .bind(&checked.execution_key)
                .bind(hash)
                .bind(i64::try_from(metered.total_tokens).map_err(|_| unknown())?)
                .bind(i64::try_from(metered.cost_usd_micros).map_err(|_| unknown())?)
                .bind(encode_embedding_reference(&reference, tenant).map_err(|_| unknown())?)
                .fetch_one(&mut *tx)
                .await
                .map_err(read_error)?;
                if &saved != hash {
                    return Err(unknown());
                }
                tx.commit().await.map_err(read_error)?;
                (reference, metered.total_tokens, metered.cost_usd_micros)
            }
            ("confirmed" | "reused", None, Some(address), Some(hash), Some(tokens), Some(cost)) => {
                if address != origin.as_deref().unwrap_or(&checked.execution_key) {
                    return Err(unknown());
                }
                let result = read_embedding_result(&qdrant, &request, &address, tenant)
                    .await
                    .map_err(|_| terminal("knowledge.embeddings.stored_result_unavailable"))?;
                let reference =
                    EmbeddingReferenceV1::from_result(source, &result, &address, tenant)
                        .map_err(|_| unknown())?;
                if reference.result_sha256 != hash {
                    return Err(terminal("knowledge.embeddings.stored_result_mismatch"));
                }
                (
                    reference,
                    u64::try_from(tokens).map_err(|_| unknown())?,
                    u64::try_from(cost).map_err(|_| unknown())?,
                )
            }
            _ => return Err(unknown()),
        };
        if tokens == 0
            || tokens > token_ceiling
            || if reused {
                cost != 0 || reserved_cost != 0
            } else {
                u128::from(cost)
                    != (u128::from(tokens) * u128::from(token_rate)).div_ceil(1_000_000)
                    || cost > reserved_cost
            }
        {
            return Err(unknown());
        }
        let bytes = encode_embedding_reference(&reference, tenant).map_err(|_| unknown())?;
        let receipt = encode_embedding_receipt(&EmbeddingReceiptV1 {
            dispatch_execution_key: &checked.execution_key,
            source_content_hash: &owner_content_hash(source),
            result_sha256: &reference.result_sha256,
            result_content_hash: &owner_content_hash(&bytes),
            model: request.profile.model.id(),
            used_tokens: tokens,
            reserved_cost_usd_micros: reserved_cost,
            reused_from_dispatch_key: origin.as_deref(),
            calculated_cost_usd_micros: cost,
        })
        .map_err(|_| unknown())?;
        let port = PortId::from("output");
        let result = OwnerResultV1 {
            dispatch_execution_key: checked.execution_key.clone(),
            outputs: BTreeMap::from([(
                port.clone(),
                AdmittedArtifactV1 {
                    schema: installed.outputs[&port].clone(),
                    scope: checked.scope.clone(),
                    provenance: format!("knowledge.embeddings.compute:{}", checked.execution_key),
                    payload: bytes,
                },
            )]),
            receipt_bytes: receipt,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "embedding result")
            .map_err(|_| unknown())?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| unknown())?;
        Ok(result)
    }
}
