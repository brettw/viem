//! Grid operations share a model across Markdown syntaxes. A pipe table is
//! promoted only when necessary. Existing HTML retains its source spelling.
use super::markdown_table_edit::unsupported;
use super::*;
use crate::document::{
    html, markdown_tables::HtmlCellMerge, HtmlTableCell, MarkdownTable, MarkdownTableCell,
    TableAlignment, TableEditIntent,
};

type ResultOf<T> = Result<T, ModelTransactionError>;
type Position = (usize, usize);

impl MarkdownTable {
    /// The source of an HTML table starts at its opening tag, even if
    /// several enclosing grids share the same first text position.
    pub(crate) fn grid_starting_at(&self, start: usize) -> Option<&Self> {
        if self.source_range.start == start {
            return Some(self);
        }
        if !self.source_range.contains(&start) {
            return None;
        }
        self.rows
            .iter()
            .flat_map(|row| &row.cells)
            .filter(|cell| cell.source_range.contains(&start))
            .filter_map(|cell| cell.nested.as_ref())
            .flat_map(|children| children.iter())
            .find_map(|child| child.grid_starting_at(start))
    }

    fn fits_html_grid(&self) -> bool {
        self.rows.len().saturating_mul(self.columns.len()) <= crate::document::MAX_HTML_TABLE_SLOTS
            && self.source_range.len() <= crate::document::MAX_HTML_TABLE_BYTES
    }

    pub(crate) fn cell_header(&self, row: usize, col: usize) -> bool {
        self.rows[row].cells[col]
            .html
            .as_ref()
            .map_or(self.html.is_none() && row == 0, |h| h.header)
    }
    pub(crate) fn cell_alignment(&self, row: usize, col: usize) -> TableAlignment {
        self.rows[row].cells[col]
            .html
            .as_ref()
            .map_or(self.columns[col], |h| h.alignment)
    }
    fn authored_cell_alignment(&self, row: usize, col: usize) -> TableAlignment {
        if self.html.is_none() {
            return self.columns[col];
        }
        self.rows[row].cells[col]
            .html
            .as_ref()
            .map_or(TableAlignment::Unspecified, |h| h.authored_alignment)
    }
    pub(crate) fn single_origin(&self, rows: Range<usize>, cols: Range<usize>) -> bool {
        if rows.is_empty()
            || cols.is_empty()
            || rows.end > self.rows.len()
            || cols.end > self.columns.len()
        {
            return false;
        }
        let cell = &self.rows[rows.start].cells[cols.start];
        if let Some(h) = &cell.html {
            !cell.missing && rows.len() <= h.rowspan && cols.len() <= h.colspan
        } else {
            self.html.is_none() && rows.len() == 1 && cols.len() == 1
        }
    }
    pub(crate) fn can_split_cell(&self, r: usize, c: usize, horizontal: bool) -> bool {
        if r >= self.rows.len() || c >= self.columns.len() || !self.fits_html_grid() {
            return false;
        }
        if let Some(table) = &self.html {
            let cell = &self.rows[r].cells[c];
            if !table.editable || cell.missing {
                return false;
            }
            let Some(h) = &cell.html else { return false };
            if horizontal && h.rowspan == 1 {
                return self.rows[r]
                    .cells
                    .iter()
                    .all(|v| v.html.as_ref().is_some_and(|v| v.rowspan < 65534));
            }
            if !horizontal && h.colspan == 1 {
                return self
                    .rows
                    .iter()
                    .all(|row| row.cells[c].html.as_ref().is_some_and(|v| v.colspan < 1000));
            }
        }
        true
    }
    pub(crate) fn can_merge_cells(&self, rows: Range<usize>, cols: Range<usize>) -> bool {
        if rows.is_empty()
            || cols.is_empty()
            || rows.end > self.rows.len()
            || cols.end > self.columns.len()
            || !self.fits_html_grid()
            || rows.len() > 65534
            || cols.len() > 1000
            || rows.len() == 1 && cols.len() == 1
        {
            return false;
        }
        let Some(grid) = &self.html else {
            return rows.start != 0 || rows.len() == 1;
        };
        if !grid.editable {
            return false;
        }
        let group = self.rows[rows.start].html.as_ref().map(|h| h.group);
        let header = self.cell_header(rows.start, cols.start);
        let start = (rows.start, cols.start);
        let mut id_owner = None;
        let mut count = 0;
        for r in rows.clone() {
            let row = &self.rows[r];
            if row.html.as_ref().map(|h| h.group) != group {
                return false;
            }
            for cell in &row.cells[cols.clone()] {
                let Some(h) = cell.html.as_deref() else {
                    return false;
                };
                if h.row < rows.start
                    || h.column < cols.start
                    || h.row + h.rowspan > rows.end
                    || h.column + h.colspan > cols.end
                    || h.header != header
                    || h.merge == HtmlCellMerge::Never
                    || h.merge == HtmlCellMerge::FirstOnly && (h.row, h.column) != start
                {
                    return false;
                }
                if !cell.missing && h.id.is_some() && id_owner.replace(h).is_some() {
                    return false;
                }
                count += usize::from(!cell.missing);
            }
        }
        // Moving an ID is safe only if the origin is unique in this grid and
        // no explicit header association would be redirected to the new cell.
        if let Some(owner) = id_owner.filter(|h| (h.row, h.column) != start) {
            let id = owner.id.as_deref().unwrap();
            for cell in self
                .rows
                .iter()
                .flat_map(|row| &row.cells)
                .filter(|c| !c.missing)
            {
                let Some(h) = &cell.html else { continue };
                if (h.row, h.column) != (owner.row, owner.column) && h.id.as_deref() == Some(id)
                    || h.headers
                        .as_deref()
                        .is_some_and(|list| list.split_ascii_whitespace().any(|key| key == id))
                {
                    return false;
                }
            }
        }
        count > 1
    }
}

fn alignment(value: TableAlignment) -> Option<&'static str> {
    match value {
        TableAlignment::Left => Some("left"),
        TableAlignment::Right => Some("right"),
        TableAlignment::Center => Some("center"),
        TableAlignment::Unspecified => None,
    }
}

fn parse_opening(text: &str) -> ResultOf<html::Tag> {
    let mut tokens = html::tokenize(text).into_iter();
    if let Some(html::Token {
        kind: html::TokenKind::Tag(tag),
        ..
    }) = tokens.next()
    {
        if !tag.end && tokens.next().is_none() {
            return Ok(tag);
        }
    }
    Err(unsupported("This HTML cell has no editable opening tag."))
}

fn set_attribute(opening: &mut String, key: &str, value: &str) -> ResultOf<()> {
    let tag = parse_opening(opening)?;
    if let Some(range) = tag.attribute_range(key) {
        if range.is_empty()
            || tag
                .attribute_ranges
                .iter()
                .filter(|(k, _)| k == key)
                .count()
                > 1
        {
            return Err(unsupported("The cell has an ambiguous HTML attribute."));
        }
        opening.replace_range(range, &format!("\"{value}\""));
    } else {
        let end = opening
            .strip_suffix('>')
            .ok_or(DocumentError::InternalInconsistency)?
            .trim_end_matches('/')
            .len();
        opening.insert_str(end, &format!(" {key}=\"{value}\""));
    }
    Ok(())
}

fn attribute_spelling(opening: &str, key: &str) -> ResultOf<Range<usize>> {
    let tag = parse_opening(opening)?;
    let mut values = tag.attribute_ranges.iter().filter(|(k, _)| k == key);
    let (_, value) = values.next().ok_or(DocumentError::InternalInconsistency)?;
    if values.next().is_some() || value.is_empty() {
        return Err(unsupported("The cell has an ambiguous HTML attribute."));
    }
    let name_end = opening[..value.start]
        .trim_end_matches([' ', '\t', '\r', '\n', '\x0c', '='])
        .len();
    let start = name_end.saturating_sub(key.len());
    if !opening
        .get(start..name_end)
        .is_some_and(|s| s.eq_ignore_ascii_case(key))
    {
        return Err(DocumentError::VerificationFailed.into());
    }
    Ok(start..value.end)
}

