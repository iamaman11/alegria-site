//! Native multimodal compute, read and search on the existing vector queue.
use super::*;
use futures::TryStreamExt;
use knowledge_vector_core::budget::MultimodalTariff;
use knowledge_vector_core::embedding_storage::connect_qdrant;
use knowledge_vector_core::multimodal_compute::{
    execute_admitted_multimodal, prepare_multimodal_batch,
};
use knowledge_vector_core::multimodal_storage::{
    check_storage, persist_result, prepare_storage, read_reference, read_result,
    MultimodalCorpusSearch,
};
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use truth_domain::operation_owner_schema_json::{
    decode_multimodal_reference, decode_multimodal_request, decode_multimodal_search_policy,
    encode_multimodal_execution_receipt, encode_multimodal_matches, encode_multimodal_reference,
    encode_multimodal_request, encode_multimodal_set, MultimodalExecutionReceiptV1,
};
use truth_domain::vector_multimodal::{
    ComputeMultimodal, MultimodalReferenceV1, MultimodalSearchInputV1, MultimodalSetV1,
    ReadMultimodal, SearchMultimodal,
};

pub(super) fn compute_contract() -> OperationContract {
    ComputeMultimodal::contract()
}

pub(super) fn is_compute(operation: &OperationRef) -> bool {
    operation == &compute_contract().reference
}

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

#[derive(sqlx::FromRow)]
struct MultimodalReservation {
    state: String,
    send_permit: Option<Uuid>,
    result_manifest: Option<sqlx::types::Json<MultimodalReferenceV1>>,
    result_hash: Option<String>,
    tokens: Option<i64>,
    cost: Option<i64>,
    reservation: i64,
    token_ceiling: i64,
    token_rate: i64,
    text_ceiling: i64,
    image_ceiling: i64,
    video_ceiling: i64,
    pixel_rate: i64,
    reused_from: Option<String>,
}

impl MultimodalReservation {
    fn tariff(&self) -> Result<MultimodalTariff> {
        Ok(MultimodalTariff {
            model: "voyage-multimodal-3.5".into(),
            max_total_tokens: u64::try_from(self.token_ceiling)?,
            max_text_tokens: u64::try_from(self.text_ceiling)?,
            max_image_pixels: u64::try_from(self.image_ceiling)?,
            max_video_pixels: u64::try_from(self.video_ceiling)?,
            usd_micros_per_million_text_tokens: u64::try_from(self.token_rate)?,
            usd_micros_per_billion_pixels: u64::try_from(self.pixel_rate)?,
        })
    }
}

