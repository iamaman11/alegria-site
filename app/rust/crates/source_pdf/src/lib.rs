//! Bounded deterministic PDF extraction. No HTTP, SQL or Temporal authority.
use serde::{Deserialize, Serialize};
use source_section_contracts::{
    raw_section_chunks, DocumentSectionTypeV1, DocumentSectionV1, DocumentSectionsV1, PdfSnapshotV1,
};

#[cfg(all(feature = "media", any(unix, windows)))]
pub mod media;
mod regions;
pub mod registration;
pub use regions::PdfTextRegion;

// The immutable input must fit the existing 512 KiB JSON artifact envelope
// even when each byte uses four encoded characters. Larger documents need
// an authenticated artifact-store reader, not an arbitrary caller file path.
pub const MAX_INLINE_PDF_BYTES_V1: usize = 96 * 1024;
pub const MAX_PDF_PAGES_V1: usize = 128;
pub const MAX_PDF_TEXT_BYTES_V1: usize = 128 * 1024;
pub const MAX_PDF_STREAM_BYTES_V1: usize = 256 * 1024;
pub const MAX_PDF_OBJECTS_V1: usize = 4096;
pub const MAX_PDF_TOTAL_PAGE_BYTES_V1: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum PdfParseFailureV1 {
    InputTooLarge,
    InvalidDigest,
    InvalidDocument,
    ObjectLimitExceeded,
    LoadStreamLimitExceeded,
    PageStreamLimitExceeded { page: u32 },
    PageCountOutOfRange,
    UnreadablePage { page: u32 },
    EmptyPage { page: u32 },
    TextLimitExceeded { page: u32 },
}

impl std::fmt::Display for PdfParseFailureV1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PdfParseFailureV1 {}

/// Construct literal bytes and their exact hash; this does not authenticate
/// provenance or authorize the document as evidence.
pub fn pdf_snapshot_v1(bytes: Vec<u8>) -> PdfSnapshotV1 {
    PdfSnapshotV1 {
        content_hash: primitives::hash::blake3_hex(&bytes),
        pdf_bytes: bytes,
    }
}

fn decompression_limit(error: &lopdf::Error) -> bool {
    matches!(
        error,
        lopdf::Error::Decompress(lopdf::DecompressError::MemoryLimitExceeded { .. })
    )
}

/// Pure input preflight: exact immutable bytes and digest, no parser, file,
/// transport, network or independent provenance attestation.
pub fn validate_pdf_snapshot_v1(
    input: &PdfSnapshotV1,
) -> std::result::Result<(), PdfParseFailureV1> {
    if input.pdf_bytes.is_empty() || input.pdf_bytes.len() > MAX_INLINE_PDF_BYTES_V1 {
        return Err(PdfParseFailureV1::InputTooLarge);
    }
    if primitives::hash::blake3_hex(&input.pdf_bytes) != input.content_hash {
        return Err(PdfParseFailureV1::InvalidDigest);
    }
    if !input.pdf_bytes.starts_with(b"%PDF-") {
        return Err(PdfParseFailureV1::InvalidDocument);
    }
    Ok(())
}

/// Strict ACQ-05 core. Produces the same canonical section artifact as HTML
/// extraction, without claiming verified facts or authenticated provenance.
/// No OCR or guessed text. A blank/scanned/unreadable page fails explicitly.
/// The native library bounds load-time object/xref decompression and text
/// extraction; there is no external process or caller-selected file path.
pub fn parse_pdf_sections_v1(
    input: &PdfSnapshotV1,
) -> std::result::Result<DocumentSectionsV1, PdfParseFailureV1> {
    validate_pdf_snapshot_v1(input)?;
    parse_pdf_bytes(&input.pdf_bytes)
}

/// The archive reader has already checked the tenant, canonical locator,
/// original bytes, digest, body length and source evidence. Do not copy
/// the PDF into an inline History artifact or apply the inline DTO limit.
/// Receipt/History authorization remains the responsibility of the owner.
pub fn parse_verified_archived_pdf_v1(
    input: &web_capture_archive::VerifiedArchivedPdfV1,
) -> std::result::Result<DocumentSectionsV1, PdfParseFailureV1> {
    parse_original_pdf_v1(input.pdf(), &input.snapshot().content_hash)
}

/// Parse bounded original bytes from an independent immutable store.
/// Digest verification alone does not establish source authority.
pub const MAX_ORIGINAL_PDF_BYTES_V1: usize = 2 * 1024 * 1024;

pub fn parse_original_pdf_v1(
    bytes: &[u8],
    content_hash: &str,
) -> Result<DocumentSectionsV1, PdfParseFailureV1> {
    if bytes.is_empty() || bytes.len() > MAX_ORIGINAL_PDF_BYTES_V1 {
        return Err(PdfParseFailureV1::InputTooLarge);
    }
    if primitives::hash::blake3_hex(bytes) != content_hash {
        return Err(PdfParseFailureV1::InvalidDigest);
    }
    if !bytes.starts_with(b"%PDF-") {
        return Err(PdfParseFailureV1::InvalidDocument);
    }
    parse_pdf_bytes(bytes)
}

