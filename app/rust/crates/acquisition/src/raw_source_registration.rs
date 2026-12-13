//! Deterministic raw source preparation. No source authority or SQL writes.
pub use source_html::raw_source_registration::*;

use source_section_contracts::raw_source_registration::{
    RawSourceCaptureV1, RawSourceRegistrationFailureV1 as Failure,
};
use web_capture_archive::VerifiedArchivedPdfV1;

use crate::pdf_parser::{parse_verified_archived_pdf_v1, PdfParseFailureV1};

/// The registered source keeps the original archive identity separate from
/// the extracted sections. The PG owner must verify the capture receipt,
/// History and tenant before using this preparation.
#[derive(Debug)]
pub struct PreparedPdfSourceV1 {
    pub source: PreparedRawSourceV1,
    pub snapshot_key: String,
    pub evidence_key: String,
    pub body_bytes: u32,
}

pub fn prepare_raw_pdf_registration_v1(
    requested: &RawSourceCaptureV1,
    expected_tenant: &str,
    archived: &VerifiedArchivedPdfV1,
) -> Result<PreparedPdfSourceV1, Failure> {
    let snapshot = archived.snapshot();
    if !requested.is_well_formed() {
        return Err(Failure::InvalidInput);
    }
    if expected_tenant != snapshot.tenant_id
        || requested.source_url != snapshot.source_url
        || requested.content_hash != snapshot.content_hash
    {
        return Err(Failure::CaptureMismatch);
    }
    let source = public_https_url(&snapshot.source_url)?;
    public_https_url(&snapshot.final_url)?;
    let sections = parse_verified_archived_pdf_v1(archived).map_err(|error| match error {
        PdfParseFailureV1::InvalidDigest => Failure::ContentMismatch,
        PdfParseFailureV1::InputTooLarge
        | PdfParseFailureV1::ObjectLimitExceeded
        | PdfParseFailureV1::LoadStreamLimitExceeded
        | PdfParseFailureV1::PageStreamLimitExceeded { .. }
        | PdfParseFailureV1::PageCountOutOfRange
        | PdfParseFailureV1::TextLimitExceeded { .. } => Failure::ResultTooLarge,
        _ => Failure::UnsupportedContent,
    })?;
    let word_count = sections
        .sections
        .iter()
        .map(|section| section.content_md.split_whitespace().count())
        .sum();
    Ok(PreparedPdfSourceV1 {
        source: PreparedRawSourceV1 {
            source_url: snapshot.source_url.clone(),
            final_url: snapshot.final_url.clone(),
            domain: source.domain().ok_or(Failure::InvalidInput)?.into(),
            // No HTML metadata or guessed PDF title.
            title: String::new(),
            meta_desc: String::new(),
            canonical: String::new(),
            word_count,
            content_hash: snapshot.content_hash.clone(),
            sections,
        },
        snapshot_key: snapshot.snapshot_key.clone(),
        evidence_key: snapshot.evidence_key.clone(),
        body_bytes: snapshot.body_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use primitives::hash::blake3_hex;
    use std::collections::BTreeMap;
    use std::fs;
    use web_capture_archive::{
        read_archived_pdf_v1, ReadSourceEvidenceV1, RobotsResponseEvidenceV1, ARCHIVE_DIRECTORY,
    };

    #[test]
    fn archived_pdf_preparation_preserves_original_identity_and_page_sections() {
        let bytes = include_bytes!("../tests/fixtures/two_text_pages.pdf");
        let url = "https://example.org/fees.pdf";
        let tenant = "tenant-a";
        let digest = blake3_hex(bytes);
        let evidence = ReadSourceEvidenceV1 {
            revision: 1,
            status_code: 200,
            content_type: "application/pdf".into(),
            visited_urls: vec![url.into()],
            robots_by_url: BTreeMap::from([(
                url.into(),
                RobotsResponseEvidenceV1 {
                    status_code: 404,
                    body: Vec::new(),
                },
            )]),
        };
        let evidence_bytes = serde_json::to_vec(&evidence).unwrap();
        let directory = format!("{ARCHIVE_DIRECTORY}/{}", blake3_hex(tenant.as_bytes()));
        let snapshot_key = format!("{directory}/{digest}.pdf");
        let evidence_key = format!("{directory}/{}.evidence.json", blake3_hex(&evidence_bytes));
        let root = std::env::temp_dir().join(format!(
            "acquisition-pdf-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(root.join(&directory)).unwrap();
        fs::write(root.join(&snapshot_key), bytes).unwrap();
        fs::write(root.join(&evidence_key), &evidence_bytes).unwrap();
        let snapshot = serde_json::from_value(serde_json::json!({
            "tenant_id": tenant,
            "snapshot_key": snapshot_key,
            "evidence_key": evidence_key,
            "source_url": url,
            "final_url": url,
            "content_hash": digest,
            "captured_at_utc": "2026-12-13T00:00:00Z",
            "body_bytes": bytes.len(),
            "robots_evidence_hash": blake3_hex(&serde_json::to_vec(&evidence.robots_by_url).unwrap()),
            "redirect_chain_hash": blake3_hex(&serde_json::to_vec(&evidence.visited_urls).unwrap()),
        }))
        .unwrap();
        let archive = read_archived_pdf_v1(&root, &snapshot).unwrap();
        let mut locator = RawSourceCaptureV1 {
            context_key: "context".into(),
            capture_dispatch_key: "a".repeat(64),
            source_url: url.into(),
            content_hash: digest.clone(),
        };
        let prepared = prepare_raw_pdf_registration_v1(&locator, tenant, &archive).unwrap();
        assert_eq!(prepared.source.content_hash, digest);
        assert_eq!(prepared.source.sections.sections.len(), 2);
        assert_eq!(
            prepared.source.sections.sections[0].heading_path,
            "PDF page 1"
        );
        assert_eq!(
            prepared.source.sections.sections[1].heading_path,
            "PDF page 2"
        );
        assert_eq!(prepared.body_bytes as usize, bytes.len());
        assert_eq!(prepared.snapshot_key, snapshot_key);
        assert_eq!(prepared.evidence_key, evidence_key);
        assert!(prepared.source.title.is_empty());
        assert!(matches!(
            prepare_raw_pdf_registration_v1(&locator, "foreign", &archive),
            Err(Failure::CaptureMismatch)
        ));
        locator.content_hash = "b".repeat(64);
        assert!(matches!(
            prepare_raw_pdf_registration_v1(&locator, tenant, &archive),
            Err(Failure::CaptureMismatch)
        ));
        fs::remove_dir_all(root).unwrap();
    }
}
