//! PDF text extraction — Rust replacement for pipeline/crawl/pdf_parser.py (archived R9).
//!
//! Uses `lopdf` (pure Rust) for PDF parsing.
//!
//! Table extraction is heuristic (text-layout based), not spatial like pdfplumber.
//! For complex merged-cell tables, prefer analytics_svc.

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};
use source_section_contracts::{
    raw_section_chunks, DocumentSectionTypeV1, DocumentSectionV1, DocumentSectionsV1, PdfSnapshotV1,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfTable {
    pub page: u32,
    pub data: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfExtractResult {
    pub content_md: String,
    pub content_hash: String,
    pub tables: Vec<PdfTable>,
    pub page_count: usize,
}

fn is_separator_cell(cell: &str) -> bool {
    let t = cell.trim();
    !t.is_empty() && t.chars().all(|c| c == '-' || c == ':' || c == '=')
}

fn parse_table_row(line: &str, multi_space_re: &Regex) -> Option<Vec<String>> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }

    if t.contains('|') {
        let cells: Vec<String> = t
            .split('|')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if cells.len() >= 2 && !cells.iter().all(|c| is_separator_cell(c)) {
            return Some(cells);
        }
        return None;
    }

    if t.contains('\t') {
        let cells: Vec<String> = t
            .split('\t')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if cells.len() >= 2 {
            return Some(cells);
        }
    }

    let cells: Vec<String> = multi_space_re
        .split(t)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if cells.len() >= 2 {
        return Some(cells);
    }

    None
}

fn infer_tables_from_pages(page_entries: &[(u32, String)]) -> Vec<PdfTable> {
    let multi_space_re = Regex::new(r"\s{2,}").expect("regex literal must compile");
    let mut tables: Vec<PdfTable> = Vec::new();

    for (page, text) in page_entries {
        let mut current_rows: Vec<Vec<String>> = Vec::new();
        let mut expected_cols: Option<usize> = None;

        let mut flush = |rows: &mut Vec<Vec<String>>, cols: &mut Option<usize>| {
            if rows.len() >= 2 {
                tables.push(PdfTable {
                    page: *page,
                    data: std::mem::take(rows),
                });
            } else {
                rows.clear();
            }
            *cols = None;
        };

        for line in text.lines() {
            match parse_table_row(line, &multi_space_re) {
                Some(row) => {
                    let cols = row.len();
                    match expected_cols {
                        None => {
                            expected_cols = Some(cols);
                            current_rows.push(row);
                        }
                        Some(c) if c == cols => {
                            current_rows.push(row);
                        }
                        Some(_) => {
                            flush(&mut current_rows, &mut expected_cols);
                            expected_cols = Some(cols);
                            current_rows.push(row);
                        }
                    }
                }
                None => {
                    flush(&mut current_rows, &mut expected_cols);
                }
            }
        }
        flush(&mut current_rows, &mut expected_cols);
    }

    tables
}

/// Keep the same underlying text extraction for the local legacy importer
/// and the new strict byte-based operation. Only the legacy importer retains
/// its historical partial-page behavior; new strict input never drops a page.
fn page_text(doc: &lopdf::Document, page: u32) -> std::result::Result<String, lopdf::Error> {
    doc.extract_text(&[page]).map(|text| text.trim().to_owned())
}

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
    parse_pdf_bytes(input.pdf())
}