fn transfer_id(opening: &mut String, donor: &str) -> ResultOf<()> {
    // Keep the authored casing, quotes and entities. In particular a decoded
    // ID can itself contain a quote and cannot be pasted into a quoted value.
    let attribute = &donor[attribute_spelling(donor, "id")?];
    // Both <td> and <th> have a two-letter tag name.
    opening.insert_str(3, &format!(" {attribute}"));
    Ok(())
}

/// A grid contains one entry per origin. The old position identifies its
/// original tags and content even when a preceding row or column disappears.
struct Origin {
    old: Option<Position>,
    row: usize,
    col: usize,
    height: usize,
    // A split or insertion after a clamped span may require an explicit
    // end even if the current number of covered rows stays the same.
    bound_height: bool,
    width: usize,
    header: bool,
    align: Option<TableAlignment>,
    body: Option<String>,
    expected: Option<String>,
}
impl Origin {
    fn empty(row: usize, col: usize, header: bool) -> Self {
        Self {
            old: None,
            row,
            col,
            height: 1,
            bound_height: false,
            width: 1,
            header,
            align: None,
            body: None,
            expected: Some(String::new()),
        }
    }
    fn tag(&self) -> &'static str {
        if self.header {
            "th"
        } else {
            "td"
        }
    }
    fn opening(&self, grid: &Grid<'_>) -> ResultOf<String> {
        let old = self
            .old
            .and_then(|(r, c)| grid.table.rows[r].cells[c].html.as_ref());
        let mut text = if let Some(h) = old {
            grid.doc.table_source_text(h.opening.clone())?
        } else {
            format!("<{}>", self.tag())
        };
        if self.width != old.map_or(1, |h| h.colspan) {
            set_attribute(&mut text, "colspan", &self.width.to_string())?;
        }
        if self.bound_height || self.height != old.map_or(1, |h| h.rowspan) {
            let tag = parse_opening(&text)?;
            let declared = tag
                .attribute("rowspan")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(1);
            if declared != self.height && (self.bound_height || declared != 0) {
                set_attribute(&mut text, "rowspan", &self.height.to_string())?;
            }
        }
        if let Some(value) = self.align.and_then(alignment) {
            set_attribute(&mut text, "align", value)?;
        } else if self.align == Some(TableAlignment::Unspecified)
            && old.is_some_and(|h| h.authored_alignment != TableAlignment::Unspecified)
        {
            let mut range = attribute_spelling(&text, "align")?;
            if text[..range.start].ends_with([' ', '\t']) {
                range.start -= 1;
            }
            text.replace_range(range, "");
        }
        if let Some(headers) = grid.updated_headers.get(&(self.row, self.col)) {
            let value = headers
                .replace('&', "&amp;")
                .replace('"', "&quot;")
                .replace('<', "&lt;");
            set_attribute(&mut text, "headers", &value)?;
        }
        Ok(text)
    }
}

struct Grid<'a> {
    doc: &'a Document,
    table: &'a MarkdownTable,
    rows: Vec<Option<usize>>,
    cols: usize,
    cells: Vec<Origin>,
    new_body: bool,
    /// Explicit header lists affected by a row deletion, keyed by new origin.
    updated_headers: std::collections::HashMap<Position, String>,
    transferred_id: Option<(Position, &'a HtmlTableCell)>,
    merged_content: Vec<Range<usize>>,
    line: String,
}

impl<'a> Grid<'a> {
    fn new(doc: &'a Document, table: &'a MarkdownTable) -> ResultOf<Self> {
        if !table.fits_html_grid() {
            return Err(unsupported(
                "This table is too large to restructure in Preview.",
            ));
        }
        if table.html.as_ref().is_some_and(|h| !h.editable) {
            return Err(unsupported(
                "Edit this irregular HTML table in source view.",
            ));
        }
        let line = doc.table_content_line(table)?;
        let mut cells = Vec::new();
        for (r, row) in table.rows.iter().enumerate() {
            for (c, cell) in row.cells.iter().enumerate() {
                if table.html.is_some() && cell.missing {
                    continue;
                }
                let (height, width) = cell
                    .html
                    .as_ref()
                    .map_or((1, 1), |h| (h.rowspan, h.colspan));
                cells.push(Origin {
                    old: Some((r, c)),
                    row: r,
                    col: c,
                    height,
                    bound_height: false,
                    width,
                    header: table.cell_header(r, c),
                    align: table.html.is_none().then_some(table.columns[c]),
                    body: None,
                    expected: None,
                });
            }
        }
        Ok(Self {
            doc,
            table,
            rows: (0..table.rows.len()).map(Some).collect(),
            cols: table.columns.len(),
            cells,
            new_body: false,
            updated_headers: Default::default(),
            transferred_id: None,
            merged_content: Vec::new(),
            line,
        })
    }

    fn markdown_body(&self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let gap = self.line.repeat(2);
        format!("{gap}{text}{gap}")
    }

    fn pipe_content(&self, r: usize, c: usize) -> ResultOf<String> {
        let row = &self.table.source_rows[r + usize::from(r != 0)];
        let Some(raw) = row.source_cells.get(c) else {
            return Ok(String::new());
        };
        let mut spelling = self.doc.table_source_text(raw.clone())?;
        if spelling.contains("\\|") {
            // Only a visible pipe loses the table escape. A backslash in
            // a hidden href, destination or title belongs to that syntax.
            let range = &self.table.rows[r].cells[c].range;
            let projection = self.doc.projection();
            let visible = projection
                .text_tree()
                .slice(range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let mut cursor = raw.start;
            let mut result = String::new();
            for (offset, _) in visible.match_indices('|') {
                let at = range.start + offset;
                let source = projection
                    .source_range(at..at + 1)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                if source.start < cursor || source.end > raw.end {
                    return Err(DocumentError::AmbiguousProjection.into());
                }
                let original = self.doc.table_source_text(source.clone())?;
                if let Some(prefix) = original.strip_suffix("\\|") {
                    result.push_str(&self.doc.table_source_text(cursor..source.start)?);
                    result.push_str(prefix);
                    result.push('|');
                    cursor = source.end;
                }
            }
            result.push_str(&self.doc.table_source_text(cursor..raw.end)?);
            spelling = result;
        }
        let text = spelling.trim_matches([' ', '\t']);
        let mut out = String::new();
        // Text at a cell boundary was inline-only. Protect block starters
        // that would otherwise become a heading, list, quote, fence or rule.
        if text.starts_with(['#', '>'])
            || text.starts_with("* ")
            || text.starts_with("~~~")
            || text.starts_with("```")
            || text.len() >= 3
                && (text.bytes().all(|b| b == b'*') || text.bytes().all(|b| b == b'_'))
        {
            out.push('\\');
        }
        protect_markdown_line_start(text, &mut out);
        Ok(out)
    }

    fn merge(&mut self, rows: Range<usize>, cols: Range<usize>) -> ResultOf<Position> {
        if !self.table.can_merge_cells(rows.clone(), cols.clone()) {
            return Err(unsupported(
                "Select a rectangle of complete cells in one row group.",
            ));
        }
        let start = (rows.start, cols.start);
        let mut body = String::new();
        let mut expected = Vec::new();
        let gap = self.line.repeat(2);
        for item in self
            .cells
            .iter()
            .filter(|o| rows.contains(&o.row) && cols.contains(&o.col))
        {
            let (r, c) = (item.row, item.col);
            let cell = &self.table.rows[r].cells[c];
            let content = if let Some(h) = &cell.html {
                if (r, c) != start && h.id.is_some() {
                    self.transferred_id = Some((start, h));
                }
                let raw = self.doc.table_source_text(cell.source_range.clone())?;
                if cell.range.is_empty() && raw.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
                    continue;
                }
                if h.markdown {
                    raw
                } else if html::tokenize(&raw)
                    .iter()
                    .any(|t| matches!(&t.kind,html::TokenKind::Tag(t) if html::block(&t.name)))
                {
                    raw
                } else {
                    format!("<p>{raw}</p>")
                }
            } else {
                let text = self.pipe_content(r, c)?;
                if text.is_empty() {
                    continue;
                }
                self.markdown_body(&text)
            };
            if body.ends_with(&gap) && content.starts_with(&gap) {
                body.push_str(&content[gap.len()..]);
            } else {
                body.push_str(&content);
            }
            expected.push(
                self.doc
                    .projection()
                    .text_tree()
                    .slice(cell.range.clone())
                    .map_err(DocumentError::FormattedTextStorage)?,
            );
            self.merged_content.push(cell.range.clone());
        }
        self.cells.retain(|o| {
            (o.row, o.col) == start || !rows.contains(&o.row) || !cols.contains(&o.col)
        });
        let head = self
            .cells
            .iter_mut()
            .find(|o| (o.row, o.col) == start)
            .ok_or(DocumentError::InternalInconsistency)?;
        head.width = cols.len();
        head.height = rows.len();
        head.body = Some(body);
        head.expected = Some(expected.join("\n"));
        Ok(start)
    }

