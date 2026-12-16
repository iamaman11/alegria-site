//! Deterministic raw source preparation. No source authority or SQL writes.
pub use source_html::raw_source_registration::*;

pub use source_pdf::registration::{prepare_raw_pdf_registration_v1, PreparedPdfSourceV1};

#[cfg(test)]
mod tests {
    use super::*;
    use primitives::hash::blake3_hex;
    use source_section_contracts::raw_source_registration::{
        RawSourceCaptureV1, RawSourceRegistrationFailureV1 as Failure,
    };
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
            redirect_hops: None,
            document_body_observed: None,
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
        let snapshot = web_fetch_contracts::WebPdfSnapshotV1 {
            tenant_id: tenant.into(),
            snapshot_key: snapshot_key.clone(),
            evidence_key: evidence_key.clone(),
            source_url: url.into(),
            final_url: url.into(),
            content_hash: digest.clone(),
            captured_at_utc: "2026-12-13T00:00:00Z".into(),
            body_bytes: bytes.len().try_into().unwrap(),
            robots_evidence_hash: blake3_hex(&serde_json::to_vec(&evidence.robots_by_url).unwrap()),
            redirect_chain_hash: blake3_hex(&serde_json::to_vec(&evidence.visited_urls).unwrap()),
        };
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
