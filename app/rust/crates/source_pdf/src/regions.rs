//! Optional text origins in PDF default user space. Never infer a table
//! header from typography. Only explicit marked content /TH is a header.
use super::*;
use lopdf::{content::Content, Document, ObjectId};

#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PdfTextRegion {
    pub page: u32,
    pub byte_start: usize,
    pub byte_end: usize,
    pub origin_x: f32,
    pub origin_y: f32,
    pub marked_table_header: bool,
}

// Admit simple, independently positioned strings only. Check the complete
// decoded text against the extraction pass, including repeated strings. On
// unsupported matrices, positioning or encoding leave the page byte anchors.
pub(super) fn locate(
    doc: &Document,
    id: ObjectId,
    page: u32,
    text: &str,
    remaining: usize,
) -> Option<Vec<PdfTextRegion>> {
    let bytes = doc
        .get_page_content_with_limit(id, MAX_PDF_STREAM_BYTES_V1)
        .ok()?;
    let content = Content::decode(&bytes).ok()?;
    let fonts = doc.get_page_fonts(id).ok()?;
    let fonts: std::collections::BTreeMap<_, _> = fonts
        .into_iter()
        .filter_map(|(name, font)| {
            Some((
                name,
                font.get_font_encoding_with_limit(doc, MAX_PDF_STREAM_BYTES_V1)
                    .ok()?,
            ))
        })
        .collect();
    let mut font = None;
    let mut origin = None;
    let mut tags = Vec::new();
    let mut regions = Vec::new();
    let mut offset = 0;
    let mut active = false;
    for op in content.operations {
        let v = &op.operands;
        match op.operator.as_str() {
            "BMC" | "BDC" => tags.push(v.first()?.as_name().ok()? == b"TH"),
            "EMC" => {
                tags.pop()?;
            }
            "BT" if !active => {
                active = true;
                origin = Some((0., 0.));
            }
            "ET" if active => {
                active = false;
                origin = None;
            }
            "Tf" => font = Some(fonts.get(v.first()?.as_name().ok()?)?),
            "Td" | "TD" if active && v.len() == 2 => {
                let (x, y) = origin?;
                origin = Some((x + v[0].as_float().ok()?, y + v[1].as_float().ok()?));
            }
            "Tm" if active && v.len() == 6 => {
                if v[..4].iter().map(|n| n.as_float().ok()).ne([
                    Some(1.),
                    Some(0.),
                    Some(0.),
                    Some(1.),
                ]) {
                    return None;
                }
                origin = Some((v[4].as_float().ok()?, v[5].as_float().ok()?));
            }
            "Tj" if active && v.len() == 1 => {
                if regions.len() >= remaining {
                    return None;
                }
                let (x, y) = origin.take()?;
                if !x.is_finite() || !y.is_finite() {
                    return None;
                }
                let literal = Document::decode_text(font?, v[0].as_str().ok()?).ok()?;
                if literal.is_empty() || literal.contains('\n') {
                    return None;
                }
                let tail = text.get(offset..)?;
                offset += tail.len() - tail.trim_start_matches('\n').len();
                let end = offset.checked_add(literal.len())?;
                if text.get(offset..end)? != literal {
                    return None;
                }
                regions.push(PdfTextRegion {
                    page,
                    byte_start: offset,
                    byte_end: end,
                    origin_x: x,
                    origin_y: y,
                    marked_table_header: tags.contains(&true),
                });
                offset = end;
            }
            // Avoid guessing transformed coordinates, line advances or
            // character widths. The text itself is still preserved.
            "cm" | "Ts" | "TJ" | "T*" | "'" | "\"" | "Do" | "q" | "Q" | "BT" | "ET" | "Tj"
            | "Tm" | "Td" | "TD" => return None,
            _ => (),
        }
    }
    if active || !tags.is_empty() || regions.is_empty() || !text.get(offset..)?.trim().is_empty() {
        return None;
    }
    let start = text.len() - text.trim_start().len();
    let end = text.trim_end().len();
    regions.retain_mut(|r| {
        r.byte_start = r.byte_start.max(start);
        r.byte_end = r.byte_end.min(end);
        r.byte_start < r.byte_end
    });
    Some(regions)
}