    fn split(&mut self, r: usize, c: usize, horizontal: bool) -> ResultOf<Position> {
        if !self.table.can_split_cell(r, c, horizontal) {
            return Err(unsupported("Choose a single editable cell to split."));
        }
        let idx = self
            .cells
            .iter()
            .position(|o| (o.row, o.col) == (r, c))
            .ok_or(DocumentError::InternalInconsistency)?;
        let mut next = Origin::empty(r, c, self.cells[idx].header);
        next.align = Some(self.table.authored_cell_alignment(r, c));
        let count = if horizontal {
            self.cells[idx].height
        } else {
            self.cells[idx].width
        };
        if count == 1 {
            if horizontal {
                self.rows.insert(r + 1, None);
            } else {
                self.cols += 1;
            }
            for o in &mut self.cells {
                let (start, size, at) = if horizontal {
                    (&mut o.row, &mut o.height, r)
                } else {
                    (&mut o.col, &mut o.width, c)
                };
                if *start > at {
                    *start += 1;
                } else if *start + *size > at {
                    *size += 1;
                }
            }
        }
        let origin = &mut self.cells[idx];
        if horizontal {
            origin.bound_height = true;
            next.width = origin.width;
            next.height = origin.height / 2;
            origin.height -= next.height;
            next.row += origin.height;
        } else {
            next.height = origin.height;
            next.width = origin.width / 2;
            origin.width -= next.width;
            next.col += origin.width;
        }
        self.cells.push(next);
        Ok((r, c))
    }

    fn insert(&mut self, row_axis: bool, index: usize, after: bool) -> ResultOf<Position> {
        let (len, other) = if row_axis {
            (self.rows.len(), self.cols)
        } else {
            (self.cols, self.rows.len())
        };
        if index >= len {
            return Err(unsupported("The insertion target has changed."));
        }
        let at = index + usize::from(after);
        let mut covered = vec![false; other];
        if row_axis {
            self.rows.insert(at, None);
        } else {
            self.cols += 1;
        }
        for o in &mut self.cells {
            let (start, size, cross, span) = if row_axis {
                (&mut o.row, &mut o.height, o.col, o.width)
            } else {
                (&mut o.col, &mut o.width, o.row, o.height)
            };
            if *start >= at {
                *start += 1;
            } else if *start + *size > at {
                *size += 1;
                covered[cross..cross + span].fill(true);
            } else if row_axis && *start + *size == at && after {
                o.bound_height = true;
            }
        }
        let mut caret = None;
        for (i, inherited) in covered.into_iter().enumerate() {
            if inherited {
                continue;
            }
            let (r, c) = if row_axis { (at, i) } else { (i, at) };
            let (old_r, old_c) = if row_axis { (index, i) } else { (i, index) };
            let mut cell = Origin::empty(r, c, self.table.cell_header(old_r, old_c));
            cell.align = Some(self.table.authored_cell_alignment(old_r, old_c));
            caret.get_or_insert((r, c));
            self.cells.push(cell);
        }
        caret.ok_or_else(|| unsupported("Every new slot would be covered by a span."))
    }

    fn delete(&mut self, row_axis: bool, range: Range<usize>) -> ResultOf<Position> {
        let len = if row_axis { self.rows.len() } else { self.cols };
        if range.is_empty() || range.end > len {
            return Err(unsupported("Choose complete rows or columns."));
        }
        if row_axis {
            self.rows.drain(range.clone());
        } else {
            self.cols -= range.len();
        }
        let remap = |v: usize| v - v.saturating_sub(range.start).min(range.len());
        self.cells.retain_mut(|o| {
            let (start, size) = if row_axis {
                (&mut o.row, &mut o.height)
            } else {
                (&mut o.col, &mut o.width)
            };
            let end = remap(*start + *size);
            *start = remap(*start);
            *size = end - *start;
            *size > 0
        });
        if row_axis && self.table.html.is_some() && !self.rows.is_empty() {
            // The removed row may have been the only one defining trailing
            // columns. HTML has no separate column count to retain them.
            self.cols = self
                .cells
                .iter()
                .map(|o| o.col + o.width)
                .max()
                .ok_or_else(|| unsupported("The remaining rows have no cells."))?;
        }
        let target = range.start.min((len - range.len()).saturating_sub(1));
        Ok(if row_axis { (target, 0) } else { (0, target) })
    }

    fn serialize(&self, cell: &Origin) -> ResultOf<String> {
        let opening = cell.opening(self)?;
        let body = if let Some(text) = &cell.body {
            text.clone()
        } else if let Some((r, c)) = cell.old {
            if self.table.html.is_some() {
                self.doc
                    .table_source_text(self.table.rows[r].cells[c].source_range.clone())?
            } else {
                self.markdown_body(&self.pipe_content(r, c)?)
            }
        } else {
            String::new()
        };
        Ok(format!("{opening}{body}</{}>", cell.tag()))
    }

    fn promote(&self) -> ResultOf<Vec<SourcePatch>> {
        // Surplus cells in a deleted row go with the row. Never drop
        // unprojected source from a row that will survive promotion.
        if self.rows.iter().flatten().any(|&r| {
            self.table.source_rows[r + usize::from(r != 0)]
                .source_cells
                .len()
                > self.table.columns.len()
        }) {
            return Err(unsupported("Promotion would discard extra source cells."));
        }
        let start = self.table.source_rows[0].source_body.start;
        let end = self
            .table
            .source_rows
            .last()
            .ok_or(DocumentError::InternalInconsistency)?
            .source_body
            .end;
        let mut in_head = self.rows.first() == Some(&Some(0));
        let mut text = String::from(if in_head {
            "<table><thead>"
        } else {
            "<table><tbody>"
        });
        for r in 0..self.rows.len() {
            if in_head && self.rows[r].is_some_and(|i| i > 0) {
                text.push_str("</thead><tbody>");
                in_head = false;
            }
            text.push_str(&self.line);
            text.push_str("<tr>");
            for cell in self.row_cells(r) {
                text.push_str(&self.serialize(cell)?);
            }
            text.push_str("</tr>");
        }
        text.push_str(&self.line);
        text.push_str(if in_head {
            "</thead></table>"
        } else {
            "</tbody></table>"
        });
        // A pipe table can end immediately before another Markdown block.
        // A raw HTML block needs a blank line to release that following block.
        let source_end = self.table.source_range.end;
        if source_end < self.doc.source_byte_len() {
            let lines = &self.doc.state().source_hard_lines;
            if let Some(line) = lines.line_at_offset(source_end).and_then(|i| lines.get(i)) {
                if !self.doc.table_source_text(line)?.trim().is_empty() {
                    text.push_str(&self.line);
                }
            }
        }
        Ok(vec![SourcePatch::primary(
            start..end,
            self.doc.encoding().encode_fragment(&text)?,
        )])
    }

    fn row_cells(&self, r: usize) -> &[Origin] {
        let lo = self.cells.partition_point(|o| o.row < r);
        let hi = self.cells.partition_point(|o| o.row <= r);
        &self.cells[lo..hi]
    }

