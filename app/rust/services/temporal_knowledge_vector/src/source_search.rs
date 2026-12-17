//! Source-vector search uses previously computed vectors, never Voyage AI.
use super::*;
use knowledge_vector_core::source_retrieval::{
    analyze_source_matrix, discover_source_vectors, search_source_text, search_source_vectors,
};
use operation_protocol::{ArtifactBinding, OperationContract, OperationRef};
use truth_domain::operation_owner_schema_json::{
    decode_embedding_reference, decode_source_discovery, decode_source_matrix,
    decode_source_matrix_report, decode_source_search_policy, decode_source_text_search,
    encode_source_matrix_report, encode_source_search_matches, encode_source_similarity_pairs,
};
use truth_domain::source_catalog::SourceSnapshotRefV1;
use truth_domain::source_similarity_pairs::{AnalyzeSourcePairs, SourceSimilarityPairsV2};
use truth_domain::vector_embedding_contract::ComputeEmbeddings;
use truth_domain::vector_similarity::AnalyzeSourceMatrix;
use truth_domain::vector_sources::{
    source_vector_collection, DiscoverSourceVectors, SearchSourceText, SearchSourceVectors,
    SourceVectorSearchV1,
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

pub(super) fn discovery_contract() -> OperationContract {
    DiscoverSourceVectors::contract()
}

pub(super) fn is_discovery(operation: &OperationRef) -> bool {
    operation == &discovery_contract().reference
}

pub(super) fn matrix_contract() -> OperationContract {
    AnalyzeSourceMatrix::contract()
}

pub(super) fn is_matrix(operation: &OperationRef) -> bool {
    operation == &matrix_contract().reference
        || operation == &AnalyzeSourcePairs::contract().reference
}

impl VectorActivities {
    pub(super) async fn execute_standalone_search(
        &self,
        ctx: &ActivityContext,
        invocation: &OwnerInvocationV1,
    ) -> Result<OwnerResultV1, ActivityError> {
        let denied = || terminal("knowledge.source_search.invalid_request");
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
        let discovery = is_discovery(&checked.operation);
        let matrix = is_matrix(&checked.operation);
        let pairs = checked.operation == AnalyzeSourcePairs::contract().reference;
        let installed = if pairs {
            AnalyzeSourcePairs::contract()
        } else if matrix {
            matrix_contract()
        } else if discovery {
            discovery_contract()
        } else {
            text_contract()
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
        .map_err(|_| terminal("knowledge.source_search.history_unverified"))?;
        let tenant = &checked.scope.tenant_id;
        let bytes = &bound.artifact.payload;
        let run = Uuid::parse_str(&checked.scope.run_id).map_err(|_| denied())?;
        let revisions = if matrix || discovery {
            let statement = if matrix {
                decode_source_matrix(bytes, tenant).map_err(|_| denied())?;
                "SELECT pipeline.authorize_source_matrix_v1($1,$2,$3,$4,$5)"
            } else {
                decode_source_discovery(bytes, tenant).map_err(|_| denied())?;
                "SELECT pipeline.authorize_source_discovery_v1($1,$2,$3,$4,$5)"
            };
            sqlx::query(statement)
                .bind(run)
                .bind(&invocation.parent.run_id)
                .bind(proof.parent_start_bytes())
                .bind(bytes)
                .bind(checked.instance.as_str())
                .execute(&self.pool)
                .await
                .map_err(|_| terminal("knowledge.source_search.policy_denied"))?;
            Vec::new()
        } else {
            decode_source_text_search(bytes, tenant).map_err(|_| denied())?;
            sqlx::query_as::<_, (String, String)>(
                "SELECT * FROM pipeline.source_text_scope_v1($1,$2,$3,$4,$5)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(bytes)
            .bind(checked.instance.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(|_| terminal("knowledge.source_search.policy_denied"))?
            .into_iter()
            .map(|(source_key, snapshot_ref)| SourceSnapshotRefV1 {
                source_key,
                snapshot_ref,
            })
            .collect()
        };
        let (collection, bytes, matrix_report) = if matrix {
            let request = decode_source_matrix(bytes, tenant).map_err(|_| denied())?;
            // Only a receipt of this exact admitted dispatch can be read on
            // retry. This is not a fallback to any earlier analysis revision.
            let saved: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT pipeline.load_source_matrix_receipt_v1($1,$2,$3,$4,$5,$6)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(bytes)
            .bind(checked.instance.as_str())
            .bind(&checked.execution_key)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| terminal("knowledge.source_matrix.receipt_read_failed"))?;
            let report = if let Some(saved) = saved {
                decode_source_matrix_report(&saved, &request, tenant)
                    .map_err(|_| terminal("knowledge.source_matrix.receipt_invalid"))?
            } else {
                let qdrant = knowledge_vector_core::source_retrieval::connect_qdrant(
                    &self.provider.qdrant_url,
                )
                .await
                .map_err(|_| terminal("knowledge.source_search.transport_unavailable"))?;
                analyze_source_matrix(&qdrant, &request, tenant)
                    .await
                    .map_err(|_| terminal("knowledge.source_matrix.analysis_failed"))?
            };
            report
                .validate_for(&request, tenant)
                .map_err(|_| terminal("knowledge.source_matrix.result_invalid"))?;
            let saved = encode_source_matrix_report(&report)
                .map_err(|_| terminal("knowledge.source_matrix.result_invalid"))?;
            let payload = if pairs {
                encode_source_similarity_pairs(&SourceSimilarityPairsV2::from_matrix(&report))
                    .map_err(|_| terminal("knowledge.source_matrix.result_invalid"))?
            } else {
                saved.clone()
            };
            (
                source_vector_collection(report.profile),
                payload,
                Some(saved),
            )
        } else {
            let qdrant =
                knowledge_vector_core::source_retrieval::connect_qdrant(&self.provider.qdrant_url)
                    .await
                    .map_err(|_| terminal("knowledge.source_search.transport_unavailable"))?;
            let matches = if discovery {
                let request = decode_source_discovery(bytes, tenant).map_err(|_| denied())?;
                discover_source_vectors(&qdrant, &request, tenant).await
            } else {
                let request = decode_source_text_search(bytes, tenant).map_err(|_| denied())?;
                search_source_text(&qdrant, &request, &revisions, tenant).await
            }
            .map_err(|_| terminal("knowledge.source_search.retrieval_failed"))?;
            matches.validate(tenant).map_err(|_| denied())?;
            (
                source_vector_collection(matches.profile),
                encode_source_search_matches(&matches)
                    .map_err(|_| terminal("knowledge.source_search.result_invalid"))?,
                None,
            )
        };
        let receipt = format!(
            "{}:{}:{}:{}",
            installed.reference.id.as_str(),
            checked.execution_key,
            collection,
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
            .map_err(|_| terminal("knowledge.source_search.result_too_large"))?;
        result
            .verify_integrity(checked, &self.routes)
            .map_err(|_| denied())?;
        if let Some(matrix_report) = matrix_report {
            let saved: bool = sqlx::query_scalar(
                "SELECT pipeline.record_source_matrix_receipt_v1($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(run)
            .bind(&invocation.parent.run_id)
            .bind(proof.parent_start_bytes())
            .bind(&bound.artifact.payload)
            .bind(checked.instance.as_str())
            .bind(&checked.execution_key)
            .bind(matrix_report)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| terminal("knowledge.source_matrix.receipt_write_failed"))?;
            if !saved {
                return Err(terminal("knowledge.source_matrix.receipt_invalid"));
            }
        }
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
        let revisions: Vec<_> = sqlx::query_as::<_, (String, String)>(
            "SELECT * FROM pipeline.source_vector_scope_v1($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(run)
        .bind(&invocation.parent.run_id)
        .bind(proof.parent_start_bytes())
        .bind(checked.instance.as_str())
        .bind(&context)
        .bind(&query.artifact.payload)
        .bind(
            policy.freshness
                == truth_domain::vector_sources::SourceSearchFreshnessV1::IncludeHistorical,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| terminal("knowledge.source_vectors.policy_denied"))?
        .into_iter()
        .map(|(source_key, snapshot_ref)| SourceSnapshotRefV1 {
            source_key,
            snapshot_ref,
        })
        .collect();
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
        let matches = search_source_vectors(&qdrant, &collection, &request, &revisions, tenant)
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
