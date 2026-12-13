//! Deterministic preparation of an already authenticated archived HTML page.
//! No fetching, source authority, SQL transaction, or receipt is issued here.
use primitives::hash::content_hash_v1;
use source_section_contracts::{
    raw_source_registration::{RawSourceCaptureV1, RawSourceRegistrationFailureV1 as Failure},
    DocumentSectionTypeV1, DocumentSectionV1, DocumentSectionsV1,
};
use url::Url;

use crate::html_sections::{bounded_raw_sections, extract_meta_typed, extract_sections_typed};

pub const MAX_REGISTERED_HTML_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub struct PreparedRawSourceV1 {
    pub source_url: String,
    pub final_url: String,
    pub domain: String,
    pub title: String,
    pub meta_desc: String,
    pub canonical: String,
    pub word_count: usize,
    pub content_hash: String,
    pub sections: DocumentSectionsV1,
}

pub fn public_https_url(value: &str) -> Result<Url, Failure> {
    let url = Url::parse(value).map_err(|_| Failure::InvalidInput)?;
    if value.len() > 4096
        || value.trim() != value
        || value.chars().any(char::is_control)
        || url.scheme() != "https"
        || url.domain().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return Err(Failure::InvalidInput);
    }
    Ok(url)
}

/// The caller must independently verify the capture receipt, its tenant,
/// exact URLs, body length and archived evidence. Matching a caller-supplied
/// digest alone never establishes provenance. Derive storage metadata and
/// sections with the same parser and segmentation as the legacy writer.
pub fn prepare_raw_source_registration_v1(
    requested: &RawSourceCaptureV1,
    captured_source_url: &str,
    captured_final_url: &str,
    captured_content_hash: &str,
    captured_body_bytes: u32,
    html: &str,
) -> Result<PreparedRawSourceV1, Failure> {
    if !requested.is_well_formed() {
        return Err(Failure::InvalidInput);
    }
    if requested.source_url != captured_source_url
        || requested.content_hash != captured_content_hash
    {
        return Err(Failure::CaptureMismatch);
    }
    let source = public_https_url(captured_source_url)?;
    public_https_url(captured_final_url)?;
    if html.is_empty()
        || html.len() > MAX_REGISTERED_HTML_BYTES
        || html.len() != captured_body_bytes as usize
        || content_hash_v1(html) != captured_content_hash
    {
        return Err(Failure::ContentMismatch);
    }
    let meta = extract_meta_typed(html);
    let sections = bounded_raw_sections(extract_sections_typed(html, captured_source_url))
        .into_iter()
        .map(|section| {
            let section_type = DocumentSectionTypeV1::from_storage_label(&section.section_type)
                .ok_or(Failure::UnsupportedContent)?;
            Ok(DocumentSectionV1 {
                heading_path: section.heading_path,
                heading_level: section.heading_level,
                section_order: section.section_order,
                section_type,
                content_md: section.content_md,
                content_hash: section.content_hash,
            })
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    Ok(PreparedRawSourceV1 {
        source_url: captured_source_url.into(),
        final_url: captured_final_url.into(),
        domain: source.domain().ok_or(Failure::InvalidInput)?.into(),
        title: meta.title,
        meta_desc: meta.meta_desc,
        canonical: meta.canonical,
        word_count: meta.word_count,
        content_hash: captured_content_hash.into(),
        sections: DocumentSectionsV1 { sections },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_preparation_matches_existing_parser_and_rejects_changed_bytes() {
        let html = "<html><title>Fees</title><main><h1>Fees</h1><p>Consular fee is 35 EUR.</p></main></html>";
        let capture = RawSourceCaptureV1 {
            context_key: "context".into(),
            capture_dispatch_key: "a".repeat(64),
            source_url: "https://example.org/fees".into(),
            content_hash: content_hash_v1(html),
        };
        let prepare = |body: &str, source: &str, hash: &str| {
            prepare_raw_source_registration_v1(
                &capture,
                source,
                "https://example.org/fees",
                hash,
                html.len() as u32,
                body,
            )
        };
        let prepared = prepare(html, &capture.source_url, &capture.content_hash).unwrap();
        assert_eq!(prepared.title, "Fees");
        assert_eq!(prepared.domain, "example.org");
        let expected = bounded_raw_sections(extract_sections_typed(html, &capture.source_url));
        assert_eq!(prepared.sections.sections.len(), expected.len());
        assert!(!expected.is_empty());
        for (actual, expected) in prepared.sections.sections.iter().zip(expected) {
            assert_eq!(actual.content_md, expected.content_md);
            assert_eq!(actual.content_hash, expected.content_hash);
        }
        assert!(matches!(
            prepare("substituted", &capture.source_url, &capture.content_hash),
            Err(Failure::ContentMismatch)
        ));
        assert!(matches!(
            prepare(html, "https://example.org/other", &capture.content_hash),
            Err(Failure::CaptureMismatch)
        ));
    }
}