    fn patch_html(&mut self, insert_before: bool) -> ResultOf<Vec<SourcePatch>> {
        let mut patches = Vec::new();
        let mut add = |range: Range<usize>, text: &str| -> ResultOf<()> {
            patches.push(SourcePatch::primary(
                range,
                self.doc.encoding().encode_fragment(text)?,
            ));
            Ok(())
        };
        // A row or column removal can also remove a header named by an
        // unaffected cell. Never leave an authored association dangling.
        let surviving = self
            .cells
            .iter()
            .filter_map(|o| o.old)
            .collect::<std::collections::HashSet<_>>();
        let referenced = self
            .cells
            .iter()
            .filter_map(|o| o.old)
            .filter_map(|(r, c)| {
                self.table.rows[r].cells[c]
                    .html
                    .as_ref()?
                    .headers
                    .as_deref()
            })
            .flat_map(str::split_ascii_whitespace)
            .collect::<std::collections::HashSet<_>>();
        let mut removed_headers = std::collections::HashSet::new();
        for (r, row) in self.table.rows.iter().enumerate() {
            for (c, cell) in row.cells.iter().enumerate() {
                if cell.missing || surviving.contains(&(r, c)) {
                    continue;
                }
                if let Some(h) = &cell.html {
                    let opening = parse_opening(&self.doc.table_source_text(h.opening.clone())?)?;
                    if opening.attributes.iter().any(|(key, _)| {
                        !matches!(
                            key.as_str(),
                            "align"
                                | "valign"
                                | "width"
                                | "height"
                                | "rowspan"
                                | "colspan"
                                | "nowrap"
                                | "scope"
                                | "headers"
                                | "dir"
                                | "id"
                        )
                    }) {
                        return Err(unsupported(
                            "Removing this cell would discard an unknown attribute.",
                        ));
                    }
                    if let Some(id) = h.id.as_deref().filter(|id| referenced.contains(id)) {
                        if !h.header || self.rows.len() == self.table.rows.len() {
                            return Err(unsupported("Another cell still refers to this header."));
                        }
                        if !removed_headers.insert(id) {
                            return Err(unsupported("The header ID is ambiguous."));
                        }
                    }
                    if self
                        .doc
                        .table_source_text(cell.source_range.clone())?
                        .contains("<!--")
                    {
                        return Err(unsupported(
                            "This change would move or discard an anchored comment.",
                        ));
                    }
                }
            }
        }
        if !removed_headers.is_empty() {
            for o in &self.cells {
                let Some((r, c)) = o.old else { continue };
                let Some(h) = &self.table.rows[r].cells[c].html else {
                    continue;
                };
                if h.id
                    .as_deref()
                    .is_some_and(|id| removed_headers.contains(id))
                {
                    return Err(unsupported("The header ID is ambiguous."));
                }
                if let Some(ids) = h.headers.as_deref() {
                    if ids
                        .split_ascii_whitespace()
                        .any(|id| removed_headers.contains(id))
                    {
                        // An explicit empty list suppresses inferred associations.
                        let remaining = ids
                            .split_ascii_whitespace()
                            .filter(|id| !removed_headers.contains(id))
                            .collect::<Vec<_>>();
                        self.updated_headers
                            .insert((o.row, o.col), remaining.join(" "));
                    }
                }
            }
        }
        let mut kept = std::collections::HashSet::new();
        let mut kept_rows = std::collections::HashSet::new();
        for (r, old_row) in self.rows.iter().enumerate() {
            let cells = self.row_cells(r);
            let Some(old_row) = *old_row else {
                let mut tr = String::from("<tr>");
                for cell in cells {
                    tr.push_str(&self.serialize(cell)?);
                }
                tr.push_str("</tr>");
                let at = if self.new_body {
                    let html = self
                        .table
                        .html
                        .as_ref()
                        .ok_or(DocumentError::InternalInconsistency)?;
                    let offset = if let Some(end) = html.empty_body_end {
                        end
                    } else {
                        tr = format!("<tbody>{tr}</tbody>");
                        html.footer_start
                            .ok_or(DocumentError::InternalInconsistency)?
                    };
                    let at = self.table.source_range.start + offset;
                    if let Some(prefix) = self.doc.html_row_prefix(at)? {
                        tr.push_str(self.doc.file_format().spelling());
                        tr.push_str(&prefix);
                    }
                    at
                } else {
                    let before = insert_before || r == 0;
                    let neighbor = &self.table.rows[if before { r } else { r - 1 }].source_range;
                    if let Some((lines, prefix)) = self.doc.html_row_lines(neighbor)? {
                        tr = format!("{prefix}{tr}{}", self.doc.file_format().spelling());
                        if before {
                            lines.start
                        } else {
                            lines.end
                        }
                    } else if before {
                        neighbor.start
                    } else {
                        neighbor.end
                    }
                };
                add(at..at, &tr)?;
                continue;
            };
            kept_rows.insert(old_row);
            let mut pending = String::new();
            for o in cells {
                let Some((rr, cc)) = o.old.filter(|(rr, _)| *rr == old_row) else {
                    pending.push_str(&self.serialize(o)?);
                    continue;
                };
                let source = &self.table.rows[rr].cells[cc];
                let meta = source
                    .html
                    .as_ref()
                    .ok_or(DocumentError::InternalInconsistency)?;
                if !pending.is_empty() {
                    add(meta.element.start..meta.element.start, &pending)?;
                    pending.clear();
                }
                kept.insert((rr, cc));
                if o.bound_height
                    || meta.rowspan != o.height
                    || meta.colspan != o.width
                    || o.align.is_some()
                    || self.updated_headers.contains_key(&(r, o.col))
                {
                    let mut opening = o.opening(self)?;
                    if let Some((_, donor)) = self.transferred_id.filter(|(at, _)| *at == (rr, cc))
                    {
                        transfer_id(
                            &mut opening,
                            &self.doc.table_source_text(donor.opening.clone())?,
                        )?;
                    }
                    if opening != self.doc.table_source_text(meta.opening.clone())? {
                        add(meta.opening.clone(), &opening)?;
                    }
                }
                if let Some(text) = &o.body {
                    add(source.source_range.clone(), text)?;
                }
            }
            if !pending.is_empty() {
                let at = self.table.source_rows[old_row].source_body.end;
                add(at..at, &pending)?;
            }
        }
        for (r, row) in self.table.rows.iter().enumerate() {
            if !kept_rows.contains(&r) {
                let opening = row.source_range.start..self.table.source_rows[r].source_body.start;
                let tag = parse_opening(&self.doc.table_source_text(opening)?)?;
                if tag
                    .attributes
                    .iter()
                    .any(|(key, _)| !matches!(key.as_str(), "align" | "valign" | "height" | "dir"))
                {
                    return Err(unsupported(
                        "Removing this row would discard its attributes.",
                    ));
                }
                add(
                    self.doc.html_row_removal_range(row.source_range.clone())?,
                    "",
                )?;
                continue;
            }
            for (c, cell) in row.cells.iter().enumerate() {
                if !cell.missing && !kept.contains(&(r, c)) {
                    let h = cell
                        .html
                        .as_ref()
                        .ok_or(DocumentError::InternalInconsistency)?;
                    add(h.element.clone(), "")?;
                }
            }
        }
        Ok(patches)
    }

