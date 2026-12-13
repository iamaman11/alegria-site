//! Read a site-scoped original PDF through the existing private media store.
//! This is deterministic preparation, not a catalog registration receipt.
use std::path::Path;

use crate::{parse_original_pdf_v1, PdfParseFailureV1, MAX_ORIGINAL_PDF_BYTES_V1};
use media_asset_contracts::{MediaFailureV1, MediaFormatV1, MediaManifestV1, MediaSiteV1};
use source_section_contracts::DocumentSectionsV1;

#[derive(Debug)]
pub enum MediaPdfPreparationFailureV1 {
    ScopeMismatch,
    UnsupportedFormat,
    Storage(MediaFailureV1),
    Parse(PdfParseFailureV1),
}

#[derive(Debug)]
pub struct PreparedMediaPdfV1 {
    pub site: MediaSiteV1,
    pub original: MediaManifestV1,
    pub sections: DocumentSectionsV1,
}

/// The owner supplies its independently authenticated scope and private
/// root. Neither a caller-selected file path nor a copied binary History
/// artifact is accepted. Verify the precise original before extraction.
pub fn prepare_media_pdf_v1(
    root: &Path,
    expected_site: &MediaSiteV1,
    supplied_site: &MediaSiteV1,
    manifest: &MediaManifestV1,
) -> Result<PreparedMediaPdfV1, MediaPdfPreparationFailureV1> {
    use MediaPdfPreparationFailureV1 as Failure;

    if !expected_site.valid_for(&expected_site.tenant_id) || expected_site != supplied_site {
        return Err(Failure::ScopeMismatch);
    }
    if manifest.inspection.format != MediaFormatV1::Pdf {
        return Err(Failure::UnsupportedFormat);
    }
    let bytes = media_asset_store::read_manifest_bytes(
        root,
        &expected_site.tenant_id,
        &expected_site.context(),
        manifest,
        MAX_ORIGINAL_PDF_BYTES_V1,
    )
    .map_err(Failure::Storage)?;
    let sections =
        parse_original_pdf_v1(&bytes, &manifest.inspection.content_hash).map_err(Failure::Parse)?;
    Ok(PreparedMediaPdfV1 {
        site: expected_site.clone(),
        original: manifest.clone(),
        sections,
    })
}

#[cfg(all(unix, test))]
mod tests {
    use super::*;
    use media_asset_contracts::{media_content_hash, MediaContentV1, MediaSourceV1};
    use std::{fs, os::unix::fs::DirBuilderExt};

    #[test]
    fn exact_materialized_pdf_is_read_once_and_extracted_without_inline_history() {
        let bytes = include_bytes!("../../acquisition/tests/fixtures/two_text_pages.pdf");
        let root = std::env::temp_dir().join(format!(
            "media-pdf-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        let site = MediaSiteV1 {
            tenant_id: "tenant-a".into(),
            site_key: "site-a".into(),
        };
        let source = MediaSourceV1 {
            content_hash: media_content_hash(bytes),
            byte_length: bytes.len() as u64,
            content: MediaContentV1::Inline {
                bytes: bytes.to_vec(),
            },
        };
        let manifest =
            media_asset_store::materialize(&root, &site.tenant_id, &site.context(), &source)
                .unwrap();
        let prepared = prepare_media_pdf_v1(&root, &site, &site, &manifest).unwrap();
        assert_eq!(prepared.original, manifest);
        assert_eq!(prepared.site, site);
        assert_eq!(prepared.sections.sections.len(), 2);
        assert!(prepared.sections.sections[0].content_md.contains("EUR 25"));
        assert!(prepared.sections.sections[1].content_md.contains("15 days"));

        let mut foreign = site.clone();
        foreign.tenant_id = "tenant-b".into();
        assert!(matches!(
            prepare_media_pdf_v1(&root, &site, &foreign, &manifest),
            Err(MediaPdfPreparationFailureV1::ScopeMismatch)
        ));
        foreign = site.clone();
        foreign.site_key = "site-b".into();
        assert!(prepare_media_pdf_v1(&root, &foreign, &foreign, &manifest).is_err());
        let mut forged = manifest.clone();
        forged.storage_key = "../outside.pdf".into();
        assert!(prepare_media_pdf_v1(&root, &site, &site, &forged).is_err());
        forged = manifest.clone();
        forged.inspection.format = MediaFormatV1::Png;
        assert!(matches!(
            prepare_media_pdf_v1(&root, &site, &site, &forged),
            Err(MediaPdfPreparationFailureV1::UnsupportedFormat)
        ));
        let mut changed = bytes.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        fs::write(root.join(&manifest.storage_key), changed).unwrap();
        assert!(prepare_media_pdf_v1(&root, &site, &site, &manifest).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
