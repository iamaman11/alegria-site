//! Native PostgreSQL owner for the exact admitted planning change set.
use contracts::generated::alegria::temporal::v1::{IaBuildInputPayload, LinkRecommendInputPayload};
use primitives::errors::DomainError;
use sqlx::{types::Json, PgPool};
use uuid::Uuid;

use crate::planning_navigation::persist_global_navigation_from_active_pages_in_tx;
use crate::planning_write::{
    persist_ia_build_output_in_tx, persist_link_recommend_output_in_tx,
    retire_opaque_unpublished_plans_in_tx,
};
use crate::sqlx_error::classify_sqlx;

fn validation_failure(message: impl Into<String>) -> DomainError {
    DomainError::ValidationFailure {
        message: message.into(),
    }
}

fn contract_violation(message: impl Into<String>) -> DomainError {
    DomainError::ContractViolation {
        message: message.into(),
    }
}

/// Read precisely the canonical planning fields, not a legacy runtime JSON
/// cache or a projection. The transaction already holds the SQL write fence.
async fn load_site_plan_snapshot_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &str,
) -> Result<planning_contracts::reconcile::SiteSnapshotV1, DomainError> {
    let snapshot: Json<planning_contracts::reconcile::SiteSnapshotV1> =
        sqlx::query_scalar(
            r#"
            SELECT jsonb_build_object(
                'scope',CASE WHEN s.subject_kind='topic' THEN jsonb_build_object(
                    'market',s.market,'locale',s.locale,
                    'site_key',s.site_key,'topic_key',s.topic_key)
                ELSE jsonb_build_object(
                    'market',s.market,'locale',s.locale,
                    'country_code',s.country_code,'visa_type',s.visa_type,
                    'applicant_profile',s.applicant_profile) END,
                'tree',jsonb_build_object(
                    'keyword_clusters',COALESCE((
                        SELECT jsonb_agg(jsonb_build_object(
                            'cluster_key',k.cluster_key,'scope_signature',k.scope_signature,
                            'seed_keyword',k.seed_keyword,'dominant_intent',k.dominant_intent,
                            'status',k.status,'cluster_version',k.cluster_version,
                            'reason_code',COALESCE(k.reason_payload->>'reason_code',''),
                            'topic_keys',COALESCE(k.reason_payload->'topic_keys','[]'::jsonb),
                            'triple_refs',COALESCE(k.reason_payload->'triple_refs','[]'::jsonb),
                            'graph_confidence',COALESCE(k.reason_payload->'graph_confidence','0'::jsonb),
                            'support_refs',COALESCE(k.reason_payload->'support_refs','[]'::jsonb)
                        ) ORDER BY k.cluster_key) FROM site.keyword_clusters k
                        WHERE k.scope_signature=s.scope_signature),'[]'::jsonb),
                    'page_nodes',COALESCE((
                        SELECT jsonb_agg(jsonb_build_object(
                            'page_node_key',p.page_node_key,'scope_signature',p.scope_signature,
                            'keyword_cluster_key',COALESCE(p.keyword_cluster_key,''),
                            'blueprint_key',COALESCE(p.blueprint_key,''),
                            'page_type_key',p.page_type_key,'dominant_intent',p.dominant_intent,
                            'canonical_slug',p.canonical_slug,'canonical_url_path',p.canonical_url_path,
                            'lifecycle_state',p.lifecycle_state,
                            'parent_page_node_key',COALESCE(p.parent_page_node_key,''),
                            'hierarchy_depth',p.hierarchy_depth,'menu_group',p.menu_group,
                            'breadcrumb_policy',p.breadcrumb_policy,
                            'canonical_url_family',p.canonical_url_family
                        ) ORDER BY p.page_node_key) FROM site.page_nodes p
                        WHERE p.scope_signature=s.scope_signature),'[]'::jsonb),
                    'page_blueprints',COALESCE((
                        SELECT jsonb_agg(jsonb_build_object(
                            'blueprint_key',b.blueprint_key,'page_type_key',b.page_type_key,
                            'dominant_intent',b.dominant_intent,'scope_class',b.scope_class,
                            'blueprint_version',b.blueprint_version,'status',b.status,
                            'required_sections',COALESCE(b.section_plan->'required_sections','[]'::jsonb),
                            'title_pattern',b.title_pattern,
                            'canonical_url_family',COALESCE(b.section_plan->>'canonical_url_family','')
                        ) ORDER BY b.blueprint_key) FROM site.page_blueprints b
                        WHERE EXISTS(SELECT 1 FROM site.page_nodes p
                            WHERE p.scope_signature=s.scope_signature
                              AND p.blueprint_key=b.blueprint_key)),'[]'::jsonb),
                    'cannibalization_conflicts',COALESCE((
                        SELECT jsonb_agg(jsonb_build_object(
                            'conflict_key',c.conflict_key,'scope_signature',c.scope_signature,
                            'page_key_a',c.page_key_a,'page_key_b',c.page_key_b,
                            'conflict_reason',c.conflict_reason,'severity',c.severity,'status',c.status
                        ) ORDER BY c.conflict_key) FROM site.cannibalization_conflicts c
                        WHERE c.scope_signature=s.scope_signature),'[]'::jsonb)),
                'links',jsonb_build_object('links',COALESCE((
                    SELECT jsonb_agg(jsonb_build_object(
                        'key',l.link_recommendation_key,'scope_signature',l.scope_signature,
                        'source_key',l.source_page_key,'target_key',l.target_page_key,
                        'role',l.link_role,'anchor_strategy',l.anchor_strategy,'required',l.required_flag,
                        'score',l.score,'status',l.status,
                        'reason',COALESCE(l.reason_payload->>'reason_code',''),
                        'shared_topics',COALESCE(l.reason_payload->'topic_keys','[]'::jsonb),
                        'graph_confidence',COALESCE(l.reason_payload->'graph_confidence','0'::jsonb)
                    ) ORDER BY l.link_recommendation_key) FROM site.link_recommendations l
                    WHERE l.scope_signature=s.scope_signature),'[]'::jsonb)),
                'published_page_keys',COALESCE((
                    SELECT jsonb_agg(c.page_node_key ORDER BY c.page_node_key)
                    FROM site.cms_pages c JOIN site.page_nodes p USING(page_node_key)
                    WHERE p.scope_signature=s.scope_signature AND c.published_at IS NOT NULL
                ),'[]'::jsonb))
            FROM site.site_scopes s WHERE s.scope_signature=$1
            "#,
        )
        .bind(scope)
        .fetch_one(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
    Ok(snapshot.0)
}

/// Fail closed on identifiers colliding with other scopes or immutable
/// identity columns. Do not silently rewrite another scope's shared blueprint.
async fn check_site_plan_write_identities_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &str,
    changes: &planning_contracts::reconcile::SiteChangesV1,
) -> Result<Vec<String>, DomainError> {
    let denied: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
            SELECT 1 FROM jsonb_array_elements($2::jsonb->'page_nodes') n
            JOIN site.page_nodes p ON p.page_node_key=n->>'page_node_key'
            WHERE p.scope_signature<>$1
        ) OR EXISTS(
            SELECT 1 FROM jsonb_array_elements($2::jsonb->'page_nodes') n
            WHERE COALESCE(n->>'keyword_cluster_key','')<>''
              AND NOT EXISTS(SELECT 1 FROM site.keyword_clusters k
                  WHERE k.cluster_key=n->>'keyword_cluster_key' AND k.scope_signature=$1)
        ) OR EXISTS(
            SELECT 1 FROM jsonb_array_elements($3::jsonb->'links') n
            JOIN site.link_recommendations l ON l.link_recommendation_key=n->>'key'
            WHERE l.scope_signature<>$1 OR l.source_page_key<>n->>'source_key'
              OR l.target_page_key<>n->>'target_key' OR l.link_role<>n->>'role'
              OR l.anchor_strategy<>n->>'anchor_strategy'
        ) OR EXISTS(
            SELECT 1 FROM jsonb_array_elements($2::jsonb->'cannibalization_conflicts') n
            JOIN site.cannibalization_conflicts c ON c.conflict_key=n->>'conflict_key'
            WHERE c.scope_signature<>$1 OR c.page_key_a<>n->>'page_key_a'
              OR c.page_key_b<>n->>'page_key_b'
        ) OR EXISTS(
            SELECT 1 FROM site.cms_pages c WHERE c.page_node_key=ANY($4)
        ) OR EXISTS(
            SELECT 1 FROM jsonb_array_elements($2::jsonb->'page_blueprints') n
            JOIN site.page_blueprints b ON b.blueprint_key=n->>'blueprint_key'
            WHERE EXISTS(SELECT 1 FROM site.page_nodes p
                WHERE p.blueprint_key=b.blueprint_key AND p.scope_signature<>$1)
              AND jsonb_build_object(
                'blueprint_key',b.blueprint_key,'page_type_key',b.page_type_key,
                'dominant_intent',b.dominant_intent,'scope_class',b.scope_class,
                'blueprint_version',b.blueprint_version,'status',b.status,
                'required_sections',COALESCE(b.section_plan->'required_sections','[]'::jsonb),
                'title_pattern',b.title_pattern,
                'canonical_url_family',COALESCE(b.section_plan->>'canonical_url_family','')
              ) IS DISTINCT FROM n
        )
        "#,
    )
    .bind(scope)
    .bind(Json(&changes.tree))
    .bind(Json(&changes.links))
    .bind(&changes.retired_page_keys)
    .fetch_one(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    if denied {
        return Err(validation_failure(
            "planning.site_plan.commit: foreign identity, shared blueprint or CMS retirement denied",
        ));
    }
    let shared: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT blueprint_key FROM site.page_nodes
         WHERE scope_signature<>$1 AND blueprint_key IS NOT NULL",
    )
    .bind(scope)
    .fetch_all(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    Ok(shared)
}

