//! Coordinates are zero-based. Text ranges index the concatenation of the
//! emitted UTF-8 sections. They never address the original HTML byte stream.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TableCell {
    pub table: usize,
    pub row: usize,
    pub column: usize,
    pub row_span: usize,
    pub column_span: usize,
    pub is_header: bool,
    pub byte_start: usize,
    pub byte_end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<String>,
}

#[derive(Default)]
pub(super) struct Grid {
    depth: usize,
    table: usize,
    row: usize,
    column: usize,
    occupied_until: Vec<usize>,
    active: Option<TableCell>,
    pub cells: Vec<TableCell>,
    pub partial: bool,
}

impl Grid {
    pub fn in_table(&self) -> bool {
        self.depth != 0
    }

    pub fn observe(&mut self, e: &scraper::node::Element, open: bool, offset: usize) {
        if self.partial {
            return;
        }
        match (e.name(), open) {
            ("table", true) => {
                self.depth += 1;
                // Nested grids and group-wide rowspan=0 require row-group
                // boundaries. Keep the text, stop emitting speculative cells.
                if self.depth > 1 {
                    self.partial = true;
                    return;
                }
                self.table += 1;
                self.row = 0;
                self.occupied_until.clear();
            }
            ("table", false) => self.depth = self.depth.saturating_sub(1),
            _ if !self.in_table() => (),
            ("tr", true) => {
                self.row += 1;
                self.column = 0;
            }
            ("th" | "td", true) => {
                let span = |name| {
                    e.attr(name)
                        .unwrap_or("1")
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (1..=1024).contains(n))
                };
                let (Some(row_span), Some(column_span)) = (span("rowspan"), span("colspan")) else {
                    self.partial = true;
                    return;
                };
                while self
                    .occupied_until
                    .get(self.column)
                    .is_some_and(|end| *end > self.row)
                {
                    self.column += 1;
                }
                let end = self.column + column_span;
                if self.row == 0
                    || end > 1024
                    || self.cells.len() >= 1024
                    || ["id", "headers", "scope"]
                        .iter()
                        .any(|k| e.attr(k).is_some_and(|v| v.len() > 128))
                {
                    self.partial = true;
                    return;
                }
                self.occupied_until
                    .resize(self.occupied_until.len().max(end), 0);
                let covered = &mut self.occupied_until[self.column..end];
                if covered.iter().any(|v| *v > self.row) {
                    self.partial = true;
                    return;
                }
                covered.fill(self.row + row_span);
                self.active = Some(TableCell {
                    table: self.table - 1,
                    row: self.row - 1,
                    column: self.column,
                    row_span,
                    column_span,
                    is_header: e.name() == "th",
                    byte_start: offset,
                    byte_end: offset,
                    scope: e.attr("scope").map(str::to_owned),
                    id: e.attr("id").map(str::to_owned),
                    headers: e.attr("headers").map(str::to_owned),
                });
                self.column = end;
            }
            ("th" | "td", false) => {
                if let Some(mut cell) = self.active.take() {
                    cell.byte_end = offset;
                    self.cells.push(cell);
                }
            }
            _ => (),
        }
    }
}
