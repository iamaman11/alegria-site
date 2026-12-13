//! Prepare an independently authenticated archived PDF for source registration.
use source_section_contracts::raw_source_registration::{
    RawSourceCaptureV1, RawSourceRegistrationFailureV1 as Failure,
};
use source_html::raw_source_registration::{public_https_url, PreparedRawSourceV1};
use web_capture_archive::VerifiedArchivedPdfV1;

use crate::{parse_verified_archived_pdf_v1, PdfParseFailureV1};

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

