//! Native standalone rerank: installed admission, one send, durable receipt.
use super::*;
use knowledge_vector_core::rerank::{execute_admitted_rerank, RerankBudget};
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use truth_domain::operation_owner_schema_json::{
    decode_rerank_request, decode_rerank_result, encode_rerank_receipt, encode_rerank_result,
    RerankReceiptV1,
};
use truth_domain::vector_embedding_contract::embedding_result_sha256;
use truth_domain::vector_rerank::{PrepareSourceRerank, RerankDocuments};

pub(super) fn contract() -> OperationContract {
    RerankDocuments::contract()
}

pub(super) fn is_rerank(operation: &OperationRef) -> bool {
    operation == &contract().reference
}

#[derive(sqlx::FromRow)]
struct Reservation {
    state: String,
    send_permit: Option<Uuid>,
    result_bytes: Option<Vec<u8>>,
    result_hash: Option<String>,
    tokens: Option<i64>,
    cost: Option<i64>,
    reservation: i64,
    token_ceiling: i64,
    token_rate: i64,
    reused_from: Option<String>,
}

impl VectorActivities {
    pub(super) async fn execute_rerank(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.rerank.invalid_request");
        let unknown = || terminal("knowledge.rerank.outcome_unknown");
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
        let producer = PrepareSourceRerank::contract().reference;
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
        .map_err(|_| terminal("knowledge.rerank.history_unverified"))?;
        let source = &bound.artifact.payload;
        let tenant = &checked.scope.tenant_id;
        let request = decode_rerank_request(source, tenant).map_err(|_| denied())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        let instance = checked.instance.as_str();
        let source_prepared = if let Some(evidence) = proof
            .verified_produced_input(invocation, &input_port)
            .map_err(|_| denied())?
        {
            let history_writer = self
                .history_writer
                .as_ref()
                .ok_or_else(|| terminal("knowledge.rerank.history_writer_not_installed"))?;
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
            true
        } else {
            false
        };
        let key = self.provider.api_key.as_deref();
        let mut tx = self.pool.begin().await.map_err(read_error)?;
        let reservation: Reservation = sqlx::query_as(
            "SELECT * FROM pipeline.begin_knowledge_rerank_v1($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(run)
        .bind(instance)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .bind(key.is_some())
        .fetch_one(&mut *tx)
        .await
        .map_err(read_error)?;
        let reserved = u64::try_from(reservation.reservation).map_err(|_| unknown())?;
        let ceiling = u64::try_from(reservation.token_ceiling).map_err(|_| unknown())?;
        let rate = u64::try_from(reservation.token_rate).map_err(|_| unknown())?;
        let budget = RerankBudget {
            tariff: ModelTariff {
                model: request.model.id().into(),
                max_tokens_per_request: ceiling,
                usd_micros_per_million_tokens: rate,
            },
            max_cost_usd_micros: reserved,
        };
        if reservation.state == "started" || reservation.state == "confirmed" {
            if budget
                .maximum_cost(&request, tenant)
                .map_err(|_| denied())?
                != reserved
            {
                return Err(denied());
            }
        }
        let origin = reservation.reused_from.clone();
        let reused = reservation.state == "reused";
        tx.commit().await.map_err(read_error)?;
        let (bytes, hash, tokens, cost) = match (
            reservation.state.as_str(),
            reservation.send_permit,
            reservation.result_bytes,
            reservation.result_hash,
            reservation.tokens,
            reservation.cost,
        ) {
            ("started", Some(nonce), None, None, None, None) if !nonce.is_nil() => {
                let metered =
                    execute_admitted_rerank(&request, tenant, key.ok_or_else(unknown)?, &budget)
                        .await
                        .map_err(|_| unknown())?;
                let bytes = encode_rerank_result(&request, &metered.ranking, tenant)
                    .map_err(|_| unknown())?;
                let hash = embedding_result_sha256(&bytes);
                let mut tx = self.pool.begin().await.map_err(read_error)?;
                let saved: String = sqlx::query_scalar(
                    "SELECT pipeline.confirm_knowledge_rerank_v1($1,$2,$3,$4,$5,$6,$7)",
                )
                .bind(run)
                .bind(instance)
                .bind(nonce)
                .bind(&checked.execution_key)
                .bind(&bytes)
                .bind(i64::try_from(metered.total_tokens).map_err(|_| unknown())?)
                .bind(i64::try_from(metered.cost_usd_micros).map_err(|_| unknown())?)
                .fetch_one(&mut *tx)
                .await
                .map_err(read_error)?;
                if saved != hash {
                    return Err(unknown());
                }
                tx.commit().await.map_err(read_error)?;
                (bytes, hash, metered.total_tokens, metered.cost_usd_micros)
            }
            ("confirmed" | "reused", None, Some(bytes), Some(hash), Some(tokens), Some(cost)) => {
                decode_rerank_result(&request, &bytes, tenant).map_err(|_| unknown())?;
                if embedding_result_sha256(&bytes) != hash {
                    return Err(unknown());
                }
                (
                    bytes,
                    hash,
                    u64::try_from(tokens).map_err(|_| unknown())?,
                    u64::try_from(cost).map_err(|_| unknown())?,
                )
            }
            ("transport_unavailable", ..) => {
                return Err(terminal("knowledge.rerank.transport_unavailable"));
            }
            ("prior_unconfirmed", ..) => {
                return Err(terminal("knowledge.rerank.prior_request_unconfirmed"));
            }
            _ => return Err(unknown()),
        };
        if tokens > ceiling
            || if reused {
                origin.is_none() || tokens != 0 || cost != 0 || reserved != 0
            } else {
                origin.is_some()
                    || tokens == 0
                    || u128::from(cost)
                        != (u128::from(tokens) * u128::from(rate)).div_ceil(1_000_000)
                    || cost > reserved
            }
        {
            return Err(unknown());
        }
        let receipt = encode_rerank_receipt(&RerankReceiptV1 {
            source_prepared,
            dispatch_execution_key: &checked.execution_key,
            source_content_hash: &owner_content_hash(source),
            result_sha256: &hash,
            result_content_hash: &owner_content_hash(&bytes),
            model: request.model.id(),
            used_tokens: tokens,
            reserved_cost_usd_micros: reserved,
            calculated_cost_usd_micros: cost,
            reused_from_dispatch_key: origin.as_deref(),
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
                    provenance: format!("knowledge.rerank:{}", checked.execution_key),
                    payload: bytes,
                },
            )]),
            receipt_bytes: receipt,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "rerank result")
            .map_err(|_| unknown())?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| unknown())?;
        Ok(result)
    }
}
