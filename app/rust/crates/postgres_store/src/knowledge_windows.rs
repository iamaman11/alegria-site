//! Short PostgreSQL reads against frozen membership. No transaction or cursor
//! remains open while the author reviews a page.
use crate::knowledge_schema_store::{db_error, CatalogRow, KnowledgeSchemaRun};
use serde::Deserialize;
use sqlx::{types::Json, PgPool};
use truth_domain::knowledge_editions::*;
use truth_domain::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored<T> {
    snapshot: SnapshotRef,
    assessed_at: u64,
    expired: bool,
    rows: Vec<T>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceRow {
    edition: Option<Edition>,
    source: CatalogRow,
}

async fn page<T: serde::de::DeserializeOwned + Send + Unpin + 'static>(
    pool: &PgPool,
    w: &Window,
    run: &KnowledgeSchemaRun<'_>,
    operation: &str,
) -> Result<(Stored<T>, Option<u64>), Failure> {
    let Json(page): Json<Stored<T>> =
        sqlx::query_scalar("SELECT pipeline.read_knowledge_window_v2($1,$2,$3,$4,$5,$6)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .bind(operation)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    let r = &page.snapshot;
    let end = w
        .offset
        .checked_add(page.rows.len() as u64)
        .ok_or(Failure::ReceiptInvalid)?;
    if r.scope != w.scope
        || r.expires_at <= page.assessed_at
        || page.rows.len() > w.limit as usize
        || end > r.count
        || (page.rows.is_empty() && end < r.count && !page.expired)
        || (page.expired && !page.rows.is_empty())
        || w.snapshot.as_ref().is_some_and(|s| s != r)
    {
        return Err(Failure::ReceiptInvalid);
    }
    let next = (!page.expired && end < r.count).then_some(end);
    Ok((page, next))
}

pub async fn browse_evidence(
    pool: &PgPool,
    q: &SourceEvidenceQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SourceEvidencePage, Failure> {
    q.validate(run.tenant_id)?;
    let (p, next_offset) =
        page::<SourceRow>(pool, &q.window, &run, "evidence.sources.read").await?;
    let rows = p
        .rows
        .into_iter()
        .map(|r| {
            Ok(EvidenceRecord {
                edition: r.edition,
                source: r
                    .source
                    .summary(&q.window.scope, run.tenant_id, p.assessed_at)?,
            })
        })
        .collect::<Result<_, Failure>>()?;
    Ok(SourceEvidencePage {
        snapshot: p.snapshot,
        expired: p.expired,
        rows,
        next_offset,
    })
}
pub async fn browse_knowledge(
    pool: &PgPool,
    q: &ScopedKnowledgeQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ClaimEvidencePage, Failure> {
    q.validate(run.tenant_id)?;
    let (p, next_offset) =
        page::<ClaimRecord>(pool, &q.window, &run, "knowledge.verified.search").await?;
    for r in &p.rows {
        let c = &r.receipt.commit;
        r.receipt.validate_for(c, &r.receipt.dispatch_key)?;
        if c.scope != q.window.scope
            || r.candidate
                .as_ref()
                .is_some_and(|v| v.claim.scope != c.scope || v.claim.claim_key != c.claim_key)
            || r.decision
                .as_ref()
                .is_some_and(|d| d.scope != c.scope || d.claim_key != c.claim_key)
        {
            return Err(Failure::ReceiptInvalid);
        }
    }
    Ok(ClaimEvidencePage {
        snapshot: p.snapshot,
        expired: p.expired,
        rows: p.rows,
        next_offset,
    })
}
pub async fn browse_questions(
    pool: &PgPool,
    q: &ReviewTaskQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ReviewStatePage, Failure> {
    q.validate(run.tenant_id)?;
    let (p, next_offset) =
        page::<ReviewRecord>(pool, &q.window, &run, "knowledge.research_questions.query").await?;
    for r in &p.rows {
        r.question.validate(run.tenant_id)?;
        if r.question.commit.scope != q.window.scope
            || r.decision
                .as_ref()
                .is_some_and(|d| d.scope != q.window.scope)
        {
            return Err(Failure::ReceiptInvalid);
        }
    }
    Ok(ReviewStatePage {
        snapshot: p.snapshot,
        expired: p.expired,
        rows: p.rows,
        next_offset,
    })
}