    fn finish(
        mut self,
        target: Position,
        before: bool,
        after_text: bool,
    ) -> ResultOf<(PreparedModelTransaction, usize)> {
        let deleted = self.rows.is_empty() || self.cols == 0;
        self.cells.sort_by_key(|o| (o.row, o.col));
        let patches = if deleted {
            vec![SourcePatch::primary(
                self.table.source_range.clone(),
                vec![],
            )]
        } else if self.table.html.is_none() {
            self.promote()?
        } else {
            self.patch_html(before)?
        };
        let prepared = self.doc.prepare_reprojected_source_patches(patches)?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Ok((prepared, self.table.range.start));
        };
        let projection = &candidate.projection;
        if deleted {
            let caret = self
                .table
                .range
                .start
                .min(projection.text_tree().byte_len());
            return Ok((prepared, caret));
        }
        let new = projection
            .table_at(self.table.range.start)
            .and_then(|root| {
                if self.table.html.is_some() {
                    root.grid_starting_at(self.table.source_range.start)
                } else {
                    Some(root)
                }
            })
            .filter(|t| {
                t.html.is_some() && t.rows.len() == self.rows.len() && t.columns.len() == self.cols
            })
            .ok_or(DocumentError::InternalInconsistency)?;
        let verify_inline = self.table.html.is_none() || !self.merged_content.is_empty();
        let after = verify_inline
            .then(|| self.doc.prepared_candidate_document(&prepared))
            .transpose()?;
        for o in &self.cells {
            let cell = &new.rows[o.row].cells[o.col];
            let h = cell
                .html
                .as_ref()
                .ok_or(DocumentError::InternalInconsistency)?;
            if self
                .transferred_id
                .is_some_and(|(at, donor)| at == (o.row, o.col) && h.id != donor.id)
            {
                return Err(unsupported("Merging would change the cell ID."));
            }
            if self
                .updated_headers
                .get(&(o.row, o.col))
                .is_some_and(|ids| h.headers.as_deref() != Some(ids.as_str()))
            {
                return Err(unsupported(
                    "Removing this row would change header associations.",
                ));
            }
            if cell.missing || h.rowspan != o.height || h.colspan != o.width || h.header != o.header
            {
                return Err(unsupported(
                    "The edit would change another cell's position or span.",
                ));
            }
            let expected = if let Some(text) = &o.expected {
                text.clone()
            } else {
                let (r, c) = o.old.ok_or(DocumentError::InternalInconsistency)?;
                self.doc
                    .projection()
                    .text_tree()
                    .slice(self.table.rows[r].cells[c].range.clone())
                    .map_err(DocumentError::FormattedTextStorage)?
            };
            if projection
                .text_tree()
                .slice(cell.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?
                != expected
            {
                return Err(unsupported("The table edit would change cell content."));
            }
            if let Some(after) = &after {
                if (o.row, o.col) == target && !self.merged_content.is_empty() {
                    let mut at = cell.range.start;
                    for old in &self.merged_content {
                        self.doc.verify_table_inline_content(old, after, at)?;
                        at += old.len() + 1;
                    }
                } else if let Some((r, c)) = o.old {
                    let old = &self.table.rows[r].cells[c].range;
                    self.doc
                        .verify_table_inline_content(old, after, cell.range.start)?;
                }
            }
        }
        let cell = &new.rows[target.0].cells[target.1];
        let cell = cell
            .html
            .as_ref()
            .map_or(cell, |h| &new.rows[h.row].cells[h.column]);
        let caret = if after_text {
            cell.range.end
        } else {
            cell.range.start
        };
        Ok((prepared, caret))
    }
}

impl Document {
    /// The flattened text does not distinguish literal labels, direct links
    /// and reference uses. Check each original paragraph at its new offset,
    /// including the cells outside the promoted selection.
    fn verify_table_inline_content(
        &self,
        old: &Range<usize>,
        after: &Document,
        at: usize,
    ) -> ResultOf<()> {
        let new = at..at + old.len();
        let relative = |range: &Range<usize>, base: usize| {
            range
                .start
                .checked_sub(base)
                .zip(range.end.checked_sub(base))
        };
        let spans = self.projection().style_spans_for_region(old);
        let actual = after.projection().style_spans_for_region(&new);
        let changed = || unsupported("This edit would change formatting or links in a table cell.");
        if spans.len() != actual.len() {
            return Err(changed());
        }
        for (before, current) in spans.iter().zip(&actual) {
            if before.application != current.application
                || relative(&before.range, old.start) != relative(&current.range, at)
            {
                return Err(changed());
            }
            if matches!(&before.application, StyleApplication::Automatic(id) if id.0 == "Link") {
                let target = |doc: &Document, offset| -> ResultOf<_> {
                    let point = doc.text_point(offset)?;
                    if let Some(reference) = doc
                        .projection()
                        .inline_references_for_region(&(offset..offset))
                        .into_iter()
                        .find(|r| r.range.contains(&offset))
                    {
                        return Ok((reference.destination, reference.title));
                    }
                    let link = doc.link_snapshot_at(point)?.ok_or_else(changed)?;
                    let title = doc.link_title(&link)?;
                    Ok((link.destination, title))
                };
                if target(self, before.range.start)? != target(after, current.range.start)? {
                    return Err(changed());
                }
            }
        }
        let references = |projection: &FormattedDocument, body: &Range<usize>| {
            projection
                .inline_references_for_region(body)
                .into_iter()
                .map(|r| {
                    (
                        relative(&r.range, body.start),
                        r.name,
                        r.destination,
                        r.title,
                    )
                })
                .collect::<Vec<_>>()
        };
        let images = |projection: &FormattedDocument, body: &Range<usize>| {
            projection
                .inline_images_for_region(body)
                .into_iter()
                .map(|image| {
                    (
                        relative(&image.range, body.start),
                        image.text,
                        image.destination,
                        image.title,
                        image.width,
                        image.height,
                    )
                })
                .collect::<Vec<_>>()
        };
        if references(self.projection(), old) != references(after.projection(), &new)
            || images(self.projection(), old) != images(after.projection(), &new)
        {
            return Err(changed());
        }
        Ok(())
    }

    // A compact table may have thousands of rows on the same physical line.
    // Check the end of the prefix first so deleting them doesn't repeatedly
    // decode the whole line. A row may be indented inside a quote or list.
    fn html_row_prefix(&self, at: usize) -> Result<Option<String>, DocumentError> {
        let start = self.physical_line_source_range(at)?.start;
        let tail = start.max(at.saturating_sub(128));
        let prefix = self.physical_source_text(tail..at)?;
        let prefix_only = |s: &str| s.bytes().all(|ch| matches!(ch, b' ' | b'\t' | b'>'));
        if !prefix_only(&prefix) {
            return Ok(None);
        }
        if tail == start {
            return Ok(Some(prefix));
        }
        let prefix = self.physical_source_text(start..at)?;
        Ok(prefix_only(&prefix).then_some(prefix))
    }

    fn html_row_lines(
        &self,
        row: &Range<usize>,
    ) -> Result<Option<(Range<usize>, String)>, DocumentError> {
        let Some(prefix) = self.html_row_prefix(row.start)? else {
            return Ok(None);
        };
        let end = self
            .physical_line_source_range(row.end.saturating_sub(1))?
            .end;
        let suffix = self.physical_source_text(row.end..end)?;
        if !suffix
            .strip_suffix('\n')
            .is_some_and(|s| s.trim_matches([' ', '\t']).is_empty())
        {
            return Ok(None);
        }
        let start = self.physical_line_source_range(row.start)?.start;
        Ok(Some((start..end, prefix)))
    }

    /// Only a standalone row owns its indentation, quote prefix and ending.
    pub(super) fn html_row_removal_range(
        &self,
        row: Range<usize>,
    ) -> Result<Range<usize>, DocumentError> {
        Ok(self.html_row_lines(&row)?.map_or(row, |(lines, _)| lines))
    }

    /// Tab at the end of a footer grows the final body. The explicit row
    /// controls still insert in their target's group, including a footer.
    pub(crate) fn prepare_table_tab_append(
        &self,
        at: usize,
        id: u64,
    ) -> ResultOf<(PreparedModelTransaction, usize)> {
        let table = self
            .projection()
            .table_at(at)
            .filter(|t| t.id == id && !t.rows.is_empty())
            .ok_or_else(|| unsupported("The table changed."))?;
        let last = table.rows.len() - 1;
        let foot = table.rows[last].html.as_ref().is_some_and(|h| h.foot);
        let after = if foot {
            table
                .rows
                .iter()
                .rposition(|row| row.html.as_ref().is_some_and(|h| !h.head && !h.foot))
                .filter(|_| {
                    table
                        .html
                        .as_ref()
                        .is_none_or(|h| h.empty_body_end.is_none())
                })
        } else {
            Some(last)
        };
        if let Some(row) = after {
            return self.prepare_table_edit(
                self.id(),
                self.revision(),
                TableEditIntent::InsertRow {
                    table: id,
                    row,
                    after: true,
                },
            );
        }
        let first_footer = table
            .rows
            .partition_point(|row| !row.html.as_ref().is_some_and(|h| h.foot));
        let mut grid = Grid::new(self, table)?;
        let target = grid.insert(true, first_footer, false)?;
        grid.new_body = true;
        for cell in grid.cells.iter_mut().filter(|cell| cell.old.is_none()) {
            cell.header = false;
            cell.align = None;
        }
        grid.finish(target, true, false)
    }

