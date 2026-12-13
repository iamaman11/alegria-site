//! Canonical immutable raw page/section insertion. The caller owns the
//! transaction, acquisition authority, tenant-scoped credential and receipt.
//! This adapter never fetches a URL, trusts a source, or commits on its own.
use primitives::errors::DomainError;
use primitives::hash::content_hash_v1;
use serde::Serialize;
use sqlx::{types::Json, Postgres, Transaction};

use crate::sqlx_error::classify_sqlx;

pub struct RawSectionWrite<'a> {
    pub heading_path: &'a str,
    pub heading_level: usize,
    pub section_order: usize,
    pub section_type: &'a str,
    pub content_md: &'a str,
    pub content_hash: &'a str,
}

/// Acquisition time is separate from transaction time. An archived page
/// must retain its observed timestamp when registered days or years later.
#[derive(Debug, Clone, Copy)]
pub enum RawSnapshotTime<'a> {
    ObservedNow,
    CapturedUtc(&'a str),
    CapturedUnixMillis(u64),
}

/// The original PDF remains in the immutable capture archive. The owner
/// must verify its receipt and archive before supplying this reference.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct RawPdfArchiveRef<'a> {
    pub snapshot_key: &'a str,
    pub evidence_key: &'a str,
    pub content_hash: &'a str,
    pub body_bytes: u32,
}

#[derive(Debug, Clone, Copy)]
pub enum RawSnapshotBody<'a> {
    Html(&'a str),
    Pdf(RawPdfArchiveRef<'a>),
}

#[derive(Serialize)]
#[serde(untagged)]
enum StoredContent<'a, C> {
    Html(&'a C),
    Pdf {
        extraction: &'a C,
        archive: RawPdfArchiveRef<'a>,
    },
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl RawPdfArchiveRef<'_> {
    fn valid(self) -> bool {
        let Some((directory, filename)) = self.snapshot_key.rsplit_once('/') else {
            return false;
        };
        let Some(tenant_hash) = directory.strip_prefix("web-page-snapshots-v1/") else {
            return false;
        };
        let Some(evidence) = self
            .evidence_key
            .strip_prefix(directory)
            .and_then(|value| value.strip_prefix('/'))
            .and_then(|value| value.strip_suffix(".evidence.json"))
        else {
            return false;
        };
        digest(tenant_hash)
            && digest(self.content_hash)
            && digest(evidence)
            && filename.strip_suffix(".pdf") == Some(self.content_hash)
            && (1..=2 * 1024 * 1024).contains(&self.body_bytes)
    }
}

/// JSONB storage projections are typed serialization inputs; the database
/// adapter has no arbitrary JSON business interface.
pub struct RawSnapshotWrite<'a, R, O, C> {
    pub source_url: &'a str,
    pub domain: &'a str,
    pub dtype: &'a str,
    pub status_code: i32,
    pub captured_at: RawSnapshotTime<'a>,
    pub content_type: &'a str,
    pub final_url: &'a str,
    pub redirect_chain: &'a [String],
    pub robots_trace: &'a R,
    pub source_observation: &'a O,
    pub title: &'a str,
    pub meta_desc: &'a str,
    pub canonical: &'a str,
    pub word_count: usize,
    pub content: &'a C,
    pub body: RawSnapshotBody<'a>,
    pub sections: &'a [RawSectionWrite<'a>],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSnapshotInserted {
    pub page_id: i64,
    pub section_ids: Vec<i64>,
    pub content_hash: String,
}

fn invalid(message: &'static str) -> DomainError {
    DomainError::ValidationFailure {
        message: message.to_owned(),
    }
}

