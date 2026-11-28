use anyhow::{Context, Result};
use sqlx::PgPool;

#[derive(Debug, Clone, Copy, Default)]
pub struct FreshnessSnapshot {
    pub stale_count: i64,
    pub max_lag_hours: f64,
    pub publication_count: i64,
}

impl FreshnessSnapshot {
    pub fn status(self) -> &'static str {
        if self.stale_count > 0 {
            "stale"
        } else if self.publication_count == 0 {
            "no_publications"
        } else {
            "ok"
        }
    }
}

pub async fn load_freshness_snapshot(
    pool: &PgPool,
    threshold_hours: i64,
) -> Result<FreshnessSnapshot> {
    let (stale_count, max_lag_hours, publication_count): (i64, Option<f64>, i64) = sqlx::query_as(
        "WITH publications AS (
             SELECT page.current_status, (
                 SELECT max(event.occurred_at)
                 FROM site.cms_publish_events event
                 WHERE event.page_node_key = page.page_node_key
                   AND event.revision_id = page.current_revision_id
                   AND event.event_type = 'seo_page_published'
             ) AS observed_at
             FROM site.cms_pages page
             WHERE page.current_status IN ('published', 'stale', 'needs_rebuild')
                OR (page.published_at IS NOT NULL AND page.current_status <> 'deprecated')
         ), observations AS (
             SELECT created_at AS observed_at, false AS needs_attention, false AS is_publication
             FROM pipeline.execution_runs
             WHERE status NOT IN ('done', 'failed', 'pending_hitl')
             UNION ALL
             SELECT observed_at, current_status <> 'published', true
             FROM publications
         )
         SELECT count(*) FILTER (WHERE needs_attention OR observed_at IS NULL
                    OR observed_at < now() - ($1::text || ' hours')::interval),
                (EXTRACT(EPOCH FROM (now() - min(observed_at))) / 3600.0)::float8,
                count(*) FILTER (WHERE is_publication)
         FROM observations",
    )
    .bind(threshold_hours.to_string())
    .fetch_one(pool)
    .await
    .context("load execution and CMS publication freshness")?;

    Ok(FreshnessSnapshot {
        stale_count,
        max_lag_hours: max_lag_hours.unwrap_or_default(),
        publication_count,
    })
}
