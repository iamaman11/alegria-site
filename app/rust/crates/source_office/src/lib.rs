//! Native bounded OOXML evidence extraction. No office process, macro,
//! formula evaluation, remote relationship fetch, or filesystem extraction.
use std::{
    collections::BTreeSet,
    io::{Cursor, Read},
    path::Path,
};

use media_asset_contracts::{
    media_content_hash, MediaFailureV1, MediaFormatV1, MediaManifestV1, MediaSiteV1,
};
use roxmltree::{Document, Node, ParsingOptions};
use source_section_contracts::{
    raw_section_chunks, DocumentSectionTypeV1, DocumentSectionV1, DocumentSectionsV1,
    OfficeFormatV1,
};
use zip::ZipArchive;

const MAX_ORIGINAL: usize = 16 * 1024 * 1024;
const MAX_XML: usize = 4 * 1024 * 1024;
const MAX_XML_TOTAL: usize = 32 * 1024 * 1024;
const MAX_TEXT: usize = 128 * 1024;
const MAX_ENTRIES: usize = 2048;
const MAX_SHEETS: usize = 128;
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const P: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfficeFailureV1 {
    InvalidPackage,
    UnsupportedContent,
    InvalidXml,
    InvalidIdentity,
    ResourceLimit,
    Storage(MediaFailureV1),
}

use OfficeFailureV1 as Failure;
type Result<T> = std::result::Result<T, Failure>;

struct Package<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    read_bytes: usize,
}

impl<'a> Package<'a> {
    fn open(bytes: &'a [u8]) -> Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_ORIGINAL {
            return Err(Failure::ResourceLimit);
        }
        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|_| Failure::InvalidPackage)?;
        if archive.len() > MAX_ENTRIES {
            return Err(Failure::ResourceLimit);
        }
        if archive.offset() != 0
            || archive.has_duplicate_names()
            || archive
                .has_overlapping_entries()
                .map_err(|_| Failure::InvalidPackage)?
        {
            return Err(Failure::InvalidPackage);
        }
        archive
            .validate_header_consistency()
            .map_err(|_| Failure::InvalidPackage)?;
        Ok(Self {
            archive,
            read_bytes: 0,
        })
    }

    fn xml(&mut self, name: &str) -> Result<String> {
        let entry = self
            .archive
            .by_name(name)
            .map_err(|_| Failure::InvalidPackage)?;
        let remaining = MAX_XML.min(MAX_XML_TOTAL - self.read_bytes);
        if entry.size() > remaining as u64 {
            return Err(Failure::ResourceLimit);
        }
        let expected = entry.size() as usize;
        let mut bytes = Vec::with_capacity(expected);
        entry
            .take(remaining as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::InvalidPackage)?;
        if bytes.len() > remaining {
            return Err(Failure::ResourceLimit);
        }
        if bytes.len() != expected {
            return Err(Failure::InvalidPackage);
        }
        self.read_bytes += bytes.len();
        String::from_utf8(bytes).map_err(|_| Failure::InvalidXml)
    }
}

fn document(xml: &str) -> Result<Document<'_>> {
    Document::parse_with_options(
        xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 200_000,
            ..Default::default()
        },
    )
    .map_err(|error| match error {
        roxmltree::Error::NodesLimitReached => Failure::ResourceLimit,
        _ => Failure::InvalidXml,
    })
    .and_then(|doc| {
        if doc
            .descendants()
            .any(|node| node.ancestors().take(129).count() > 128)
        {
            return Err(Failure::ResourceLimit);
        }
        Ok(doc)
    })
}

fn child<'a, 'i>(node: Node<'a, 'i>, ns: &str, tag: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|n| n.has_tag_name((ns, tag)))
}

fn append(text: &mut String, value: &str) -> Result<()> {
    if text.len().saturating_add(value.len()) > MAX_TEXT {
        return Err(Failure::ResourceLimit);
    }
    text.push_str(value);
    Ok(())
}

fn text_content(node: Node<'_, '_>, ns: &str, tag: &str) -> Result<String> {
    let mut text = String::new();
    for n in node.descendants().filter(|n| n.has_tag_name((ns, tag))) {
        if n.ancestors().any(|a| a.has_tag_name((ns, "rPh"))) {
            continue;
        }
        for part in n.children().filter(|n| n.is_text()) {
            append(&mut text, part.text().unwrap_or_default())?;
        }
    }
    Ok(text)
}

