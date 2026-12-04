//! Canonical SQL writes for site hierarchy, links and retirement.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use contracts::generated::alegria::temporal::v1::{
    IaBuildInputPayload, IaBuildOutputPayload, LinkRecommendInputPayload,
    LinkRecommendOutputPayload,
};
use primitives::errors::DomainError;
use serde_json::json;
use sqlx::{types::Json, PgPool, Row};

use crate::planning_projection::{
    blank_as_none, emit_projection_events_for_run_in_tx, graph_reason_payload, non_empty,
    seo_graph_projection_event_with_revision, seo_qdrant_projection_event,
};
use crate::sqlx_error::classify_sqlx;

pub async fn persist_ia_build_output(
    pool: &PgPool,
    input: &IaBuildInputPayload,
    output: &IaBuildOutputPayload,
) -> Result<(), DomainError> {
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    persist_ia_build_output_in_tx(&mut tx, input, output).await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

pub async fn persist_ia_build_output_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    input: &IaBuildInputPayload,
    output: &IaBuildOutputPayload,
) -> Result<(), DomainError> {
    // Publishing locks its canonical page identity before writing CMS state.
    // Lock existing page identities in a deterministic order before checking
    // the public URL, so a concurrent CMS publish cannot race with IA rename.
    let mut existing_page_keys = output
        .page_nodes
        .iter()
        .map(|page| page.page_node_key.clone())
        .collect::<Vec<_>>();
    existing_page_keys.sort();
    existing_page_keys.dedup();
    sqlx::query(
        "SELECT page_node_key FROM site.page_nodes \
         WHERE page_node_key = ANY($1) ORDER BY page_node_key FOR UPDATE",
    )
    .bind(&existing_page_keys)
    .fetch_all(&mut **tx)
    .await
    .map_err(classify_sqlx)?;

    let mut projection_events = Vec::new();
    for blueprint in &output.page_blueprints {
        non_empty(&blueprint.blueprint_key, "blueprint_key")?;
        sqlx::query(
            r#"
            INSERT INTO site.page_blueprints
                (blueprint_key, page_type_key, dominant_intent, scope_class,
                 blueprint_version, title_pattern, section_plan, derivation_version, status)
            VALUES ($1, $2, $3, $4, $5, $6, $7, 'seo_blueprint@1', $8)
            ON CONFLICT (blueprint_key) DO UPDATE
            SET page_type_key      = EXCLUDED.page_type_key,
                dominant_intent    = EXCLUDED.dominant_intent,
                scope_class        = EXCLUDED.scope_class,
                blueprint_version  = EXCLUDED.blueprint_version,
                title_pattern      = EXCLUDED.title_pattern,
                section_plan       = EXCLUDED.section_plan,
                status             = EXCLUDED.status,
                updated_at         = now()
            "#,
        )
        .bind(&blueprint.blueprint_key)
        .bind(&blueprint.page_type_key)
        .bind(&blueprint.dominant_intent)
        .bind(&blueprint.scope_class)
        .bind(blueprint.blueprint_version as i32)
        .bind(&blueprint.title_pattern)
        .bind(Json(json!({
            "required_sections": blueprint.required_sections.clone(),
            "canonical_url_family": blueprint.canonical_url_family.clone(),
        })))
        .bind(&blueprint.status)
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;

        projection_events.push(seo_graph_projection_event_with_revision(
            "page_blueprint",
            &blueprint.blueprint_key,
            "",
            &format!(
                "{}|{}|{}|{}|{:?}|{}|{}",
                blueprint.page_type_key,
                blueprint.dominant_intent,
                blueprint.scope_class,
                blueprint.title_pattern,
                blueprint.required_sections,
                blueprint.blueprint_version,
                blueprint.status
            ),
        ));
        projection_events.push(seo_qdrant_projection_event(
            &input.run_id,
            "seo_page_blueprints",
            "page_blueprint",
            &blueprint.blueprint_key,
            "",
            &format!(
                "{} {} {} {}",
                blueprint.page_type_key,
                blueprint.dominant_intent,
                blueprint.scope_class,
                blueprint.status
            ),
            HashMap::from([
                ("page_type_key".to_string(), blueprint.page_type_key.clone()),
                (
                    "dominant_intent".to_string(),
                    blueprint.dominant_intent.clone(),
                ),
                ("scope_class".to_string(), blueprint.scope_class.clone()),
                ("status".to_string(), blueprint.status.clone()),
                (
                    "blueprint_version".to_string(),
                    blueprint.blueprint_version.to_string(),
                ),
                (
                    "canonical_url_family".to_string(),
                    blueprint.canonical_url_family.clone(),
                ),
            ]),
        ));
    }

    // Published URLs are durable public identities; a new plan must not rename
    // a committed CMS page. Publication itself owns its revision and status.
    for page in &output.page_nodes {
        let published_path: Option<String> = sqlx::query_scalar(
            "SELECT canonical_url_path FROM site.cms_pages WHERE page_node_key=$1 AND published_at IS NOT NULL",
        )
        .bind(&page.page_node_key).fetch_optional(&mut **tx).await.map_err(classify_sqlx)?;
        if published_path
            .as_ref()
            .is_some_and(|path| path != &page.canonical_url_path)
        {
            return Err(DomainError::ValidationFailure {
                message: "IA cannot rename a committed public page".into(),
            });
        }
    }
    for page in &output.page_nodes {
        non_empty(&page.page_node_key, "page_node_key")?;
        sqlx::query(
            r#"
            INSERT INTO site.page_nodes
                (page_node_key, scope_signature, keyword_cluster_key, blueprint_key,
                 page_type_key, dominant_intent, canonical_slug, canonical_url_path,
                 parent_page_node_key, hierarchy_depth, menu_group, breadcrumb_policy,
                 canonical_url_family, lifecycle_state, derivation_version)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                    'seo_page_node@1')
            ON CONFLICT (page_node_key) DO UPDATE
            SET scope_signature     = EXCLUDED.scope_signature,
                keyword_cluster_key = EXCLUDED.keyword_cluster_key,
                blueprint_key       = EXCLUDED.blueprint_key,
                page_type_key       = EXCLUDED.page_type_key,
                dominant_intent     = EXCLUDED.dominant_intent,
                canonical_slug      = EXCLUDED.canonical_slug,
                canonical_url_path  = EXCLUDED.canonical_url_path,
                parent_page_node_key = EXCLUDED.parent_page_node_key,
                hierarchy_depth     = EXCLUDED.hierarchy_depth,
                menu_group          = EXCLUDED.menu_group,
                breadcrumb_policy   = EXCLUDED.breadcrumb_policy,
                canonical_url_family = EXCLUDED.canonical_url_family,
                lifecycle_state     = EXCLUDED.lifecycle_state,
                updated_at          = now()
            "#,
        )
        .bind(&page.page_node_key)
        .bind(&page.scope_signature)
        .bind(blank_as_none(&page.keyword_cluster_key))
        .bind(blank_as_none(&page.blueprint_key))
        .bind(&page.page_type_key)
        .bind(&page.dominant_intent)
        .bind(&page.canonical_slug)
        .bind(&page.canonical_url_path)
        .bind(blank_as_none(&page.parent_page_node_key))
        .bind(page.hierarchy_depth as i32)
        .bind(&page.menu_group)
        .bind(&page.breadcrumb_policy)
        .bind(&page.canonical_url_family)
        .bind(&page.lifecycle_state)
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;

        if !page.blueprint_key.trim().is_empty() {
            sqlx::query(
                r#"
                INSERT INTO monitoring.seo_rebuild_dependencies
                    (rebuild_dependency_key, page_node_key, dependency_type, dependency_ref, reason_package, status)
                VALUES ($1, $2, 'blueprint', $3, $4, 'active')
                ON CONFLICT (page_node_key, dependency_type, dependency_ref) DO UPDATE
                SET reason_package = EXCLUDED.reason_package,
                    status = EXCLUDED.status,
                    updated_at = now()
                "#,
            )
            .bind(planning_domain::identity::seo_artifact_key(
                "rebuild_dependency",
                &[&page.page_node_key, "blueprint", &page.blueprint_key],
            ))
            .bind(&page.page_node_key)
            .bind(&page.blueprint_key)
            .bind(Json(json!({
                "page_type_key": page.page_type_key,
                "dominant_intent": page.dominant_intent,
            })))
            .execute(&mut **tx)
            .await
            .map_err(classify_sqlx)?;
        }
        if !page.keyword_cluster_key.trim().is_empty() {
            sqlx::query(
                r#"
                INSERT INTO monitoring.seo_rebuild_dependencies
                    (rebuild_dependency_key, page_node_key, dependency_type, dependency_ref, reason_package, status)
                VALUES ($1, $2, 'keyword_cluster', $3, $4, 'active')
                ON CONFLICT (page_node_key, dependency_type, dependency_ref) DO UPDATE
                SET reason_package = EXCLUDED.reason_package,
                    status = EXCLUDED.status,
                    updated_at = now()
                "#,
            )
            .bind(planning_domain::identity::seo_artifact_key(
                "rebuild_dependency",
                &[&page.page_node_key, "keyword_cluster", &page.keyword_cluster_key],
            ))
            .bind(&page.page_node_key)
            .bind(&page.keyword_cluster_key)
            .bind(Json(json!({
                "page_type_key": page.page_type_key,
                "dominant_intent": page.dominant_intent,
            })))
            .execute(&mut **tx)
            .await
            .map_err(classify_sqlx)?;

            if let Some(seed_keyword) = sqlx::query_scalar::<_, String>(
                r#"
                SELECT seed_keyword
                FROM site.keyword_clusters
                WHERE cluster_key = $1
                LIMIT 1
                "#,
            )
            .bind(&page.keyword_cluster_key)
            .fetch_optional(&mut **tx)
            .await
            .map_err(classify_sqlx)?
            {
                sqlx::query(
                    r#"
                    INSERT INTO monitoring.seo_rebuild_dependencies
                        (rebuild_dependency_key, page_node_key, dependency_type, dependency_ref, reason_package, status)
                    VALUES ($1, $2, 'serp_query', $3, $4, 'active')
                    ON CONFLICT (page_node_key, dependency_type, dependency_ref) DO UPDATE
                    SET reason_package = EXCLUDED.reason_package,
                        status = EXCLUDED.status,
                        updated_at = now()
                    "#,
                )
                .bind(planning_domain::identity::seo_artifact_key(
                    "rebuild_dependency",
                    &[&page.page_node_key, "serp_query", &seed_keyword],
                ))
                .bind(&page.page_node_key)
                .bind(&seed_keyword)
                .bind(Json(json!({
                    "keyword_cluster_key": page.keyword_cluster_key,
                    "page_type_key": page.page_type_key,
                    "dominant_intent": page.dominant_intent,
                })))
                .execute(&mut **tx)
                .await
                .map_err(classify_sqlx)?;
            }
        }

        let navigation_state_ref = format!(
            "{}|{}|{}",
            page.menu_group, page.breadcrumb_policy, page.canonical_url_family
        );
        sqlx::query(
            r#"
            INSERT INTO monitoring.seo_rebuild_dependencies
                (rebuild_dependency_key, page_node_key, dependency_type, dependency_ref, reason_package, status)
            VALUES ($1, $2, 'navigation_state', $3, $4, 'active')
            ON CONFLICT (page_node_key, dependency_type, dependency_ref) DO UPDATE
            SET reason_package = EXCLUDED.reason_package,
                status = EXCLUDED.status,
                updated_at = now()
            "#,
        )
        .bind(planning_domain::identity::seo_artifact_key(
            "rebuild_dependency",
            &[&page.page_node_key, "navigation_state", &navigation_state_ref],
        ))
        .bind(&page.page_node_key)
        .bind(&navigation_state_ref)
        .bind(Json(json!({
            "menu_group": page.menu_group,
            "breadcrumb_policy": page.breadcrumb_policy,
            "canonical_url_family": page.canonical_url_family,
        })))
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;

        projection_events.push(seo_graph_projection_event_with_revision(
            "page_node",
            &page.page_node_key,
            &page.scope_signature,
            &format!(
                "{}|{}|{}|{}|{}|{}|{}",
                page.canonical_url_path,
                page.canonical_slug,
                page.page_type_key,
                page.dominant_intent,
                page.lifecycle_state,
                page.keyword_cluster_key,
                page.blueprint_key
            ),
        ));
        projection_events.push(seo_qdrant_projection_event(
            &input.run_id,
            "editorial_topics_4",
            "page_node",
            &page.page_node_key,
            &page.scope_signature,
            &format!(
                "{} {} {} {}",
                page.canonical_url_path,
                page.page_type_key,
                page.dominant_intent,
                page.lifecycle_state
            ),
            HashMap::from([
                (
                    "canonical_url_path".to_string(),
                    page.canonical_url_path.clone(),
                ),
                ("page_type_key".to_string(), page.page_type_key.clone()),
                ("dominant_intent".to_string(), page.dominant_intent.clone()),
                ("lifecycle_state".to_string(), page.lifecycle_state.clone()),
                ("menu_group".to_string(), page.menu_group.clone()),
                (
                    "canonical_url_family".to_string(),
                    page.canonical_url_family.clone(),
                ),
            ]),
        ));
    }

    for conflict in &output.cannibalization_conflicts {
        non_empty(&conflict.conflict_key, "conflict_key")?;
        sqlx::query(
            r#"
            INSERT INTO site.cannibalization_conflicts
                (conflict_key, scope_signature, page_key_a, page_key_b,
                 conflict_reason, severity, detector_version, status)
            VALUES ($1, $2, $3, $4, $5, $6, 'seo_cannibalization@1', $7)
            ON CONFLICT (conflict_key) DO UPDATE
            SET conflict_reason = EXCLUDED.conflict_reason,
                severity        = EXCLUDED.severity,
                status          = EXCLUDED.status,
                updated_at      = now()
            "#,
        )
        .bind(&conflict.conflict_key)
        .bind(&conflict.scope_signature)
        .bind(&conflict.page_key_a)
        .bind(&conflict.page_key_b)
        .bind(&conflict.conflict_reason)
        .bind(&conflict.severity)
        .bind(&conflict.status)
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;

        projection_events.push(seo_graph_projection_event_with_revision(
            "cannibalization_conflict",
            &conflict.conflict_key,
            &conflict.scope_signature,
            &format!(
                "{}|{}|{}",
                conflict.conflict_reason, conflict.severity, conflict.status
            ),
        ));
    }

    emit_projection_events_for_run_in_tx(tx, &input.run_id, projection_events).await?;
    Ok(())
}

