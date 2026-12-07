//! Canonical transactional navigation projection.
use std::collections::BTreeMap;

use primitives::errors::DomainError;
use sqlx::{PgPool, Row};

use crate::planning_projection::blank_as_none;
use crate::sqlx_error::classify_sqlx;

#[derive(Debug, Clone, Default)]
pub struct GlobalNavigationReport {
    pub navigation_tree_key: String,
    pub scope_count: u64,
    pub page_item_count: u64,
    pub silo_group_count: u64,
}

#[derive(Debug, Clone)]
struct ActivePageForNavigation {
    page_node_key: String,
    scope_signature: String,
    parent_page_node_key: String,
    page_type_key: String,
    canonical_slug: String,
    canonical_url_path: String,
    hierarchy_depth: i32,
    menu_group: String,
}

pub const NAVIGATION_NOTIFY_CHANNEL: &str = "alegria_navigation_changed";

/// Ignore timestamps and write activity: Global Reconcile may replace the
/// same tree many times without changing a single rendered navigation item.
async fn navigation_projection_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    navigation_tree_key: &str,
) -> Result<serde_json::Value, DomainError> {
    sqlx::query_scalar(
        r#"
        SELECT COALESCE(jsonb_agg(jsonb_build_array(
            i.page_node_key, i.parent_item_key, i.silo_group_key,
            i.label, i.url_path, i.hierarchy_depth, i.sort_order, i.status,
            COALESCE(g.sort_order, 1000), COALESCE(g.status, '')
        ) ORDER BY i.navigation_item_key), '[]'::jsonb)
        FROM site.navigation_items i
        LEFT JOIN site.silo_groups g ON g.silo_group_key = i.silo_group_key
        WHERE i.navigation_tree_key = $1
        "#,
    )
    .bind(navigation_tree_key)
    .fetch_one(&mut **tx)
    .await
    .map_err(classify_sqlx)
}