fn validate_main(package: &mut Package<'_>, format: OfficeFormatV1) -> Result<()> {
    let xml = package.xml("[Content_Types].xml")?;
    let doc = document(&xml)?;
    let (path, mime) = match format {
        OfficeFormatV1::Docx => (
            "/word/document.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
        ),
        OfficeFormatV1::Xlsx => (
            "/xl/workbook.xml",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
        ),
    };
    let root = doc.root_element();
    if !root.has_tag_name((CT, "Types"))
        || root
            .children()
            .filter(|n| {
                n.has_tag_name((CT, "Override"))
                    && n.attribute("PartName") == Some(path)
                    && n.attribute("ContentType") == Some(mime)
            })
            .count()
            != 1
        || root.children().any(|n| {
            n.attribute("ContentType").is_some_and(|v| {
                v.to_ascii_lowercase().contains("macroenabled")
                    || v.to_ascii_lowercase().contains("vbaproject")
            })
        })
    {
        return Err(Failure::UnsupportedContent);
    }
    let rel_xml = package.xml("_rels/.rels")?;
    let rel_doc = document(&rel_xml)?;
    let rel_root = rel_doc.root_element();
    let mut main = rel_root.children().filter(|n| {
        n.has_tag_name((P, "Relationship"))
            && n.attribute("Type") == Some("http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument")
    });
    let rel = main.next().ok_or(Failure::InvalidPackage)?;
    if !rel_root.has_tag_name((P, "Relationships"))
        || main.next().is_some()
        || rel
            .attribute("TargetMode")
            .is_some_and(|mode| mode != "Internal")
        || !rel
            .attribute("Target")
            .is_some_and(|target| target == path || target == &path[1..])
    {
        return Err(Failure::UnsupportedContent);
    }
    Ok(())
}

fn word(package: &mut Package<'_>) -> Result<Vec<(String, String)>> {
    let xml = package.xml("word/document.xml")?;
    let doc = document(&xml)?;
    let root = doc.root_element();
    if !root.has_tag_name((W, "document")) {
        return Err(Failure::UnsupportedContent);
    }
    let body = child(root, W, "body").ok_or(Failure::InvalidXml)?;
    let mut text = String::new();
    for p in body.descendants().filter(|n| n.has_tag_name((W, "p"))) {
        if p.ancestors()
            .any(|a| a.has_tag_name((W, "del")) || a.has_tag_name((W, "moveFrom")))
        {
            continue;
        }
        let mut line = String::new();
        for n in p.descendants().filter(|n| n.is_element()) {
            if n == p
                || n.ancestors().skip(1).take_while(|a| *a != p).any(|a| {
                    a.has_tag_name((W, "p"))
                        || a.has_tag_name((W, "del"))
                        || a.has_tag_name((W, "moveFrom"))
                })
            {
                continue;
            }
            if n.has_tag_name((W, "t")) {
                for part in n.children().filter(|n| n.is_text()) {
                    append(&mut line, part.text().unwrap_or_default())?;
                }
            } else if n.has_tag_name((W, "tab")) {
                append(&mut line, "\t")?;
            } else if n.has_tag_name((W, "br")) || n.has_tag_name((W, "cr")) {
                append(&mut line, "\n")?;
            }
        }
        if !line.trim().is_empty() {
            if !text.is_empty() {
                append(&mut text, "\n")?;
            }
            append(&mut text, &line)?;
        }
    }
    Ok(vec![("DOCX main body".into(), text)])
}

fn relationship_target(rel: Node<'_, '_>, prefix: &str) -> Result<String> {
    if rel
        .attribute("TargetMode")
        .is_some_and(|mode| mode != "Internal")
    {
        return Err(Failure::UnsupportedContent);
    }
    let target = rel.attribute("Target").ok_or(Failure::InvalidXml)?;
    let path = if let Some(absolute) = target.strip_prefix('/') {
        absolute.to_owned()
    } else {
        format!("xl/{target}")
    };
    if !path.starts_with(prefix)
        || !path.ends_with(".xml")
        || path.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        })
    {
        return Err(Failure::UnsupportedContent);
    }
    Ok(path)
}

fn shared_strings(package: &mut Package<'_>, rels: Node<'_, '_>) -> Result<Vec<String>> {
    let mut matches = rels.children().filter(|n| n.has_tag_name((P, "Relationship")) && n.attribute("Type") == Some("http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings"));
    let Some(rel) = matches.next() else {
        return Ok(Vec::new());
    };
    if matches.next().is_some() {
        return Err(Failure::InvalidXml);
    }
    let path = relationship_target(rel, "xl/")?;
    let xml = package.xml(&path)?;
    let doc = document(&xml)?;
    let root = doc.root_element();
    if !root.has_tag_name((S, "sst")) {
        return Err(Failure::InvalidXml);
    }
    let mut result = Vec::new();
    let mut total = 0usize;
    for item in root.children().filter(|n| n.has_tag_name((S, "si"))) {
        let text = text_content(item, S, "t")?;
        total = total.saturating_add(text.len());
        if total > MAX_XML || result.len() >= 100_000 {
            return Err(Failure::ResourceLimit);
        }
        result.push(text);
    }
    Ok(result)
}