use planning_contracts::SitePlanCommitFailureV1 as Failure;

/// Preserve domain rejection separately from database diagnostics.
#[derive(Debug, thiserror::Error)]
pub enum SitePlanCommitError {
    #[error("{0}")]
    Rejected(#[from] Failure),
    #[error("{0}")]
    Database(#[from] DomainError),
}

impl SitePlanCommitError {
    fn from_sqlx(error: sqlx::Error) -> Self {
        if matches!(&error, sqlx::Error::Database(db) if db.code().as_deref() == Some("AV001")) {
            return Failure::ScopeDenied.into();
        }
        Self::Database(classify_sqlx(error))
    }

    pub fn failure(&self) -> Failure {
        match self {
            Self::Rejected(failure) => *failure,
            Self::Database(_) => Failure::PersistenceUnavailable,
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(self, Self::Database(DomainError::InfraUnavailable { .. }))
    }
}

/// Compatibility facade uses the same canonical transaction.
pub async fn commit_site_plan(
    pool: &PgPool,
    run_id: Uuid,
    instance: &str,
    tenant: &str,
    parent_run: &str,
    parent_bytes: &[u8],
    changes_bytes: &[u8],
) -> Result<planning_contracts::reconcile::SitePlanReceiptV1, DomainError> {
    commit_site_plan_typed(
        pool,
        run_id,
        instance,
        tenant,
        parent_run,
        parent_bytes,
        changes_bytes,
    )
    .await
    .map_err(|error| match error {
        SitePlanCommitError::Rejected(failure) => validation_failure(failure.to_string()),
        SitePlanCommitError::Database(error) => error,
    })
}

/// Exact admitted External input and the original sealed parent Start bytes.
/// The SQL capability binds both to existing tenant/business governance;
/// the future native Activity must obtain them from actual server History.
pub async fn commit_site_plan_typed(
    pool: &PgPool,
    run_id: Uuid,
    instance: &str,
    tenant: &str,
    parent_run: &str,
    parent_bytes: &[u8],
    changes_bytes: &[u8],
) -> Result<planning_contracts::reconcile::SitePlanReceiptV1, SitePlanCommitError> {
    use planning_contracts::operation_owner_schema_json::decode_site_plan_changes;
    use planning_contracts::reconcile::{prepare_site_plan_write, SitePlanReceiptV1};

    let changes = decode_site_plan_changes(changes_bytes)?;
    let scope = changes
        .source
        .current
        .scope
        .normalized()
        .map_err(|_| Failure::InvalidChanges)?;
    let signature = scope.signature().map_err(|_| Failure::InvalidChanges)?;
    let (market, locale) = match &scope {
        planning_contracts::PlanningScopeV1::Visa(value) => (&value.market, &value.locale),
        planning_contracts::PlanningScopeV1::Topic(value) => (&value.market, &value.locale),
    };
    // Reject a forged pure change set before taking database write locks.
    prepare_site_plan_write(&changes, &changes.source.current)?;
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    type StagedReceipt = (
        Uuid,
        String,
        Option<i32>,
        Option<i32>,
        Option<i32>,
        Option<Vec<String>>,
        String,
        String,
    );
    let (receipt_id, changes_sha256, pages, links, retired, diagnostics, source_hash, command_hash): StagedReceipt =
        sqlx::query_as("SELECT * FROM pipeline.prepare_site_plan_commit_v1($1,$2,$3,$4,$5,$6,$7)")
            .bind(run_id)
            .bind(instance)
            .bind(tenant)
            .bind(parent_run)
            .bind(parent_bytes)
            .bind(changes_bytes)
            .bind(&signature)
            .fetch_one(&mut *tx)
            .await
            .map_err(SitePlanCommitError::from_sqlx)?;
    // The independently approved protocol hashes use BLAKE3. Verify both
    // inside this transaction, before either canonical writes or replay.
    if source_hash != operation_protocol::owner_content_hash(changes_bytes)
        || command_hash != operation_protocol::owner_content_hash(b"{}")
    {
        return Err(Failure::ScopeDenied.into());
    }
    if let (Some(pages), Some(links), Some(retired), Some(diagnostics)) =
        (pages, links, retired, diagnostics)
    {
        tx.commit().await.map_err(classify_sqlx)?;
        return Ok(SitePlanReceiptV1 {
            receipt_id: receipt_id.to_string(),
            scope_signature: signature,
            changes_sha256,
            page_count: u32::try_from(pages)
                .map_err(|_| contract_violation("negative page count"))?,
            link_count: u32::try_from(links)
                .map_err(|_| contract_violation("negative link count"))?,
            retired_page_count: u32::try_from(retired)
                .map_err(|_| contract_violation("negative retirement count"))?,
            diagnostic_conflict_keys: diagnostics,
        });
    }
    let current = load_site_plan_snapshot_in_tx(&mut tx, &signature).await?;
    let mut prepared = prepare_site_plan_write(&changes, &current)?;
    // Persist only explicitly desired cluster rows. The current snapshot is
    // authoritative for existing rows; no hidden scope or unapproved data.
    let fields = match &scope {
        planning_contracts::PlanningScopeV1::Visa(value) => {
            crate::planning_projection::KeywordClusterScopeFields {
                market: &value.market,
                locale: &value.locale,
                country_code: Some(&value.country_code),
                visa_type: Some(&value.visa_type),
                applicant_profile: Some(&value.applicant_profile),
            }
        }
        planning_contracts::PlanningScopeV1::Topic(value) => {
            crate::planning_projection::KeywordClusterScopeFields {
                market: &value.market,
                locale: &value.locale,
                country_code: None,
                visa_type: None,
                applicant_profile: None,
            }
        }
    };
    let mut events = Vec::new();
    for cluster in &changes.source.tree.keyword_clusters {
        events.extend(
            crate::planning_projection::persist_keyword_cluster_in_tx(
                &mut tx,
                &run_id.to_string(),
                &fields,
                cluster,
            )
            .await?,
        );
    }
    crate::planning_projection::emit_projection_events_for_run_in_tx(
        &mut tx,
        &run_id.to_string(),
        events,
    )
    .await?;
    let shared = check_site_plan_write_identities_in_tx(&mut tx, &signature, &changes).await?;
    prepared
        .ia
        .page_blueprints
        .retain(|blueprint| !shared.contains(&blueprint.blueprint_key));

    let run = run_id.to_string();
    let input = IaBuildInputPayload {
        run_id: run.clone(),
        // The canonical writer uses run_id only; no fabricated visa wire scope.
        ..Default::default()
    };
    persist_ia_build_output_in_tx(&mut tx, &input, &prepared.ia).await?;
    let link_input = LinkRecommendInputPayload {
        run_id: run.clone(),
        ..Default::default()
    };
    persist_link_recommend_output_in_tx(&mut tx, &link_input, &prepared.links).await?;
    let page_keys = prepared
        .ia
        .page_nodes
        .iter()
        .map(|page| page.page_node_key.clone())
        .collect::<Vec<_>>();
    retire_opaque_unpublished_plans_in_tx(&mut tx, &run, &signature, &page_keys).await?;
    let retired_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM site.page_nodes
         WHERE scope_signature=$1 AND page_node_key=ANY($2) AND lifecycle_state='deprecated'",
    )
    .bind(&signature)
    .bind(&prepared.retired_page_keys)
    .fetch_one(&mut *tx)
    .await
    .map_err(classify_sqlx)?;
    if retired_count as usize != prepared.retired_page_keys.len() {
        return Err(contract_violation("site plan retirement result mismatch").into());
    }
    // The existing market/locale-wide navigation owner runs in this same
    // transaction only after the SQL capability has checked its whole scope.
    persist_global_navigation_from_active_pages_in_tx(&mut tx, market, locale).await?;
    let pages = i32::try_from(prepared.ia.page_nodes.len())
        .map_err(|_| contract_violation("site plan page count overflow"))?;
    let links = i32::try_from(prepared.links.link_recommendations.len())
        .map_err(|_| contract_violation("site plan link count overflow"))?;
    let retired = i32::try_from(retired_count)
        .map_err(|_| contract_violation("site plan retirement count overflow"))?;
    let finalized: bool =
        sqlx::query_scalar("SELECT pipeline.finish_site_plan_commit_v1($1,$2,$3,$4,$5,$6)")
            .bind(receipt_id)
            .bind(changes_bytes)
            .bind(pages)
            .bind(links)
            .bind(retired)
            .bind(&prepared.diagnostic_conflict_keys)
            .fetch_one(&mut *tx)
            .await
            .map_err(classify_sqlx)?;
    if !finalized {
        return Err(contract_violation("site plan receipt not finalized").into());
    }
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(SitePlanReceiptV1 {
        receipt_id: receipt_id.to_string(),
        scope_signature: signature,
        changes_sha256,
        page_count: pages as u32,
        link_count: links as u32,
        retired_page_count: retired as u32,
        diagnostic_conflict_keys: prepared.diagnostic_conflict_keys,
    })
}