fn parse_pdf_bytes(bytes: &[u8]) -> std::result::Result<DocumentSectionsV1, PdfParseFailureV1> {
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
        let mut page_bytes = 0usize;
        for stream_id in doc.get_page_contents(page_id) {
            let stream = doc
                .get_object(stream_id)
                .and_then(lopdf::Object::as_stream)
                .map_err(|_| PdfParseFailureV1::UnreadablePage { page })?;
            let remaining = (MAX_PDF_STREAM_BYTES_V1 - page_bytes)
                .min(MAX_PDF_TOTAL_PAGE_BYTES_V1 - total_page_bytes);
            let decoded = stream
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
        let text = doc
            .extract_text_with_limit(&[page], MAX_PDF_STREAM_BYTES_V1)
            .map_err(|error| {
                if decompression_limit(&error) {
                    PdfParseFailureV1::PageStreamLimitExceeded { page }
                } else {
                    PdfParseFailureV1::UnreadablePage { page }
                }
            })?;
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err(PdfParseFailureV1::EmptyPage { page });
        }
        text_bytes = text_bytes
            .checked_add(text.len())
            .filter(|total| *total <= MAX_PDF_TEXT_BYTES_V1)
            .ok_or(PdfParseFailureV1::TextLimitExceeded { page })?;
        for chunk in raw_section_chunks(&text) {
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
    Ok(DocumentSectionsV1 { sections })
}

/// Extracts text content and metadata from a PDF file.
///
/// Errors are returned via `Result`, no JSON error envelope in Rust core.
pub fn extract_pdf(file_path: &str) -> Result<PdfExtractResult> {
    let doc = lopdf::Document::load(file_path)?;
    let pages = doc.get_pages();
    let page_count = pages.len();

    let mut page_entries: Vec<(u32, String)> = Vec::with_capacity(page_count);
    let mut page_numbers: Vec<u32> = pages.keys().copied().collect();
    page_numbers.sort_unstable();

    for page_num in page_numbers {
        match page_text(&doc, page_num) {
            Ok(text) => {
                if !text.is_empty() {
                    page_entries.push((page_num, text));
                }
            }
            Err(_) => {} // skip unreadable pages (scanned images, encrypted)
        }
    }

    let page_texts: Vec<String> = page_entries.iter().map(|(_, t)| t.clone()).collect();
    let content_md = page_texts.join("\n\n");
    let content_hash = primitives::hash::content_hash_v1(&content_md);
    let tables = infer_tables_from_pages(&page_entries);

    Ok(PdfExtractResult {
        content_md,
        content_hash,
        tables,
        page_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(bytes: &[u8]) -> PdfSnapshotV1 {
        PdfSnapshotV1 {
            pdf_bytes: bytes.to_vec(),
            content_hash: primitives::hash::blake3_hex(bytes),
        }
    }

    #[test]
    fn exact_pdf_bytes_produce_ordered_canonical_sections() {
        let source = snapshot(include_bytes!("../tests/fixtures/two_text_pages.pdf"));
        let result = parse_pdf_sections_v1(&source).unwrap();
        assert_eq!(result.sections.len(), 2);
        for (index, section) in result.sections.iter().enumerate() {
            assert_eq!(section.section_order, index);
            assert_eq!(section.heading_path, format!("PDF page {}", index + 1));
            assert_eq!(
                section.content_hash,
                primitives::hash::content_hash_v1(&section.content_md)
            );
        }
        assert!(result.sections[0].content_md.contains("EUR 25"));
        assert!(result.sections[1].content_md.contains("15 days"));
    }

    #[test]
    fn rejects_changed_bytes_bad_pdf_and_unreadable_or_blank_page() {
        let mut source = snapshot(include_bytes!("../tests/fixtures/two_text_pages.pdf"));
        source.pdf_bytes.push(b' ');
        assert!(matches!(
            parse_pdf_sections_v1(&source),
            Err(PdfParseFailureV1::InvalidDigest)
        ));
        assert!(matches!(
            parse_pdf_sections_v1(&snapshot(b"%PDF-1.4 malformed")),
            Err(PdfParseFailureV1::InvalidDocument | PdfParseFailureV1::PageCountOutOfRange)
        ));
        assert!(matches!(
            parse_pdf_sections_v1(&snapshot(&vec![0; MAX_INLINE_PDF_BYTES_V1 + 1])),
            Err(PdfParseFailureV1::InputTooLarge)
        ));
        let blank = snapshot(include_bytes!("../tests/fixtures/blank_second_page.pdf"));
        assert!(matches!(
            parse_pdf_sections_v1(&blank),
            Err(PdfParseFailureV1::EmptyPage { page: 2 }
                | PdfParseFailureV1::UnreadablePage { page: 2 })
        ));
    }

    #[test]
    fn bounded_native_decoder_rejects_small_compressed_oversized_page() {
        let mut doc =
            lopdf::Document::load_mem(include_bytes!("../tests/fixtures/two_text_pages.pdf"))
                .unwrap();
        let page_id = doc.get_pages()[&1];
        let stream_id = doc.get_page_contents(page_id)[0];
        let mut stream = lopdf::Stream::new(
            lopdf::Dictionary::new(),
            vec![b' '; MAX_PDF_STREAM_BYTES_V1 + 1],
        );
        stream.compress().unwrap();
        doc.objects.insert(stream_id, lopdf::Object::Stream(stream));
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        assert!(bytes.len() < MAX_INLINE_PDF_BYTES_V1);
        assert!(matches!(
            parse_pdf_sections_v1(&pdf_snapshot_v1(bytes)),
            Err(PdfParseFailureV1::PageStreamLimitExceeded { page: 1 })
                | Err(PdfParseFailureV1::LoadStreamLimitExceeded)
        ));
    }

    #[test]
    fn missing_file_returns_error_result() {
        let out = extract_pdf("/tmp/nonexistent_test_file.pdf");
        assert!(out.is_err(), "missing file must return Result::Err");
    }

    #[test]
    fn infers_tables_from_pipe_and_multispace_rows() {
        let pages = vec![
            (
                1u32,
                "Header A | Header B\nValue 1 | Value 2\n\nNot a table line".to_string(),
            ),
            (
                2u32,
                "Country  Fee\nPoland   60 EUR\nSpain    90 EUR".to_string(),
            ),
        ];

        let tables = infer_tables_from_pages(&pages);
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].page, 1);
        assert_eq!(tables[0].data.len(), 2);
        assert_eq!(tables[1].page, 2);
        assert_eq!(tables[1].data.len(), 3);
    }
}