fn cell_value(cell: Node<'_, '_>, shared: &[String]) -> Result<Option<String>> {
    let kind = cell.attribute("t").unwrap_or("n");
    if kind == "inlineStr" {
        return child(cell, S, "is")
            .map(|n| text_content(n, S, "t"))
            .transpose();
    }
    let Some(value) = child(cell, S, "v").and_then(|n| n.text()) else {
        return Ok(None);
    };
    match kind {
        "s" => {
            let index = value.parse::<usize>().map_err(|_| Failure::InvalidXml)?;
            Ok(Some(shared.get(index).ok_or(Failure::InvalidXml)?.clone()))
        }
        "n" | "b" | "e" | "str" | "d" => Ok(Some(value.to_owned())),
        _ => Err(Failure::UnsupportedContent),
    }
}

fn cell_address(value: &str) -> bool {
    let split = value
        .find(|c: char| c.is_ascii_digit())
        .unwrap_or(value.len());
    let (column, row) = value.split_at(split);
    if column.is_empty()
        || column.len() > 3
        || !column.bytes().all(|b| b.is_ascii_uppercase())
        || row.starts_with('0')
    {
        return false;
    }
    let col = column
        .bytes()
        .fold(0u32, |n, b| n * 26 + u32::from(b - b'A' + 1));
    col <= 16_384
        && row
            .parse::<u32>()
            .is_ok_and(|n| (1..=1_048_576).contains(&n))
}

fn sheet_text(xml: &str, shared: &[String]) -> Result<String> {
    let doc = document(xml)?;
    let root = doc.root_element();
    if !root.has_tag_name((S, "worksheet")) {
        return Err(Failure::UnsupportedContent);
    }
    let data = child(root, S, "sheetData").ok_or(Failure::InvalidXml)?;
    let mut text = String::new();
    let mut seen = BTreeSet::new();
    for row in data.children().filter(|n| n.has_tag_name((S, "row"))) {
        for cell in row.children().filter(|n| n.has_tag_name((S, "c"))) {
            let address = cell
                .attribute("r")
                .filter(|v| cell_address(v))
                .ok_or(Failure::InvalidXml)?;
            if !seen.insert(address) {
                return Err(Failure::InvalidXml);
            }
            let formula = child(cell, S, "f");
            let value = cell_value(cell, shared)?;
            if formula.is_none() && value.is_none() {
                continue;
            }
            append(&mut text, address)?;
            if let Some(formula) = formula {
                append(&mut text, " [formula, not evaluated]: ")?;
                append(&mut text, formula.text().unwrap_or("[not stored in cell]"))?;
                append(&mut text, " [cached value]: ")?;
            } else {
                append(&mut text, " [stored value]: ")?;
            }
            append(&mut text, value.as_deref().unwrap_or("[not stored]"))?;
            append(&mut text, "\n")?;
        }
    }
    Ok(text)
}

fn workbook(package: &mut Package<'_>) -> Result<Vec<(String, String)>> {
    let xml = package.xml("xl/workbook.xml")?;
    let rel_xml = package.xml("xl/_rels/workbook.xml.rels")?;
    let doc = document(&xml)?;
    let rel_doc = document(&rel_xml)?;
    let root = doc.root_element();
    let rels = rel_doc.root_element();
    if !root.has_tag_name((S, "workbook")) || !rels.has_tag_name((P, "Relationships")) {
        return Err(Failure::InvalidXml);
    }
    let shared = shared_strings(package, rels)?;
    let sheets = child(root, S, "sheets").ok_or(Failure::InvalidXml)?;
    let mut result = Vec::new();
    let mut paths = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut total = 0usize;
    for sheet in sheets.children().filter(|n| n.has_tag_name((S, "sheet"))) {
        if result.len() >= MAX_SHEETS {
            return Err(Failure::ResourceLimit);
        }
        let name = sheet
            .attribute("name")
            .filter(|n| !n.is_empty() && n.len() <= 128 && !n.chars().any(char::is_control))
            .ok_or(Failure::InvalidXml)?;
        let id = sheet.attribute((R, "id")).ok_or(Failure::InvalidXml)?;
        let mut candidates = rels
            .children()
            .filter(|n| n.has_tag_name((P, "Relationship")) && n.attribute("Id") == Some(id));
        let rel = candidates.next().ok_or(Failure::InvalidXml)?;
        if candidates.next().is_some()
            || !names.insert(name)
            || rel.attribute("Type")
                != Some(
                    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet",
                )
        {
            return Err(Failure::UnsupportedContent);
        }
        let path = relationship_target(rel, "xl/worksheets/")?;
        if !paths.insert(path.clone()) {
            return Err(Failure::InvalidXml);
        }
        let part = package.xml(&path)?;
        let text = sheet_text(&part, &shared)?;
        total = total.saturating_add(text.len());
        if total > MAX_TEXT {
            return Err(Failure::ResourceLimit);
        }
        let heading = format!("XLSX sheet {name}");
        result.push((heading, text));
    }
    if result.is_empty() {
        return Err(Failure::InvalidXml);
    }
    Ok(result)
}