    pub(super) fn table_content_line(&self, table: &MarkdownTable) -> ResultOf<String> {
        let prefix = if let Some(block) = self
            .projection()
            .blocks_for_region(&(table.range.start..table.range.start))
            .into_iter()
            .find(|b| b.range.start <= table.range.start && table.range.start <= b.range.end)
        {
            if block.list_level().is_some() {
                self.markdown_list_continuation_context(table.range.start)?
                    .2
            } else {
                "> ".repeat(block.quote_depth)
            }
        } else {
            String::new()
        };
        Ok(format!("{}{prefix}", self.file_format().spelling()))
    }

    pub(super) fn prepare_grid_edit(
        &self,
        table: &MarkdownTable,
        intent: TableEditIntent,
    ) -> ResultOf<(PreparedModelTransaction, usize)> {
        use TableEditIntent::*;
        if table.html.is_none() {
            if let Split {
                row,
                column,
                horizontal,
                ..
            } = intent
            {
                if row >= table.rows.len() || column >= table.columns.len() {
                    return Err(unsupported("The cell changed."));
                }
                let simpler = if horizontal && table.columns.len() == 1 && row > 0 {
                    Some(InsertRow {
                        table: table.id,
                        row,
                        after: true,
                    })
                } else if !horizontal && table.rows.len() == 1 {
                    Some(InsertColumn {
                        table: table.id,
                        column,
                        after: true,
                    })
                } else {
                    None
                };
                if let Some(action) = simpler {
                    let (prepared, _) =
                        self.prepare_table_edit(self.id(), self.revision(), action)?;
                    let PreparedPublication::State(state) = &prepared.publication else {
                        return Err(DocumentError::VerificationFailed.into());
                    };
                    let new = state
                        .projection
                        .table_at(table.range.start)
                        .ok_or(DocumentError::InternalInconsistency)?;
                    let caret = new.rows[row].cells[column].range.start;
                    return Ok((prepared, caret));
                }
            }
        }
        let mut grid = Grid::new(self, table)?;
        let before = matches!(intent, InsertRow { after: false, .. });
        let after_text = matches!(intent, ReplaceCells { .. });
        let target = match intent {
            Merge { rows, columns, .. } => grid.merge(rows, columns)?,
            Split {
                row,
                column,
                horizontal,
                ..
            } => grid.split(row, column, horizontal)?,
            InsertRow { row, after, .. } => grid.insert(true, row, after)?,
            InsertColumn { column, after, .. } => grid.insert(false, column, after)?,
            DeleteRows { rows, .. } => grid.delete(true, rows)?,
            DeleteColumns { columns, .. } => grid.delete(false, columns)?,
            SetAlignment {
                columns, alignment, ..
            } => {
                if columns.is_empty() || columns.end > grid.cols {
                    return Err(unsupported("Choose a table column."));
                }
                for o in &mut grid.cells {
                    if o.width == 1 && columns.contains(&o.col) {
                        o.align = Some(alignment);
                    }
                }
                (0, columns.start)
            }
            ClearCells {
                ref rows,
                ref columns,
                ..
            }
            | ReplaceCells {
                ref rows,
                ref columns,
                ..
            } => {
                if rows.is_empty()
                    || columns.is_empty()
                    || rows.end > grid.rows.len()
                    || columns.end > grid.cols
                {
                    return Err(unsupported("Choose complete table cells."));
                }
                let (target, text) = match &intent {
                    ReplaceCells {
                        anchor_row,
                        anchor_column,
                        text,
                        ..
                    } => ((*anchor_row, *anchor_column), text.as_str()),
                    _ => ((rows.start, columns.start), ""),
                };
                if !rows.contains(&target.0) || !columns.contains(&target.1) {
                    return Err(unsupported("The selection changed."));
                }
                let origin = table.rows[target.0].cells[target.1]
                    .html
                    .as_ref()
                    .ok_or_else(|| unsupported("A missing cell cannot receive text."))?;
                let target = (origin.row, origin.column);
                if !rows.contains(&target.0) || !columns.contains(&target.1) {
                    return Err(unsupported("Select the entire spanning cell."));
                }
                for r in rows.clone() {
                    for cell in &table.rows[r].cells[columns.clone()] {
                        if cell.html.as_ref().is_some_and(|h| {
                            h.row < rows.start
                                || h.column < columns.start
                                || h.row + h.rowspan > rows.end
                                || h.column + h.colspan > columns.end
                        }) {
                            return Err(unsupported("Select the entire spanning cell."));
                        }
                    }
                }
                let gap = grid.line.repeat(2);
                for o in &mut grid.cells {
                    if rows.contains(&o.row) && columns.contains(&o.col) {
                        let v = if (o.row, o.col) == target { text } else { "" };
                        let cell = &table.rows[o.row].cells[o.col];
                        let raw = self.table_source_text(cell.source_range.clone())?;
                        if raw.contains("<!--") {
                            return Err(unsupported("The cell contains an anchored comment."));
                        }
                        o.body = Some(if v.is_empty() {
                            String::new()
                        } else if raw.trim().is_empty()
                            || cell.html.as_ref().is_some_and(|h| h.markdown)
                        {
                            format!("{gap}{}{gap}", self.table_literal_text(v))
                        } else {
                            self.html_cell_literal(v)
                        });
                        o.expected = Some(v.to_owned());
                    }
                }
                target
            }
            _ => return Err(unsupported("This action is unavailable for HTML cells.")),
        };
        grid.finish(target, before, after_text)
    }