fn parse_pdf_bytes(bytes: &[u8]) -> std::result::Result<DocumentSectionsV1, PdfParseFailureV1> {
    parse_pages(bytes, false).map(|p| p.document)
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageAnchor {
    pub page: u32,
    pub section_order: usize,
    pub byte_start: usize,
    pub byte_end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnchoredPdfSections {
    pub document: DocumentSectionsV1,
    pub anchors: Vec<PageAnchor>,
    pub unavailable_pages: Vec<u32>,
    #[serde(default)]
    pub page_failures: Vec<PdfParseFailureV1>,
    #[serde(default)]
    pub regions: Vec<PdfTextRegion>,
    /// Text can be complete even when the location in user space is unknown.
    #[serde(default)]
    pub pages_without_regions: Vec<u32>,
    pub complete: bool,
    pub content_hash: String,
}

pub fn parse_anchored(input: &PdfSnapshotV1) -> Result<AnchoredPdfSections, PdfParseFailureV1> {
    validate_pdf_snapshot_v1(input)?;
    parse_pages(&input.pdf_bytes, true)
}

// Coordinates refer to extracted UTF-8 bytes within each page, never invented
// visual bounding boxes. Resource and stream errors remain hard failures.
fn parse_pages(bytes: &[u8], partial: bool) -> Result<AnchoredPdfSections, PdfParseFailureV1> {
    let mut anchors = Vec::new();
    let mut unavailable_pages = Vec::new();
    let mut page_failures = Vec::new();
    let mut pages_without_regions = Vec::new();
    let mut regions = Vec::new();
    let doc = lopdf::Document::load_mem_with_options(
        bytes,
        lopdf::LoadOptions {
            strict: true,
            max_decompressed_size: Some(MAX_PDF_STREAM_BYTES_V1),
            ..Default::default()
        },
    )
    .map_err(|error| {
        if decompression_limit(&error) {
            PdfParseFailureV1::LoadStreamLimitExceeded
        } else {
            PdfParseFailureV1::InvalidDocument
        }
    })?;
    if doc.objects.len() > MAX_PDF_OBJECTS_V1 {
        return Err(PdfParseFailureV1::ObjectLimitExceeded);
    }
    let pages = doc
        .page_iter()
        .take(MAX_PDF_PAGES_V1 + 1)
        .collect::<Vec<_>>();
    if pages.is_empty() || pages.len() > MAX_PDF_PAGES_V1 {
        return Err(PdfParseFailureV1::PageCountOutOfRange);
    }
    let mut sections = Vec::new();
    let mut text_bytes = 0usize;
    let mut total_page_bytes = 0usize;
    for (index, page_id) in pages.into_iter().enumerate() {
        let page = (index + 1) as u32;
        // The upstream content reader can fall back to raw bytes on a
        // decoding error. Validate every referenced stream first instead.
        let read = (|| {
            let mut page_bytes = 0usize;
            for stream_id in doc.get_page_contents(page_id) {
                let stream = doc
                    .get_object(stream_id)
                    .and_then(lopdf::Object::as_stream)
                    .map_err(|_| PdfParseFailureV1::UnreadablePage { page })?;
                let remaining = (MAX_PDF_STREAM_BYTES_V1 - page_bytes)
                    .min(MAX_PDF_TOTAL_PAGE_BYTES_V1 - total_page_bytes);
                let decoded =
                    stream
                        .decompressed_content_with_limit(remaining)
                        .map_err(|error| {
                            if decompression_limit(&error) {
                                PdfParseFailureV1::PageStreamLimitExceeded { page }
                            } else {
                                PdfParseFailureV1::UnreadablePage { page }
                            }
                        })?;
                page_bytes += decoded.len();
                total_page_bytes += decoded.len();
            }
            doc.extract_text_with_limit(&[page], MAX_PDF_STREAM_BYTES_V1)
                .map_err(|error| {
                    if decompression_limit(&error) {
                        PdfParseFailureV1::PageStreamLimitExceeded { page }
                    } else {
                        PdfParseFailureV1::UnreadablePage { page }
                    }
                })
        })();
        let text = match read {
            Ok(text) => text,
            Err(e @ PdfParseFailureV1::UnreadablePage { .. }) if partial => {
                unavailable_pages.push(page);
                page_failures.push(e);
                continue;
            }
            Err(e) => return Err(e),
        };
        if partial && !text.trim().is_empty() {
            match regions::locate(&doc, page_id, page, &text, 1024 - regions.len()) {
                Some(items) => regions.extend(items),
                None => pages_without_regions.push(page),
            }
        }
        let mut offset = text.len() - text.trim_start().len();
        let text = text.trim().to_owned();
        if text.is_empty() {
            if partial {
                unavailable_pages.push(page);
                page_failures.push(PdfParseFailureV1::EmptyPage { page });
                continue;
            }
            return Err(PdfParseFailureV1::EmptyPage { page });
        }
        text_bytes = text_bytes
            .checked_add(text.len())
            .filter(|total| *total <= MAX_PDF_TEXT_BYTES_V1)
            .ok_or(PdfParseFailureV1::TextLimitExceeded { page })?;
        for chunk in raw_section_chunks(&text) {
            anchors.push(PageAnchor {
                page,
                section_order: sections.len(),
                byte_start: offset,
                byte_end: offset + chunk.len(),
            });
            offset += chunk.len();
            sections.push(DocumentSectionV1 {
                heading_path: format!("PDF page {page}"),
                heading_level: 1,
                section_order: sections.len(),
                section_type: DocumentSectionTypeV1::Other,
                content_md: chunk.to_owned(),
                content_hash: primitives::hash::content_hash_v1(chunk),
            });
        }
    }
    Ok(AnchoredPdfSections {
        document: DocumentSectionsV1 { sections },
        anchors,
        complete: unavailable_pages.is_empty(),
        unavailable_pages,
        page_failures,
        regions,
        pages_without_regions,
        content_hash: primitives::hash::blake3_hex(bytes),
    })
}
