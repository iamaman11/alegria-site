//! Short PostgreSQL reads against frozen membership. No transaction or cursor
//! remains open while the author reviews a page.
use crate::knowledge_schema_store::FragmentMaterial;
use crate::knowledge_schema_store::{db_error, CatalogRow, KnowledgeSchemaRun};
use serde::Deserialize;
use sqlx::{types::Json, PgPool};
use truth_domain::knowledge_editions::*;
use truth_domain::knowledge_model::{KnowledgeClaimV1, KnowledgeSchemaV1};
use truth_domain::knowledge_operations::{ClaimWithEvidenceV1, KnowledgeClaimSetV1};
use truth_domain::knowledge_review::WindowReport;
use truth_domain::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;
use truth_domain::operations::FactSourceV1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored<T> {
    snapshot: SnapshotRef,
    assessed_at: u64,
    expired: bool,
    rows: Vec<T>,
    review: Option<FrozenReview>,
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
    edition: impl Fn(&T) -> Option<&Edition>,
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
    if page.review.is_some() && operation != "knowledge.verified.search" {
        return Err(Failure::ReceiptInvalid);
    }
    let next = validate_page(w, &page, edition)?;
    Ok((page, next))
}

fn validate_page<T>(
    w: &Window,
    page: &Stored<T>,
    edition: impl Fn(&T) -> Option<&Edition>,
) -> Result<Option<u64>, Failure> {
    let r = &page.snapshot;
    if page.review.is_some() {
        if page.expired
            || !page.rows.is_empty()
            || r.scope != w.scope
            || r.expires_at <= page.assessed_at
            || w.snapshot.as_ref().is_some_and(|s| s != r)
            || w.offset != 0
            || w.limit != 1
            || w.edition.is_none()
        {
            return Err(Failure::ReceiptInvalid);
        }
        return Ok(None);
    }
    let remaining = r
        .count
        .checked_sub(w.offset)
        .ok_or(Failure::ReceiptInvalid)?;
    let expected = if page.expired {
        0
    } else {
        remaining.min(u64::from(w.limit))
    };
    if r.scope != w.scope
        || r.expires_at <= page.assessed_at
        || page.rows.len() as u64 != expected
        || w.snapshot.as_ref().is_some_and(|s| s != r)
        || w.edition
            .as_ref()
            .is_some_and(|requested| page.rows.iter().any(|row| edition(row) != Some(requested)))
    {
        return Err(Failure::ReceiptInvalid);
    }
    Ok((!page.expired && expected < remaining).then_some(w.offset + expected))
}