    pub(super) fn html_cell_text_patches(
        &self,
        table: &MarkdownTable,
        cell: &MarkdownTableCell,
        edit: &TextEdit,
        affinity: Option<BoundaryAffinity>,
    ) -> ResultOf<Option<Vec<SourcePatch>>> {
        let meta = cell
            .html
            .as_ref()
            .ok_or_else(|| unsupported("Choose an editable cell."))?;
        if table.html.as_ref().is_some_and(|h| !h.editable) {
            return Err(unsupported("Edit this table in source view."));
        }
        let local = edit.range.start - cell.range.start..edit.range.end - cell.range.start;
        let index = meta.blocks.partition_point(|b| b.range.end < local.start);
        let block = meta
            .blocks
            .get(index)
            .filter(|b| b.range.start <= local.start);
        if block.is_some_and(|b| b.range.end < local.end) {
            let last = meta.blocks.partition_point(|b| b.range.end < local.end);
            if let Some(blocks) = meta.blocks.get(index..=last).filter(|blocks| {
                blocks
                    .windows(2)
                    .all(|pair| pair[0].range.end + 1 == pair[1].range.start)
            }) {
                let patches = if blocks.iter().all(|b| b.markdown == blocks[0].markdown) {
                    self.join_cell_paragraphs(cell, edit, blocks)?
                } else {
                    self.join_mixed_cell_paragraphs(cell, edit, blocks)?
                };
                if patches.is_some() {
                    return Ok(patches);
                }
            }
            return Err(unsupported(
                "This change crosses a cell paragraph boundary.",
            ));
        }
        let markdown = meta.markdown_at(local.clone());
        let pre = block.is_some_and(|b| b.kind == crate::document::HtmlTableBlockKind::Code);
        let in_code = markdown
            && !pre
            && match affinity.filter(|_| edit.range.is_empty()) {
                Some(side) => self.is_code_at(edit.range.start, side)?,
                None => self
                    .projection()
                    .markdown_replacement_begins_in_code(&edit.range),
            };
        if markdown && !edit.replacement.contains('\n') {
            // An empty line between Markdown blocks is a separator, not an
            // editable paragraph. Keep the same empty owner Enter creates
            // when deletion clears just one of several paragraphs.
            if edit.replacement.is_empty()
                && !local.is_empty()
                && meta.blocks.len() > 1
                && block.is_some_and(|b| {
                    b.range == local
                        && matches!(
                            b.kind,
                            crate::document::HtmlTableBlockKind::Paragraph
                                | crate::document::HtmlTableBlockKind::Quote
                        )
                })
            {
                let runs = super::super::source_edit::visible_runs(self.projection(), &edit.range);
                if let Some(source) = runs
                    .ok()
                    .filter(|runs| runs.len() == 1)
                    .map(|mut runs| runs.remove(0).source)
                    .filter(|s| {
                        cell.source_range.start <= s.start && s.end <= cell.source_range.end
                    })
                {
                    let text = self
                        .projection()
                        .text_tree()
                        .slice(edit.range.clone())
                        .map_err(DocumentError::FormattedTextStorage)?;
                    if self.table_source_text(source.clone())? == text {
                        return Ok(Some(vec![SourcePatch::primary(
                            source,
                            self.encoding().encode_fragment("<span></span>")?,
                        )]));
                    }
                }
            }
            // The cell is one editor block, but each Markdown paragraph
            // inside it has its own whitespace-sensitive edges.
            if !pre && !in_code {
                let content = block.map_or_else(
                    || cell.range.clone(),
                    |b| cell.range.start + b.range.start..cell.range.start + b.range.end,
                );
                return self.table_whitespace_patches(edit, content, affinity);
            }
            return Ok(None);
        }
        let mut patches = Vec::new();
        let (source, syntax) = if cell.range.is_empty()
            && self
                .table_source_text(cell.source_range.clone())?
                .trim()
                .is_empty()
        {
            let gap = self.table_content_line(table)?.repeat(2);
            let mut text = String::new();
            protect_markdown_line_start(&self.table_literal_text(&edit.replacement), &mut text);
            (cell.source_range.clone(), format!("{gap}{text}{gap}"))
        } else {
            let nested_paragraph = cell
                .nested
                .as_ref()
                .and_then(|children| {
                    children.iter().find(|child| {
                        child.range.end + 1 == edit.range.start && edit.range.is_empty()
                    })
                })
                .and_then(|child| {
                    let start = child.source_range.end;
                    let wrapper = self.encoding().encode_fragment("<p></p>").ok()?;
                    let opening = self.encoding().encode_fragment("<p>").ok()?;
                    (self.state().source.bytes_in(start..start + wrapper.len())? == wrapper)
                        .then_some(start + opening.len())
                });
            let expanded;
            let edit = if !edit.range.is_empty() && !markdown {
                expanded =
                    super::super::source_edit::complete_contributors(self.projection(), edit)?;
                &expanded
            } else {
                edit
            };
            let source = if let Some(at) = nested_paragraph {
                at..at
            } else if edit.range.is_empty() && markdown {
                let at = self.markdown_cell_insertion_point(edit.range.start, affinity)?;
                at..at
            } else if edit.range.is_empty() {
                let at = super::super::source_edit::insertion_point(
                    self.projection(),
                    edit.range.start,
                    affinity,
                )
                .filter(|at| cell.source_range.contains(at) || *at == cell.source_range.end)
                .ok_or(DocumentError::AmbiguousProjection)?;
                at..at
            } else if !markdown {
                // A selection can cross inline wrappers. Replace the first
                // visible run and delete just the text of subsequent runs.
                let mut runs =
                    super::super::source_edit::visible_runs(self.projection(), &edit.range)?
                        .into_iter();
                let first = runs
                    .next()
                    .ok_or(DocumentError::AmbiguousProjection)?
                    .source;
                for run in runs {
                    if run.source.end > cell.source_range.end {
                        return Err(DocumentError::AmbiguousProjection.into());
                    }
                    patches.push(SourcePatch::primary(run.source, Vec::new()));
                }
                first
            } else {
                self.projection()
                    .source_range(edit.range.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?
            };
            if source.start < cell.source_range.start || source.end > cell.source_range.end {
                return Err(DocumentError::AmbiguousProjection.into());
            }
            if in_code {
                return self.table_code_breaks(&edit.range, source.start, &edit.replacement);
            }
            let text = if pre && !markdown {
                let line = self.table_content_line(table)?;
                let mut text = edit
                    .replacement
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('\n', &line);
                if edit.replacement.starts_with('\n')
                    && block.is_some_and(|b| b.range.start == local.start)
                {
                    // HTML ignores the initial LF after <pre>. A second
                    // physical line ending would terminate the HTML block.
                    let before = self.table_source_text(cell.source_range.start..source.start)?;
                    if html::tokenize(&before).last().is_some_and(|token| {
                        matches!(
                            &token.kind, html::TokenKind::Tag(tag) if tag.name == "pre" && !tag.end
                        )
                    }) {
                        text.insert_str(line.len(), "&#10;");
                    } else if before.ends_with(['\n', '\r']) {
                        text.replace_range(..line.len(), "&#10;");
                    }
                }
                text
            } else if markdown {
                self.table_literal_text(&edit.replacement)
            } else {
                self.html_cell_prose(cell, edit, &mut patches)?
            };
            (source, text)
        };
        patches.push(SourcePatch::primary(
            source,
            self.encoding().encode_fragment(&syntax)?,
        ));
        patches.sort_by_key(|patch| patch.range.start);
        Ok(Some(patches))
    }

    /// Visible characters and the structural separator between two cell
    /// paragraphs have different owners. Patch each contributor separately
    /// so an edit across styles cannot delete tags or a list container.
    fn join_cell_paragraphs(
        &self,
        cell: &MarkdownTableCell,
        edit: &TextEdit,
        blocks: &[crate::document::HtmlTableBlock],
    ) -> ResultOf<Option<Vec<SourcePatch>>> {
        use super::super::source_edit;
        use crate::document::HtmlTableBlockKind::{Item, Paragraph};

        let point = |at| {
            source_edit::insertion_point(self.projection(), cell.range.start + at, None)
                .filter(|p| (cell.source_range.start..=cell.source_range.end).contains(p))
                .ok_or(DocumentError::AmbiguousProjection)
        };
        let edit = source_edit::complete_contributors(self.projection(), edit)?;
        let mut patches = Vec::new();
        let markdown = blocks[0].markdown;
        let separators_only = edit.range.len() == blocks.len() - 1;
        let mut replacement = if markdown {
            if edit.replacement == " " && separators_only {
                " ".to_owned()
            } else {
                self.table_literal_text(&edit.replacement)
            }
        } else {
            self.html_cell_prose(cell, &edit, &mut patches)?
        };
        let mut close_span = false;
        for (i, block) in blocks.iter().enumerate() {
            let start = cell.range.start + block.range.start;
            let end = cell.range.start + block.range.end;
            let selected = edit.range.start.max(start)..edit.range.end.min(end);
            if !selected.is_empty() {
                for run in source_edit::visible_runs(self.projection(), &selected)? {
                    if run.source.start < cell.source_range.start
                        || run.source.end > cell.source_range.end
                    {
                        return Ok(None);
                    }
                    patches.push(SourcePatch::primary(
                        run.source,
                        self.encoding()
                            .encode_fragment(&std::mem::take(&mut replacement))?,
                    ));
                }
            }
            let Some(next) = blocks.get(i + 1) else {
                if close_span {
                    // The second paragraph's id now labels its surviving
                    // inline contents. Close the span *after* their styles.
                    let from = point(block.range.end)?;
                    // Bound the search at the following paragraph, if any.
                    let until = if block.range.end < cell.range.len() {
                        point(block.range.end + 1)?
                    } else {
                        cell.source_range.end
                    };
                    if from >= until {
                        return Ok(None);
                    }
                    let tail = self.table_source_text(from..until)?;
                    let Some(offset) = closing_paragraph_offset(&tail) else {
                        return Ok(None);
                    };
                    let at = from + self.encoding().encoded_text_len(&tail[..offset]);
                    patches.push(SourcePatch::primary(
                        at..at,
                        self.encoding().encode_fragment("</span>")?,
                    ));
                }
                break;
            };
            let gap = point(block.range.end)?..point(next.range.start)?;
            if gap.is_empty() {
                return Ok(None);
            }
            let raw = self.table_source_text(gap.clone())?;
            let element = match (block.kind, next.kind) {
                (Paragraph, Paragraph) => "p",
                (Item { ordered: a }, Item { ordered: b }) if a == b => "li",
                _ => return Ok(None),
            };
            // Only a bare separator gets replacement text here. Otherwise
            // the first selected text run supplies the replacement's style.
            let insert = if i == 0 && separators_only {
                replacement.as_str()
            } else {
                ""
            };
            let syntax = if markdown {
                let Some(syntax) = markdown_paragraph_join(&raw, block.kind, insert) else {
                    return Ok(None);
                };
                syntax
            } else {
                let Some((syntax, has_id)) = html_paragraph_join(&raw, element, insert, close_span)
                else {
                    return Ok(None);
                };
                close_span = has_id;
                syntax
            };
            // Keep the bytes of retained inline tags outside the patch.
            let old = self.encoding().encode_fragment(&raw)?;
            if self.state().source.bytes_in(gap.clone()).as_deref() != Some(old.as_slice()) {
                return Ok(None);
            }
            let prefix: usize = raw
                .chars()
                .zip(syntax.chars())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8())
                .sum();
            let suffix: usize = raw[prefix..]
                .chars()
                .rev()
                .zip(syntax[prefix..].chars().rev())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8())
                .sum();
            patches.push(SourcePatch::primary(
                gap.start + self.encoding().encoded_text_len(&raw[..prefix])
                    ..gap.end - self.encoding().encoded_text_len(&raw[raw.len() - suffix..]),
                self.encoding()
                    .encode_fragment(&syntax[prefix..syntax.len() - suffix])?,
            ));
        }
        patches.sort_by_key(|patch| patch.range.start);
        Ok(Some(patches))
    }

    /// A visible space can become collapsible when an edit exposes it at a
    /// line edge, including either side of <br>. Inspect only the two seams.
    fn html_cell_prose(
        &self,
        cell: &MarkdownTableCell,
        edit: &TextEdit,
        patches: &mut Vec<SourcePatch>,
    ) -> ResultOf<String> {
        let text = self.projection().text_tree();
        let byte = |at| {
            if cell.range.contains(&at) {
                text.byte_chunk_at(at).first().copied()
            } else {
                None
            }
        };
        let left = edit.range.start.checked_sub(1);
        let right = edit.range.end;
        let before = left.and_then(byte);
        let after = byte(right);
        let edge = |c| matches!(c, None | Some(b'\n'));
        let word = |c: Option<u8>| c.is_some_and(|b| !b.is_ascii_whitespace());
        let first = edit.replacement.bytes().next().or(after);
        let last = edit.replacement.bytes().next_back().or(before);
        let mut adjust =
            |at: usize, inner: Option<u8>, outer: Option<u8>, was_edge: bool| -> ResultOf<()> {
                if byte(at) != Some(b' ') {
                    return Ok(());
                }
                let source = self
                    .projection()
                    .source_range(at..at + 1)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let raw = self.table_source_text(source.clone())?;
                let syntax = if (edge(inner) || inner == Some(b' ') && edit.replacement.is_empty())
                    && raw.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
                {
                    "&#32;"
                } else if was_edge && word(outer) && word(inner) && raw == "&#32;" {
                    " "
                } else {
                    return Ok(());
                };
                patches.push(SourcePatch::primary(
                    source,
                    self.encoding().encode_fragment(syntax)?,
                ));
                Ok(())
            };
        if let Some(at) = left {
            adjust(
                at,
                first,
                at.checked_sub(1).and_then(byte),
                edge(byte(edit.range.start)),
            )?;
        }
        adjust(
            right,
            last,
            byte(right + 1),
            edge(right.checked_sub(1).and_then(byte)),
        )?;
        Ok(markdown_html_edit::raw_cell_html(
            &edit.replacement,
            self.encoding(),
            word(before),
            word(after),
        ))
    }
}