/// Retire only invalid, unpublished legacy plans within the reconciled scope.
/// Keep their identity for diagnosis; never delete pages, evidence or CMS revisions.
pub async fn retire_opaque_unpublished_plans(
    pool: &PgPool,
    run_id: &str,
    scope: &str,
    current_keys: &[String],
) -> Result<(), DomainError> {
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    retire_opaque_unpublished_plans_in_tx(&mut tx, run_id, scope, current_keys).await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

pub async fn retire_opaque_unpublished_plans_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run_id: &str,
    scope: &str,
    current_keys: &[String],
) -> Result<(), DomainError> {
    if scope.trim().is_empty() || current_keys.is_empty() {
        return Ok(());
    }
    // A failed projection event must not silently hide a retired page.
    let rows = sqlx::query(
        "SELECT page_node_key, canonical_slug, canonical_url_path FROM site.page_nodes p
         WHERE scope_signature=$1 AND NOT(page_node_key=ANY($2))
           AND lifecycle_state IN ('candidate','planned','blocked','stale','needs_rebuild')
           AND NOT EXISTS (SELECT 1 FROM site.cms_pages c WHERE c.page_node_key=p.page_node_key)
         ORDER BY page_node_key",
    )
    .bind(scope)
    .bind(current_keys)
    .fetch_all(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    let mut events = Vec::new();
    for row in rows {
        let key: String = row.get("page_node_key");
        let slug: String = row.get("canonical_slug");
        let path: String = row.get("canonical_url_path");
        if !planning_domain::identity::is_opaque_topic_identifier(&slug)
            && !path
                .split('/')
                .any(planning_domain::identity::is_opaque_topic_identifier)
        {
            continue;
        }
        let result = sqlx::query(
            "UPDATE site.page_nodes p SET lifecycle_state='deprecated', updated_at=now()
             WHERE page_node_key=$1 AND scope_signature=$2
               AND lifecycle_state IN ('candidate','planned','blocked','stale','needs_rebuild')
               AND NOT EXISTS (SELECT 1 FROM site.cms_pages c WHERE c.page_node_key=p.page_node_key)",
        ).bind(&key).bind(scope).execute(&mut **tx).await.map_err(classify_sqlx)?;
        if result.rows_affected() != 0 {
            events.push(seo_graph_projection_event_with_revision(
                "page_node",
                &key,
                scope,
                "deprecated:opaque_legacy_plan",
            ));
        }
    }
    emit_projection_events_for_run_in_tx(tx, run_id, events).await?;
    Ok(())
}

pub async fn persist_link_recommend_output(
    pool: &PgPool,
    input: &LinkRecommendInputPayload,
    output: &LinkRecommendOutputPayload,
) -> Result<(), DomainError> {
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    persist_link_recommend_output_in_tx(&mut tx, input, output).await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(())
}

pub async fn persist_link_recommend_output_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    input: &LinkRecommendInputPayload,
    output: &LinkRecommendOutputPayload,
) -> Result<(), DomainError> {
    // Link rows, required-link rebuild edges and their projection events are
    // one persisted result. A late Outbox failure must roll all of them back.
    let mut projection_events = Vec::new();
    // Several recommendation identities may refer to the same source/target
    // pair. The domain emits a current link before expired historical links;
    // the dependency is pair-scoped, so one live required link must win over
    // any tombstone regardless of output order.
    let mut touched_pairs = BTreeSet::new();
    let mut live_required_pairs = BTreeMap::new();
    for link in &output.link_recommendations {
        non_empty(&link.link_recommendation_key, "link_recommendation_key")?;
        let pair = (link.source_page_key.clone(), link.target_page_key.clone());
        touched_pairs.insert(pair.clone());
        if link.required_flag
            && matches!(link.status.as_str(), "candidate" | "accepted" | "applied")
        {
            live_required_pairs
                .insert(pair, (link.link_role.clone(), link.anchor_strategy.clone()));
        }
        sqlx::query(
            r#"
            INSERT INTO site.link_recommendations
                (link_recommendation_key, scope_signature, source_page_key, target_page_key,
                 link_role, anchor_strategy, required_flag, score, scoring_version, status,
                 reason_payload, reason_version)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8::numeric, 'seo_link_score@1', $9, $10, 'graph_planning@1')
            ON CONFLICT (link_recommendation_key) DO UPDATE
            SET required_flag   = EXCLUDED.required_flag,
                score           = EXCLUDED.score,
                reason_payload  = EXCLUDED.reason_payload,
                reason_version  = EXCLUDED.reason_version,
                status          = EXCLUDED.status,
                updated_at      = now()
            "#,
        )
        .bind(&link.link_recommendation_key)
        .bind(&link.scope_signature)
        .bind(&link.source_page_key)
        .bind(&link.target_page_key)
        .bind(&link.link_role)
        .bind(&link.anchor_strategy)
        .bind(link.required_flag)
        .bind(link.score)
        .bind(&link.status)
        .bind(Json(graph_reason_payload(
            &link.reason_code,
            &link.topic_keys,
            &link.triple_refs,
            &link.support_refs,
            link.graph_confidence,
        )))
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;

        projection_events.push(seo_graph_projection_event_with_revision(
            "link_recommendation",
            &link.link_recommendation_key,
            &link.scope_signature,
            &format!(
                "{}|{}|{}|{}|{}|{}|{}",
                link.source_page_key,
                link.target_page_key,
                link.link_role,
                link.anchor_strategy,
                link.required_flag,
                link.score,
                link.status
            ),
        ));
    }
    // Write exactly one rebuild-dependency decision per source/target pair.
    // Retired/optional-only pairs deprecate existing edges without creating
    // phantom dependencies for links that were never required.
    for (source, target) in touched_pairs {
        if let Some((link_role, anchor_strategy)) =
            live_required_pairs.get(&(source.clone(), target.clone()))
        {
            sqlx::query(
                r#"
                INSERT INTO monitoring.seo_rebuild_dependencies
                    (rebuild_dependency_key, page_node_key, dependency_type, dependency_ref, reason_package, status)
                VALUES ($1, $2, 'required_link', $3, $4, 'active')
                ON CONFLICT (page_node_key, dependency_type, dependency_ref) DO UPDATE
                SET reason_package = EXCLUDED.reason_package,
                    status = EXCLUDED.status,
                    updated_at = now()
                "#,
            )
            .bind(planning_domain::identity::seo_artifact_key(
                "rebuild_dependency",
                &[&source, "required_link", &target],
            ))
            .bind(&source)
            .bind(&target)
            .bind(Json(json!({
                "link_role": link_role,
                "anchor_strategy": anchor_strategy,
            })))
            .execute(&mut **tx)
            .await
            .map_err(classify_sqlx)?;
        } else {
            sqlx::query(
                r#"
                UPDATE monitoring.seo_rebuild_dependencies
                SET status='deprecated', updated_at=now()
                WHERE page_node_key=$1 AND dependency_type='required_link'
                  AND dependency_ref=$2 AND status <> 'deprecated'
                "#,
            )
            .bind(&source)
            .bind(&target)
            .execute(&mut **tx)
            .await
            .map_err(classify_sqlx)?;
        }
    }
    emit_projection_events_for_run_in_tx(tx, &input.run_id, projection_events).await?;
    Ok(())
}