pub async fn browse_evidence(
    pool: &PgPool,
    q: &SourceEvidenceQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<SourceEvidencePage, Failure> {
    q.validate(run.tenant_id)?;
    let (p, next_offset) =
        page::<SourceRow>(pool, &q.window, &run, "evidence.sources.read", |row| {
            row.edition.as_ref()
        })
        .await?;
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
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrozenReview {
    schema: KnowledgeSchemaV1,
    sources: Vec<CitedSource>,
    claims: Vec<FrozenClaim>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrozenClaim {
    claim: KnowledgeClaimV1,
    revision: u64,
    candidate_revision: u64,
    stale: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CitedSource {
    source: FactSourceV1,
    material: FragmentMaterial,
}

fn source_key(source: &FactSourceV1) -> (&str, &str, &str) {
    (&source.source_key, &source.snapshot_ref, &source.section_id)
}

impl FrozenReview {
    fn evaluate(
        self,
        q: &ScopedKnowledgeQuery,
        reference: &SnapshotRef,
        tenant: &str,
    ) -> Result<WindowReport, Failure> {
        let request = q.review.as_ref().ok_or(Failure::ReceiptInvalid)?;
        let edition = q.window.edition.as_ref().ok_or(Failure::ReceiptInvalid)?;
        if self.claims.len() as u64 != reference.count
            || reference.count > truth_domain::knowledge_review::MAX_CONFLICT_ROWS as u64
            || self.schema.scope != q.window.scope
            || self.sources.len() > self.claims.len()
        {
            return Err(Failure::ReceiptInvalid);
        }
        let mut sections = std::collections::BTreeMap::new();
        for row in &self.sources {
            let section = row
                .material
                .resolve(&q.window.scope, &row.source, tenant)?
                .ok_or(Failure::ReceiptInvalid)?;
            if sections.insert(source_key(&row.source), section).is_some() {
                return Err(Failure::ReceiptInvalid);
            }
        }
        let mut claims = Vec::with_capacity(self.claims.len());
        let mut stale_count = 0;
        // A shared large section may appear in many claims. Bound the
        // expanded working set as well as the deduplicated SQL material.
        let mut bytes = 0usize;
        for row in self.claims {
            let claim = row.claim;
            if claim.scope != q.window.scope
                || row.revision == 0
                || row.candidate_revision == 0
                || claim.schema_key != request.schema_key
                || claim.schema_revision != request.schema_revision
            {
                return Err(Failure::ReceiptInvalid);
            }
            stale_count += u32::from(row.stale);
            let section = sections
                .get(&source_key(&claim.evidence.source))
                .ok_or(Failure::ReceiptInvalid)?;
            bytes += section.text.len();
            if bytes > 16 * 1024 * 1024 {
                return Err(Failure::InvalidInput);
            }
            let section = section.clone();
            claims.push(ClaimWithEvidenceV1 { claim, section });
        }
        request.evaluate_window(
            reference,
            edition,
            KnowledgeClaimSetV1 {
                schema: self.schema,
                claims,
            },
            stale_count,
        )
    }
}

pub async fn browse_knowledge(
    pool: &PgPool,
    q: &ScopedKnowledgeQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<ClaimEvidencePage, Failure> {
    q.validate(run.tenant_id)?;
    let (p, next_offset) =
        page::<ClaimRecord>(pool, &q.window, &run, "knowledge.verified.search", |row| {
            row.edition.as_ref()
        })
        .await?;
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
    if !p.expired && p.review.is_some() != q.review.is_some() {
        return Err(Failure::ReceiptInvalid);
    }
    let review = p
        .review
        .map(|r| r.evaluate(q, &p.snapshot, run.tenant_id))
        .transpose()?;
    Ok(ClaimEvidencePage {
        review,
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
    let (p, next_offset) = page::<ReviewRecord>(
        pool,
        &q.window,
        &run,
        "knowledge.research_questions.query",
        |row| row.edition.as_ref(),
    )
    .await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use truth_domain::knowledge_model::KnowledgeScopeV1;

    fn sample() -> (Window, Stored<Option<Edition>>) {
        let scope = KnowledgeScopeV1 {
            tenant_id: "tenant".into(),
            site_key: "site".into(),
            topic_key: "topic".into(),
        };
        let edition = Some(Edition {
            market: Some("ch".into()),
            language: Some("de".into()),
        });
        let snapshot = SnapshotRef {
            scope: scope.clone(),
            snapshot_id: uuid::Uuid::from_u128(1),
            count: 5,
            sha256: "a".repeat(64),
            expires_at: 86401,
        };
        (
            Window {
                scope,
                edition: edition.clone(),
                snapshot: Some(snapshot.clone()),
                offset: 2,
                limit: 2,
            },
            Stored {
                snapshot,
                assessed_at: 1,
                expired: false,
                rows: vec![edition; 2],
                review: None,
            },
        )
    }

    #[test]
    fn exact_edition_applies_to_every_row() {
        let (mut w, mut page) = sample();
        for other in [
            None,
            Some(Edition {
                market: Some("de".into()),
                language: Some("de".into()),
            }),
            Some(Edition {
                market: Some("ch".into()),
                language: Some("fr".into()),
            }),
            Some(Edition {
                market: Some("ch".into()),
                language: None,
            }),
        ] {
            page.rows[1] = other;
            assert_eq!(
                validate_page(&w, &page, Option::as_ref),
                Err(Failure::ReceiptInvalid)
            );
        }
        w.edition = None;
        assert_eq!(validate_page(&w, &page, Option::as_ref), Ok(Some(4)));
    }

    #[test]
    fn only_final_or_expired_pages_may_be_short() {
        let (mut w, mut page) = sample();
        assert_eq!(validate_page(&w, &page, Option::as_ref), Ok(Some(4)));
        page.rows.pop();
        assert_eq!(
            validate_page(&w, &page, Option::as_ref),
            Err(Failure::ReceiptInvalid)
        );
        w.offset = 4;
        assert_eq!(validate_page(&w, &page, Option::as_ref), Ok(None));
        page.expired = true;
        assert_eq!(
            validate_page(&w, &page, Option::as_ref),
            Err(Failure::ReceiptInvalid)
        );
        page.rows.clear();
        assert_eq!(validate_page(&w, &page, Option::as_ref), Ok(None));
        page.expired = false;
        w.offset = 5;
        assert_eq!(validate_page(&w, &page, Option::as_ref), Ok(None));
        w.offset = 6;
        assert_eq!(
            validate_page(&w, &page, Option::as_ref),
            Err(Failure::ReceiptInvalid)
        );
    }
}