fn markdown_paragraph_join(
    gap: &str,
    kind: crate::document::HtmlTableBlockKind,
    insert: &str,
) -> Option<String> {
    use crate::document::HtmlTableBlockKind::{Item, Paragraph};
    let split = gap.find(['\n', '\r'])?;
    let (before, rest) = gap.split_at(split);
    let emphasis = ['*', '_', '~'];
    if !before.trim_matches(emphasis).is_empty() {
        return None;
    }
    let tail = rest.trim_start_matches(['\n', '\r', ' ', '\t']);
    let after = match kind {
        Paragraph => tail,
        Item { ordered } => {
            let (marker, text) = tail.split_once([' ', '\t'])?;
            let valid = if ordered {
                marker
                    .strip_suffix(['.', ')'])
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            } else {
                matches!(marker, "-" | "*" | "+")
            };
            if !valid {
                return None;
            }
            text.trim_start_matches([' ', '\t'])
        }
        _ => return None,
    };
    after
        .trim_matches(emphasis)
        .is_empty()
        .then(|| format!("{before}{insert}{after}"))
}

/// Only known, passive inline wrappers may straddle the structural tokens.
/// Whitespace with no visible contributor was suppressed at the old edges.
pub(super) fn join_inline(tag: &html::Tag) -> bool {
    matches!(
        tag.name.as_str(),
        "a" | "b"
            | "em"
            | "i"
            | "strong"
            | "s"
            | "u"
            | "sub"
            | "sup"
            | "span"
            | "code"
            | "del"
            | "ins"
            | "mark"
            | "strike"
            | "kbd"
    )
}

fn html_paragraph_join(
    gap: &str,
    element: &str,
    insert: &str,
    close_span: bool,
) -> Option<(String, bool)> {
    let mut closed = false;
    let mut opened = false;
    let mut has_id = false;
    let mut result = String::new();
    for token in html::tokenize(gap) {
        let raw = &gap[token.range];
        match token.kind {
            html::TokenKind::Text
                if raw
                    .bytes()
                    .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r')) => {}
            html::TokenKind::Tag(tag) if tag.name == element => {
                if !closed && tag.end && tag.attributes.is_empty() {
                    closed = true;
                    if close_span {
                        result.push_str("</span>");
                    }
                    result.push_str(insert);
                } else if closed && !opened && !tag.end {
                    opened = true;
                    if !tag.attributes.is_empty() {
                        // Retain an id with its original case, quotes and
                        // escaping. Other paragraph attributes may have
                        // block-specific meaning and cannot be transferred.
                        if element != "p"
                            || tag.attributes.len() != 1
                            || tag.attribute("id")?.is_empty()
                        {
                            return None;
                        }
                        result.push_str("<span");
                        result.push_str(&raw[2..]);
                        has_id = true;
                    }
                } else {
                    return None;
                }
            }
            html::TokenKind::Tag(tag)
                if join_inline(&tag) && (tag.end && !closed || !tag.end && opened) =>
            {
                result.push_str(raw);
            }
            _ => return None,
        }
    }
    opened.then_some((result, has_id))
}

fn closing_paragraph_offset(tail: &str) -> Option<usize> {
    for token in html::tokenize(tail) {
        match token.kind {
            html::TokenKind::Tag(tag) if tag.end && tag.name == "p" => {
                return Some(token.range.start)
            }
            html::TokenKind::Tag(tag) if tag.end && join_inline(&tag) => {}
            html::TokenKind::Text if tail[token.range].trim().is_empty() => {}
            _ => return None,
        }
    }
    None
}

impl Document {
    pub(crate) fn html_cell_literal(&self, text: &str) -> String {
        markdown_html_edit::raw_cell_html(text, self.encoding(), false, false)
    }

    pub(crate) fn raw_table_prose(&self, range: &Range<usize>) -> bool {
        let Some((table, true)) = self
            .projection()
            .table_at(range.start)
            .and_then(|root| root.at_offset_with_editability(range.start, None))
        else {
            return false;
        };
        let Some((_, cell)) = table.cell_at(range.start) else {
            return false;
        };
        let Some(meta) = &cell.html else {
            return false;
        };
        if range.end > cell.range.end || cell.missing || cell.range.is_empty() {
            return false;
        }
        let local = range.start - cell.range.start..range.end - cell.range.start;
        !meta.markdown_at(local.clone())
            && (meta.blocks.is_empty()
                || meta
                    .blocks
                    .get(meta.blocks.partition_point(|b| b.range.end < local.start))
                    .is_some_and(|b| {
                        !b.markdown
                            && b.kind != crate::document::HtmlTableBlockKind::Code
                            && b.range.start <= local.start
                            && local.end <= b.range.end
                    }))
    }
}