/// One INSERT path for the existing application and future native owner.
/// Validate all integer ranges and the exact section digest BEFORE the
/// first SQL write. The existing PG ingress triggers derive tenant ownership
/// from the authenticated login; this function cannot set a caller tenant.
pub async fn insert_raw_snapshot_in_tx<R, O, C>(
    tx: &mut Transaction<'_, Postgres>,
    input: &RawSnapshotWrite<'_, R, O, C>,
) -> Result<RawSnapshotInserted, DomainError>
where
    R: Serialize + Sync,
    O: Serialize + Sync,
    C: Serialize + Sync,
{
    let status =
        i16::try_from(input.status_code).map_err(|_| invalid("invalid raw HTTP status"))?;
    let word_count =
        i32::try_from(input.word_count).map_err(|_| invalid("raw word count exceeds i32"))?;
    let (raw_html, body_bytes, content_hash, content) = match input.body {
        RawSnapshotBody::Html(html) => (
            Some(html),
            Some(i32::try_from(html.len()).map_err(|_| invalid("raw HTML exceeds i32"))?),
            content_hash_v1(html),
            StoredContent::Html(input.content),
        ),
        RawSnapshotBody::Pdf(archive) => {
            let mime = input
                .content_type
                .split(';')
                .next()
                .unwrap_or_default()
                .trim();
            if !archive.valid()
                || status != 200
                || !mime.eq_ignore_ascii_case("application/pdf")
                || input.sections.is_empty()
            {
                return Err(invalid("invalid archived PDF snapshot"));
            }
            (
                None,
                None,
                archive.content_hash.to_owned(),
                StoredContent::Pdf {
                    extraction: input.content,
                    archive,
                },
            )
        }
    };
    for section in input.sections {
        if i16::try_from(section.heading_level).is_err()
            || i32::try_from(section.section_order).is_err()
            || content_hash_v1(section.content_md) != section.content_hash
        {
            return Err(invalid("raw section range or content digest differs"));
        }
    }

    let (utc, millis) = match input.captured_at {
        RawSnapshotTime::ObservedNow => (None, None),
        RawSnapshotTime::CapturedUtc(value) if value.ends_with('Z') && value.len() <= 40 => {
            (Some(value), None)
        }
        RawSnapshotTime::CapturedUnixMillis(value) if value > 0 => (
            None,
            Some(i64::try_from(value).map_err(|_| invalid("invalid capture timestamp"))?),
        ),
        _ => return Err(invalid("invalid capture timestamp")),
    };
    let page_id: i64 = sqlx::query_scalar(
        "INSERT INTO raw.pages
         (url, domain, dtype, status_code, content_type, crawled_at, snapshot_at, final_url, redirect_chain, robots_trace,
          source_observation, title, meta_desc, canonical, word_count, content, raw_html, raw_html_bytes,
          content_hash, processed)
         SELECT $1, $2, $3, $4, $5, observed, observed, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, false
         FROM (SELECT coalesce($18::text::timestamptz,
                     to_timestamp($19::bigint::double precision / 1000), now()) AS observed) t
         WHERE isfinite(observed) AND observed <= clock_timestamp()
         RETURNING id",
    )
    .bind(input.source_url)
    .bind(input.domain)
    .bind(input.dtype)
    .bind(status)
    .bind(input.content_type)
    .bind(input.final_url)
    .bind(Json(input.redirect_chain))
    .bind(Json(input.robots_trace))
    .bind(Json(input.source_observation))
    .bind(input.title)
    .bind(input.meta_desc)
    .bind(input.canonical)
    .bind(word_count)
    .bind(Json(content))
    .bind(raw_html)
    .bind(body_bytes)
    .bind(&content_hash)
    .bind(utc)
    .bind(millis)
    .fetch_one(&mut **tx)
    .await
    .map_err(classify_sqlx)?;

    let mut section_ids = Vec::with_capacity(input.sections.len());
    for section in input.sections {
        let section_id = sqlx::query_scalar(
            "INSERT INTO raw.sections
             (page_id, heading_path, heading_level, section_order, section_type, content_md, content_hash)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             RETURNING id",
        )
        .bind(page_id)
        .bind(section.heading_path)
        .bind(section.heading_level as i16)
        .bind(section.section_order as i32)
        .bind(section.section_type)
        .bind(section.content_md)
        .bind(section.content_hash)
        .fetch_one(&mut **tx)
        .await
        .map_err(classify_sqlx)?;
        section_ids.push(section_id);
    }

    Ok(RawSnapshotInserted {
        page_id,
        section_ids,
        content_hash,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_archive_reference_cannot_escape_tenant_or_content_address() {
        let tenant = "a".repeat(64);
        let hash = "b".repeat(64);
        let directory = format!("web-page-snapshots-v1/{tenant}");
        let snapshot = format!("{directory}/{hash}.pdf");
        let evidence = format!("{directory}/{}.evidence.json", "c".repeat(64));
        let valid = RawPdfArchiveRef {
            snapshot_key: &snapshot,
            evidence_key: &evidence,
            content_hash: &hash,
            body_bytes: 4096,
        };
        assert!(valid.valid());
        for invalid in [
            RawPdfArchiveRef {
                snapshot_key: "../original.pdf",
                ..valid
            },
            RawPdfArchiveRef {
                evidence_key: "web-page-snapshots-v1/foreign/evidence.json",
                ..valid
            },
            RawPdfArchiveRef {
                content_hash: &tenant,
                ..valid
            },
            RawPdfArchiveRef {
                body_bytes: 0,
                ..valid
            },
        ] {
            assert!(!invalid.valid());
        }
    }
}