impl VectorActivities {
    pub(super) async fn execute_multimodal_compute(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.multimodal.compute.invalid_request");
        let unknown = || terminal("knowledge.multimodal.compute.outcome_unknown");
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
        let installed = compute_contract();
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
        .map_err(|_| terminal("knowledge.multimodal.compute.history_unverified"))?;
        let source = &bound.artifact.payload;
        let tenant = &checked.scope.tenant_id;
        let request = decode_multimodal_request(source, tenant).map_err(|_| denied())?;
        let canonical = encode_multimodal_request(&request, tenant).map_err(|_| denied())?;
        let identities = request.identities(tenant).map_err(|_| denied())?;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        let instance = checked.instance.as_str();
        let key = self.provider.api_key.as_deref();
        let mut tx = self.pool.begin().await.map_err(read_error)?;
        let admitted: MultimodalReservation = sqlx::query_as(
            "SELECT * FROM pipeline.begin_knowledge_multimodal_v1($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        )
        .bind(run)
        .bind(instance)
        .bind(&invocation.parent.run_id)
        .bind(&execution.run_id)
        .bind(&checked.execution_key)
        .bind(proof.parent_start_bytes())
        .bind(source)
        .bind(&canonical)
        .bind(sqlx::types::Json(&identities))
        .bind(key.is_some())
        .fetch_one(&mut *tx)
        .await
        .map_err(read_error)?;
        match admitted.state.as_str() {
            "prior_unconfirmed" => {
                return Err(terminal("knowledge.multimodal.compute.prior_unconfirmed"));
            }
            "uncertain" => return Err(unknown()),
            "transport_unavailable" => {
                return Err(terminal(
                    "knowledge.multimodal.compute.transport_unavailable",
                ));
            }
            "started" | "confirmed" | "reused" => (),
            _ => return Err(unknown()),
        }
        let tariff = admitted.tariff().map_err(|_| unknown())?;
        let reserved = u64::try_from(admitted.reservation).map_err(|_| unknown())?;
        let reused_from = admitted.reused_from.clone();
        let maximum = tariff.maximum_cost().map_err(|_| unknown())?;
        let qdrant = connect_qdrant(&self.provider.qdrant_url)
            .await
            .map_err(|_| terminal("knowledge.multimodal.compute.qdrant_unavailable"))?;
        let (reference, new_usage, cost) = match (
            admitted.state.as_str(),
            admitted.send_permit,
            admitted.result_manifest,
            admitted.result_hash,
            admitted.tokens,
            admitted.cost,
        ) {
            ("started", Some(nonce), None, None, None, None)
                if !nonce.is_nil() && reused_from.is_none() && reserved == maximum =>
            {
                // SQL authorization precedes local media access. Do not
                // commit a send permit if any input/preflight is missing.
                let root = self.provider.media_root.clone();
                let local_request = request.clone();
                let local_tenant = tenant.clone();
                let prepared = tokio::task::spawn_blocking(move || {
                    prepare_multimodal_batch(root.as_deref(), &local_tenant, &local_request)
                })
                .await
                .map_err(|_| terminal("knowledge.multimodal.compute.media_read_failed"))?
                .map_err(|_| terminal("knowledge.multimodal.compute.media_preparation_denied"))?;
                check_storage(&qdrant).await.map_err(|_| {
                    terminal("knowledge.multimodal.compute.storage_profile_invalid")
                })?;
                prepare_storage(&qdrant)
                    .await
                    .map_err(|_| terminal("knowledge.multimodal.compute.storage_unavailable"))?;
                tx.commit().await.map_err(read_error)?;
                // No provider retry after this durable transition.
                let (vectors, usage, cost) = execute_admitted_multimodal(
                    &prepared,
                    &request,
                    tenant,
                    key.ok_or_else(unknown)?,
                    &tariff,
                    reserved,
                )
                .await
                .map_err(|_| unknown())?;
                let reference = MultimodalReferenceV1::from_result(
                    &request,
                    &checked.execution_key,
                    &vectors,
                    usage,
                    tenant,
                )
                .map_err(|_| unknown())?;
                persist_result(&qdrant, &request, &reference, &vectors, tenant)
                    .await
                    .map_err(|_| unknown())?;
                let mut tx = self.pool.begin().await.map_err(read_error)?;
                let saved: String = sqlx::query_scalar(
                    "SELECT pipeline.confirm_knowledge_multimodal_v1($1,$2,$3,$4,$5,$6)",
                )
                .bind(run)
                .bind(instance)
                .bind(nonce)
                .bind(&checked.execution_key)
                .bind(sqlx::types::Json(&reference))
                .bind(i64::try_from(cost).map_err(|_| unknown())?)
                .fetch_one(&mut *tx)
                .await
                .map_err(read_error)?;
                if saved != reference.result_sha256 {
                    return Err(unknown());
                }
                tx.commit().await.map_err(read_error)?;
                (reference, Some(usage), cost)
            }
            (
                "confirmed" | "reused",
                None,
                Some(manifest),
                Some(hash),
                Some(tokens),
                Some(cost),
            ) => {
                let reference = manifest.0;
                let tokens = u64::try_from(tokens).map_err(|_| unknown())?;
                let cost = u64::try_from(cost).map_err(|_| unknown())?;
                let original_cost = tariff
                    .verify_saved_usage(&request, tenant, reference.usage)
                    .map_err(|_| unknown())?;
                if reference.result_sha256 != hash
                    || reference.origin != reused_from.as_deref().unwrap_or(&checked.execution_key)
                    || if admitted.state == "reused" {
                        reused_from.is_none() || tokens != 0 || reserved != 0 || cost != 0
                    } else {
                        reused_from.is_some()
                            || reserved != maximum
                            || tokens != reference.usage.total_tokens
                            || cost != original_cost
                    }
                {
                    return Err(unknown());
                }
                // Validate physical result before recording a new zero-cost
                // reuse row, and never require media or provider credentials.
                read_result(&qdrant, &request, &reference, tenant)
                    .await
                    .map_err(|_| {
                        terminal("knowledge.multimodal.compute.stored_result_unavailable")
                    })?;
                tx.commit().await.map_err(read_error)?;
                let usage = reused_from.is_none().then_some(reference.usage);
                (reference, usage, cost)
            }
            _ => return Err(unknown()),
        };
        let bytes = encode_multimodal_reference(&reference, tenant).map_err(|_| unknown())?;
        let receipt = encode_multimodal_execution_receipt(&MultimodalExecutionReceiptV1 {
            dispatch_execution_key: &checked.execution_key,
            source_content_hash: &owner_content_hash(source),
            request_sha256: &reference.request_sha256,
            result_sha256: &reference.result_sha256,
            result_content_hash: &owner_content_hash(&bytes),
            origin: &reference.origin,
            new_usage,
            reserved_cost_usd_micros: reserved,
            calculated_cost_usd_micros: cost,
            reused_from_dispatch_key: reused_from.as_deref(),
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
                    provenance: format!("knowledge.multimodal.compute:{}", checked.execution_key),
                    payload: bytes,
                },
            )]),
            receipt_bytes: receipt,
        };
        enforce_json_budget(&result, DAG_MAX_RESULT_BYTES, "multimodal compute result")
            .map_err(|_| unknown())?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| unknown())?;
        Ok(result)
    }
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
            checked.operation.id.as_str(),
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