/// The scope tuple is authoritative even when a planned page has no keyword
/// cluster. Do not infer an unknown page's market from the current caller.
/// This metadata is also consumed by CMS and Temporal rebuild dispatch.
pub async fn upsert_site_scope_identity_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_signature: &str,
    market: &str,
    locale: &str,
    country_code: &str,
    visa_type: &str,
    applicant_profile: &str,
) -> Result<(), DomainError> {
    if scope_signature.trim().is_empty() || market.trim().is_empty() || locale.trim().is_empty() {
        return Err(DomainError::ContractViolation {
            message: "global navigation requires authoritative scope signature, market and locale"
                .to_string(),
        });
    }
    sqlx::query(
        r#"
        INSERT INTO site.site_scopes
            (scope_signature, market, locale, country_code, visa_type, applicant_profile,
             page_count, status, last_reconciled_at)
        VALUES ($1, $2, $3, $4, $5, $6, 0, 'active', now())
        ON CONFLICT (scope_signature) DO UPDATE
        SET market = EXCLUDED.market, locale = EXCLUDED.locale,
            country_code = EXCLUDED.country_code, visa_type = EXCLUDED.visa_type,
            applicant_profile = EXCLUDED.applicant_profile,
            updated_at = now()
        "#,
    )
    .bind(scope_signature)
    .bind(market)
    .bind(locale)
    .bind(blank_as_none(country_code))
    .bind(blank_as_none(visa_type))
    .bind(blank_as_none(applicant_profile))
    .execute(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    Ok(())
}

pub async fn persist_scope_navigation_from_active_pages(
    pool: &PgPool,
    scope_signature: &str,
) -> Result<GlobalNavigationReport, DomainError> {
    let mut tx = pool.begin().await.map_err(classify_sqlx)?;
    let report = persist_scope_navigation_from_active_pages_in_tx(&mut tx, scope_signature).await?;
    tx.commit().await.map_err(classify_sqlx)?;
    Ok(report)
}

/// Compose navigation with the surrounding Global Reconcile transaction.
/// Its page snapshot sees IA, Link and retirement changes in that same tx.
pub async fn persist_scope_navigation_from_active_pages_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_signature: &str,
) -> Result<GlobalNavigationReport, DomainError> {
    if scope_signature.trim().is_empty() {
        return Err(DomainError::ValidationFailure {
            message: "missing navigation scope".into(),
        });
    }
    let navigation_tree_key = format!("navigation_scope:{scope_signature}");
    // Serialize the same exact tree that Publishing locks. Scope metadata
    // comes from the authoritative row, never ambient caller defaults.
    let locked = sqlx::query(
        r#"
        INSERT INTO site.navigation_trees
            (navigation_tree_key,scope_signature,market,locale,tree_version,policy_version,status,generated_at)
        SELECT $1,s.scope_signature,s.market,s.locale,1,'navigation_policy@1','active',now()
        FROM site.site_scopes s WHERE s.scope_signature=$2
        ON CONFLICT (navigation_tree_key) DO UPDATE
        SET status='active',generated_at=now(),updated_at=now()
        WHERE navigation_trees.scope_signature=EXCLUDED.scope_signature
          AND navigation_trees.market=EXCLUDED.market AND navigation_trees.locale=EXCLUDED.locale
        "#,
    )
    .bind(&navigation_tree_key)
    .bind(scope_signature)
    .execute(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    if locked.rows_affected() != 1 {
        return Err(DomainError::ContractViolation {
            message: "navigation scope missing or identity changed".into(),
        });
    }
    let previous_navigation = navigation_projection_in_tx(tx, &navigation_tree_key).await?;
    let rows = sqlx::query(
        r#"
        SELECT
            p.page_node_key,
            p.scope_signature,
            COALESCE(p.parent_page_node_key, '') AS parent_page_node_key,
            p.page_type_key,
            p.canonical_slug,
            p.canonical_url_path,
            p.hierarchy_depth,
            p.menu_group
        FROM site.page_nodes p
        JOIN site.site_scopes s ON s.scope_signature = p.scope_signature
        WHERE p.lifecycle_state NOT IN ('blocked', 'deprecated')
          AND s.scope_signature = $1
        ORDER BY p.scope_signature, p.hierarchy_depth, p.canonical_url_path, p.page_node_key
        "#,
    )
    .bind(scope_signature)
    .fetch_all(&mut **tx)
    .await
    .map_err(classify_sqlx)?;
    let pages = rows
        .into_iter()
        .map(|row| ActivePageForNavigation {
            page_node_key: row.get("page_node_key"),
            scope_signature: row.get("scope_signature"),
            parent_page_node_key: row.get("parent_page_node_key"),
            page_type_key: row.get("page_type_key"),
            canonical_slug: row.get("canonical_slug"),
            canonical_url_path: row.get("canonical_url_path"),
            hierarchy_depth: row.get("hierarchy_depth"),
            menu_group: row.get("menu_group"),
        })
        .collect::<Vec<_>>();
    // A foreign parent is a corrupt subject edge, not an implicit root.
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM site.page_nodes p JOIN site.page_nodes parent
         ON parent.page_node_key=p.parent_page_node_key
         WHERE p.scope_signature=$1 AND p.lifecycle_state NOT IN ('blocked','deprecated')
           AND parent.scope_signature IS DISTINCT FROM p.scope_signature)",
    )
    .bind(scope_signature)
    .fetch_one(&mut **tx)
    .await
    .map_err(classify_sqlx)?
    {
        return Err(DomainError::ContractViolation {
            message: "navigation page has foreign-scope parent".into(),
        });
    }
    // Zero active pages is itself a valid revision. Reconcile an empty tree
    // instead of leaving the previous menu visible after all pages retire.

    let mut scope_page_counts = BTreeMap::<String, i32>::new();
    for page in &pages {
        *scope_page_counts
            .entry(page.scope_signature.clone())
            .or_default() += 1;
    }

    // The snapshot already joins the authoritative scope row. Navigation
    // owns derived counts and status, not its subject/context identity.
    let scope_count = scope_page_counts.len() as u64;
    for (signature, count) in &scope_page_counts {
        let updated = sqlx::query(
            r#"
            UPDATE site.site_scopes
            SET page_count=$2,status='active',last_reconciled_at=now(),updated_at=now()
            WHERE scope_signature=$1
            "#,
        )
        .bind(signature)
        .bind(count)
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
        if updated.rows_affected() != 1 {
            return Err(DomainError::ContractViolation {
                message: "navigation scope disappeared during reconciliation".into(),
            });
        }
    }
    let active_scope_keys = scope_page_counts.keys().cloned().collect::<Vec<_>>();
    sqlx::query(
        r#"
        UPDATE site.site_scopes
        SET page_count = 0, status = 'deprecated',
            last_reconciled_at = now(), updated_at = now()
        WHERE scope_signature = $1
          AND NOT (scope_signature = ANY($2))
          AND (status <> 'deprecated' OR page_count <> 0)
        "#,
    )
    .bind(scope_signature)
    .bind(&active_scope_keys)
    .execute(&mut **tx)
    .await
    .map_err(classify_sqlx)?;

    let previous_groups = sqlx::query(
        "DELETE FROM site.navigation_items WHERE navigation_tree_key = $1 RETURNING silo_group_key",
    )
    .bind(&navigation_tree_key)
    .fetch_all(&mut **tx)
    .await
    .map_err(classify_sqlx)?
    .into_iter()
    .filter_map(|row| row.get::<Option<String>, _>("silo_group_key"))
    .collect::<Vec<_>>();

    let mut silo_group_by_menu = BTreeMap::<String, String>::new();
    for page in &pages {
        let menu_group = if page.menu_group.trim().is_empty() {
            "global".to_string()
        } else {
            page.menu_group.clone()
        };
        if silo_group_by_menu.contains_key(&menu_group) {
            continue;
        }
        let proposed_key = planning_domain::identity::seo_artifact_key(
            "silo_group",
            &[scope_signature, &menu_group],
        );
        let silo_group_key: String = sqlx::query_scalar(
            r#"
            INSERT INTO site.silo_groups
                (silo_group_key, scope_signature, group_type, label, canonical_url_path, sort_order, status)
            VALUES ($1, $2, 'directory', $3, '', 1000, 'active')
            ON CONFLICT (scope_signature,group_type,label,canonical_url_path) DO UPDATE
            SET status = 'active', updated_at = now()
            RETURNING silo_group_key
            "#,
        )
        .bind(&proposed_key)
        .bind(scope_signature)
        .bind(planning_domain::navigation::label_from_slug(&menu_group.replace(':', "-")))
        .fetch_one(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
        silo_group_by_menu.insert(menu_group, silo_group_key);
    }

    let page_item_key = pages
        .iter()
        .map(|page| {
            (
                page.page_node_key.clone(),
                planning_domain::identity::seo_artifact_key(
                    "navigation_item",
                    &[&navigation_tree_key, &page.page_node_key],
                ),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut page_item_count = 0u64;
    let mut seen_tree_url_labels = std::collections::BTreeSet::<(String, String)>::new();
    for (idx, page) in pages.iter().enumerate() {
        let label = planning_domain::navigation::label_for_page(
            &page.page_type_key,
            &page.canonical_slug,
            &page.canonical_url_path,
        );
        let tree_url_label = (page.canonical_url_path.clone(), label.clone());
        if !seen_tree_url_labels.insert(tree_url_label) {
            continue;
        }
        let item_key = page_item_key
            .get(&page.page_node_key)
            .cloned()
            .unwrap_or_else(|| {
                planning_domain::identity::seo_artifact_key(
                    "navigation_item",
                    &[&navigation_tree_key, &page.page_node_key],
                )
            });
        let parent_item_key = page_item_key
            .get(&page.parent_page_node_key)
            .map(String::as_str)
            .filter(|value| !value.trim().is_empty());
        let silo_group_key = silo_group_by_menu
            .get(if page.menu_group.trim().is_empty() {
                "global"
            } else {
                page.menu_group.as_str()
            })
            .map(String::as_str);
        sqlx::query(
            r#"
            INSERT INTO site.navigation_items
                (navigation_item_key, navigation_tree_key, parent_item_key, silo_group_key,
                 page_node_key, scope_signature, item_type, label, url_path,
                 hierarchy_depth, sort_order, status)
            VALUES ($1, $2, $3, $4, $5, $6, 'page', $7, $8, $9, $10, 'active')
            ON CONFLICT (navigation_item_key) DO UPDATE
            SET parent_item_key = EXCLUDED.parent_item_key,
                silo_group_key = EXCLUDED.silo_group_key,
                label = EXCLUDED.label,
                url_path = EXCLUDED.url_path,
                hierarchy_depth = EXCLUDED.hierarchy_depth,
                sort_order = EXCLUDED.sort_order,
                status = 'active',
                updated_at = now()
            "#,
        )
        .bind(&item_key)
        .bind(&navigation_tree_key)
        .bind(parent_item_key)
        .bind(silo_group_key)
        .bind(&page.page_node_key)
        .bind(&page.scope_signature)
        .bind(label)
        .bind(&page.canonical_url_path)
        .bind(page.hierarchy_depth)
        .bind(idx as i32)
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
        page_item_count += 1;
    }

    // Retire only this scope's groups after its menu replacement.
    if !previous_groups.is_empty() {
        sqlx::query(
            r#"
            UPDATE site.silo_groups g
            SET status = 'deprecated', updated_at = now()
            WHERE g.silo_group_key = ANY($1) AND g.status = 'active'
              AND g.scope_signature=$2
              AND NOT EXISTS (
                  SELECT 1 FROM site.navigation_items i
                  JOIN site.navigation_trees t ON t.navigation_tree_key = i.navigation_tree_key
                  WHERE i.silo_group_key = g.silo_group_key
                    AND i.status = 'active' AND t.status = 'active'
              )
            "#,
        )
        .bind(&previous_groups)
        .bind(scope_signature)
        .execute(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
    }

    if navigation_projection_in_tx(tx, &navigation_tree_key).await? != previous_navigation {
        // PostgreSQL emits this only on COMMIT. A failed/rolled-back planning
        // transaction cannot trigger an external HTML refresh.
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(NAVIGATION_NOTIFY_CHANNEL)
            .bind(&navigation_tree_key)
            .execute(&mut **tx)
            .await
            .map_err(classify_sqlx)?;
    }

    Ok(GlobalNavigationReport {
        navigation_tree_key,
        scope_count,
        page_item_count,
        silo_group_count: silo_group_by_menu.len() as u64,
    })
}
