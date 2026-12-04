use std::collections::{BTreeMap, BTreeSet, HashMap};

use contracts::generated::alegria::sync::v1::{QdrantUpsertCommand, SeoGraphProjectionPayload};
use contracts::generated::alegria::temporal::v1::{
    ContentContractValidateInputPayload, ContentContractValidateOutputPayload,
    DraftAssembleOutputPayload, DraftNormalizeInputPayload, DraftNormalizeOutputPayload,
    DraftQaInputPayload, DraftQaOutputPayload, IaBuildInputPayload, IaBuildOutputPayload,
    LinkRecommendInputPayload, LinkRecommendOutputPayload, OpportunityBuildInputPayload,
    OpportunityBuildOutputPayload, SeoScopePayload, SeoSiteBuildInputPayload,
    SeoVerifiedFactSupportState, SerpIngestInputPayload, SerpIngestOutputPayload,
    SerpNormalizeInputPayload, SerpNormalizeOutputPayload,
};
use primitives::errors::DomainError;
use primitives::qdrant_point_id::qdrant_point_id_v1;
use prost::Message;
use runtime_models::{
    ContentGap, GraphPlanningContext, GraphPlanningCoverageSignal, GraphPlanningTopicSignal,
    GraphPlanningTripleSignal, KeywordCluster, LinkRecommendation, PageNode,
};
use seo_domain::rebuild::{RebuildDetectRequest, RebuildDetectResult, RebuildVerdict};
use seo_domain::{applicability, identity, rebuild};
use seo_ports::SectionTemplate;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sqlx::{types::Json, PgPool, Row};
use uuid::Uuid;

use super::proto_runtime_payload_store::{
    classify_sqlx, contract_violation, encode_runtime_payload, validation_failure,
    RuntimeProtoPayload,
};
use super::sqlx_outbox_adapter::{OutboxEnvelope, VERIFIED_RULE_UNCERTAIN_MARKER};
use super::sqlx_runtime_outbox_adapter::{outbox_emit_many, outbox_emit_many_in_tx};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectionBacklogCounts {
    pub pending_events: i64,
    pub failed_events: i64,
    /// Subset of failures fenced before an external verified-rule Qdrant RPC.
    /// These rows may become `done` on the worker's successful acknowledgement;
    /// no observer may automatically requeue or clear an uncertain row.
    pub uncertain_events: i64,
}

pub async fn projection_backlog_counts(
    pool: &PgPool,
    run_id: &str,
    target_system: &str,
) -> Result<ProjectionBacklogCounts, DomainError> {
    let row = sqlx::query(
        r#"
        SELECT
          -- Processing leases are still outstanding, not materialized points.
          COUNT(*) FILTER (WHERE status IN ('pending', 'processing')) AS pending_events,
          COUNT(*) FILTER (WHERE status = 'failed') AS failed_events,
          COUNT(*) FILTER (
            WHERE status = 'failed'
              AND target_system = 'qdrant'
              AND aggregate_type = 'rule_instance'
              AND last_error = $3
          ) AS uncertain_events
        FROM system.sync_outbox
        WHERE run_id = $1
          AND target_system = $2
        "#,
    )
    .bind(run_id)
    .bind(target_system)
    .bind(VERIFIED_RULE_UNCERTAIN_MARKER)
    .fetch_one(pool)
    .await
    .map_err(classify_sqlx)?;

    Ok(ProjectionBacklogCounts {
        pending_events: row.get("pending_events"),
        failed_events: row.get("failed_events"),
        uncertain_events: row.get("uncertain_events"),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeoPreflightStoreCounts {
    pub context_count: i64,
    pub page_type_count: i64,
    pub page_node_count: i64,
    pub navigation_item_count: i64,
    pub verified_rule_count: i64,
    pub pending_rule_count: i64,
    pub qdrant_point_count: i64,
}

pub async fn load_seo_preflight_store_counts(
    pool: &PgPool,
    context_key: &str,
) -> Result<SeoPreflightStoreCounts, DomainError> {
    let context_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM kb.visa_contexts WHERE context_key = $1 AND status = 'active'",
    )
    .bind(context_key)
    .fetch_one(pool)
    .await
    .map_err(classify_sqlx)?;
    let page_type_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM site.registry_page_types WHERE status = 'active'",
    )
    .fetch_one(pool)
    .await
    .map_err(classify_sqlx)?;
    let page_node_count: i64 = sqlx::query_scalar("SELECT count(*)::bigint FROM site.page_nodes")
        .fetch_one(pool)
        .await
        .map_err(classify_sqlx)?;
    let navigation_item_count: i64 =
        sqlx::query_scalar("SELECT count(*)::bigint FROM site.navigation_items")
            .fetch_one(pool)
            .await
            .map_err(classify_sqlx)?;
    let verified_rule_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM verified.rule_instances WHERE context_key = $1 AND status = 'verified'",
    )
    .bind(context_key)
    .fetch_one(pool)
    .await
    .map_err(classify_sqlx)?;
    let pending_rule_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM verified.rule_instances WHERE context_key = $1 AND status = 'pending'",
    )
    .bind(context_key)
    .fetch_one(pool)
    .await
    .map_err(classify_sqlx)?;
    let qdrant_point_count: i64 =
        sqlx::query_scalar("SELECT count(*)::bigint FROM kb.qdrant_points")
            .fetch_one(pool)
            .await
            .map_err(classify_sqlx)?;

    Ok(SeoPreflightStoreCounts {
        context_count,
        page_type_count,
        page_node_count,
        navigation_item_count,
        verified_rule_count,
        pending_rule_count,
        qdrant_point_count,
    })
}

pub async fn upsert_qdrant_rule_point_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    point_id: &str,
    rule_instance_id: &str,
    collection_name: &str,
    embedding_model: &str,
    embedding_version: &str,
) -> Result<(), DomainError> {
    sqlx::query(
        "INSERT INTO kb.qdrant_points
             (point_id, entity_type, entity_key, collection_name, embedding_model, embedding_version)
         VALUES ($1, 'rule_instance', $2, $3, $4, $5)
         ON CONFLICT (entity_type, entity_key, collection_name) DO UPDATE
         SET point_id = EXCLUDED.point_id,
             embedding_model = EXCLUDED.embedding_model,
             embedding_version = EXCLUDED.embedding_version,
             updated_at = now()",
    )
    .bind(point_id)
    .bind(rule_instance_id)
    .bind(collection_name)
    .bind(embedding_model)
    .bind(embedding_version)
    .execute(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    Ok(())
}

// Existing callers retain the same API; the implementation belongs to PG.
pub use postgres_store::verified_truth_write::{
    demote_verified_rule_instance, demote_verified_rule_instance_in_tx,
    lock_truth_context_in_tx, lock_truth_rule_projections_in_tx, reject_stale_truth_run_in_tx,
    upsert_extracted_rule_candidate_from_adjudication,
    upsert_extracted_rule_candidate_from_adjudication_in_tx, upsert_verified_rule_instance,
    upsert_verified_rule_instance_in_tx, VerifiedRuleInstanceWrite, VerifiedTruthCandidateWrite,
};