/// Exact source bytes and explicit selected format; XML parts stay private.
pub fn extract_office_v1(
    bytes: &[u8],
    digest: &str,
    format: OfficeFormatV1,
) -> Result<DocumentSectionsV1> {
    if bytes.is_empty() || bytes.len() > MAX_ORIGINAL {
        return Err(Failure::ResourceLimit);
    }
    if media_content_hash(bytes) != digest {
        return Err(Failure::InvalidIdentity);
    }
    let mut package = Package::open(bytes)?;
    validate_main(&mut package, format)?;
    let parts = match format {
        OfficeFormatV1::Docx => word(&mut package)?,
        OfficeFormatV1::Xlsx => workbook(&mut package)?,
    };
    let mut sections = Vec::new();
    for (heading, text) in parts {
        if text.trim().is_empty() {
            continue;
        }
        for chunk in raw_section_chunks(&text) {
            sections.push(DocumentSectionV1 {
                heading_path: heading.clone(),
                heading_level: 1,
                section_order: sections.len(),
                section_type: DocumentSectionTypeV1::Other,
                content_md: chunk.to_owned(),
                content_hash: media_content_hash(chunk.as_bytes()),
            });
        }
    }
    if sections.is_empty() {
        return Err(Failure::UnsupportedContent);
    }
    Ok(DocumentSectionsV1 { sections })
}

/// The media owner reports unrecognized binary format for ZIP packages.
/// Verify physical bytes and actual OOXML structure rather than trusting a
/// caller filename, a ZIP signature alone, or a MIME label.
#[cfg(any(unix, windows))]
pub fn prepare_media_office_v1(
    root: &Path,
    site: &MediaSiteV1,
    manifest: &MediaManifestV1,
    format: OfficeFormatV1,
) -> Result<DocumentSectionsV1> {
    if !site.valid_for(&site.tenant_id) || manifest.inspection.format != MediaFormatV1::Unknown {
        return Err(Failure::InvalidIdentity);
    }
    let bytes = media_asset_store::read_manifest_bytes(
        root,
        &site.tenant_id,
        &site.context(),
        manifest,
        MAX_ORIGINAL,
    )
    .map_err(Failure::Storage)?;
    extract_office_v1(&bytes, &manifest.inspection.content_hash, format)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    fn zip_parts(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in parts {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body.as_bytes()).unwrap();
        }
        if !parts.iter().any(|(name, _)| *name == "_rels/.rels") {
            let main = if parts.iter().any(|(name, _)| *name == "word/document.xml") {
                "word/document.xml"
            } else {
                "xl/workbook.xml"
            };
            let rels = format!(
                r#"<Relationships xmlns="{P}"><Relationship Id="main" Type="{R}/officeDocument" Target="{main}"/></Relationships>"#
            );
            writer
                .start_file("_rels/.rels", SimpleFileOptions::default())
                .unwrap();
            writer.write_all(rels.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    const WORD_TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    const SHEET_TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#;
    const WORKBOOK: &str = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Costs" sheetId="1" r:id="r1"/></sheets></workbook>"#;
    const RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/costs.xml"/><Relationship Id="r2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#;

    #[test]
    fn docx_preserves_paragraphs_and_rejects_wrong_type_or_digest() {
        let word = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Kitchen &amp; furniture</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>EUR 25</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#;
        let bytes = zip_parts(&[
            ("[Content_Types].xml", WORD_TYPES),
            ("word/document.xml", word),
        ]);
        let hash = media_content_hash(&bytes);
        let result = extract_office_v1(&bytes, &hash, OfficeFormatV1::Docx).unwrap();
        assert_eq!(result.sections[0].content_md, "Kitchen & furniture\nEUR 25");
        assert!(extract_office_v1(&bytes, &hash, OfficeFormatV1::Xlsx).is_err());
        assert_eq!(
            extract_office_v1(&bytes, &"a".repeat(64), OfficeFormatV1::Docx).unwrap_err(),
            Failure::InvalidIdentity
        );
    }

    #[test]
    fn xlsx_uses_relationships_shared_strings_and_cached_values() {
        let shared = r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><r><t>EUR </t></r><r><t>25</t></r></si></sst>"#;
        let sheet = r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1"><f>10+15</f><v>25</v></c><c r="C1" t="inlineStr"><is><t>Delivery</t></is></c></row></sheetData></worksheet>"#;
        let bytes = zip_parts(&[
            ("[Content_Types].xml", SHEET_TYPES),
            ("xl/workbook.xml", WORKBOOK),
            ("xl/_rels/workbook.xml.rels", RELS),
            ("xl/sharedStrings.xml", shared),
            ("xl/worksheets/costs.xml", sheet),
        ]);
        let result =
            extract_office_v1(&bytes, &media_content_hash(&bytes), OfficeFormatV1::Xlsx).unwrap();
        assert_eq!(result.sections[0].heading_path, "XLSX sheet Costs");
        let text = &result.sections[0].content_md;
        assert!(text.contains("A1 [stored value]: EUR 25"));
        assert!(text.contains("B1 [formula, not evaluated]: 10+15 [cached value]: 25"));
        assert!(text.contains("C1 [stored value]: Delivery"));
    }

    #[test]
    fn mismatched_zip_local_and_central_names_are_rejected() {
        let mut bytes = include_bytes!("../tests/fixtures/supplied.docx").to_vec();
        // The first local header starts with a 30-byte fixed prefix.
        // Leave the central directory and the payload CRC unchanged.
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        assert_eq!(bytes[30], b'[');
        bytes[30] = b'X';
        assert_eq!(
            extract_office_v1(&bytes, &media_content_hash(&bytes), OfficeFormatV1::Docx)
                .unwrap_err(),
            Failure::InvalidPackage
        );
    }

    #[test]
    fn exact_fixture_import_and_bounded_xml() {
        let docx = include_bytes!("../tests/fixtures/supplied.docx");
        let xlsx = include_bytes!("../tests/fixtures/supplied.xlsx");
        for (format, bytes) in [
            (OfficeFormatV1::Docx, docx.as_slice()),
            (OfficeFormatV1::Xlsx, xlsx.as_slice()),
        ] {
            let result = extract_office_v1(bytes, &media_content_hash(bytes), format).unwrap();
            assert!(result
                .sections
                .iter()
                .any(|section| section.content_md.contains("EUR 25")));
        }

        let big = "x".repeat(MAX_XML + 1);
        let bytes = zip_parts(&[
            ("[Content_Types].xml", WORD_TYPES),
            ("word/document.xml", &big),
        ]);
        assert_eq!(
            extract_office_v1(&bytes, &media_content_hash(&bytes), OfficeFormatV1::Docx)
                .unwrap_err(),
            Failure::ResourceLimit
        );
    }

    #[test]
    fn malformed_xml_and_external_relationships_fail_closed() {
        let word = r#"<!DOCTYPE w:document [<!ENTITY x SYSTEM "file:///etc/passwd">]><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>&x;</w:t></w:r></w:p></w:body></w:document>"#;
        let bytes = zip_parts(&[
            ("[Content_Types].xml", WORD_TYPES),
            ("word/document.xml", word),
        ]);
        assert!(
            extract_office_v1(&bytes, &media_content_hash(&bytes), OfficeFormatV1::Docx).is_err()
        );
        let rels = RELS.replace(
            "Target=\"worksheets/costs.xml\"",
            "Target=\"https://example.test/remote.xml\" TargetMode=\"External\"",
        );
        let bytes = zip_parts(&[
            ("[Content_Types].xml", SHEET_TYPES),
            ("xl/workbook.xml", WORKBOOK),
            ("xl/_rels/workbook.xml.rels", &rels),
            (
                "xl/sharedStrings.xml",
                "<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"/>",
            ),
        ]);
        assert!(
            extract_office_v1(&bytes, &media_content_hash(&bytes), OfficeFormatV1::Xlsx).is_err()
        );
    }
}
