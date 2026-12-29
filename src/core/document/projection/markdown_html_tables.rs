//! HTML grids in Markdown. The block grammar determines which tags are raw
//! HTML. HTML tree construction determines group and cell ownership. Source
//! ranges always point into the original document, even in reordered groups.
use super::*;
use crate::document::{
    html::{self, Tag, TokenKind},
    html5_tree,
    markdown_syntax::{BlockRole, Blocks},
    markdown_tables::HtmlCellMerge,
    HtmlTable, HtmlTableBlock, HtmlTableBlockKind, HtmlTableCell, HtmlTableRow, MarkdownTable,
    MarkdownTableCell, MarkdownTableRow, MarkdownTableSourceRow, TableAlignment,
    TableVerticalAlignment, TableWidth,
};

use crate::document::{MAX_HTML_TABLE_BYTES as MAX_BYTES, MAX_HTML_TABLE_SLOTS as MAX_SLOTS};

struct Mark {
    tag: Tag,
    range: Range<usize>,
}

fn structural(name: &str) -> bool {
    matches!(
        name,
        "table" | "thead" | "tbody" | "tfoot" | "tr" | "th" | "td" | "caption" | "colgroup" | "col"
    )
}

/// Gather only tag tokens admitted by the Markdown grammar. In particular
/// `</td>` in a fenced example between HTML blocks cannot close a cell.
fn marks(input: &NormalizedText, syntax: &Blocks, start: usize) -> Option<(usize, Vec<Mark>)> {
    let mut marks = Vec::new();
    let mut cells = Vec::new();
    let first = syntax
        .blocks
        .partition_point(|block| block.range.end <= start);
    let mut recovery = None;
    'blocks: for block in &syntax.blocks[first..] {
        if block.range.end.saturating_sub(start) > MAX_BYTES {
            break;
        }
        if !matches!(block.role, BlockRole::Html) {
            continue;
        }
        let lo = input.normalized_at(block.range.start);
        let hi = input.normalized_at(block.range.end);
        for token in html::tokenize(&input.text[lo..hi]) {
            let TokenKind::Tag(tag) = token.kind else {
                continue;
            };
            if !structural(&tag.name) {
                continue;
            }
            match tag.name.as_str() {
                "table" if tag.end => {
                    cells.pop()?;
                }
                // An open grid outside a cell ends at the next independent
                // HTML block starting a table. Never scan every later block
                // again for each unmatched opener. Within one block the tree
                // builder recovers adjacent grids together.
                "table" if cells.as_slice() == [false] && block.range.start > start => {
                    break 'blocks;
                }
                "table" if cells.last() != Some(&false) => {
                    if cells.len() >= 16 {
                        return None;
                    }
                    cells.push(false);
                }
                "td" | "th" | "caption" => {
                    if let Some(cell) = cells.last_mut() {
                        *cell = !tag.end;
                    }
                }
                "tr" | "thead" | "tbody" | "tfoot" => {
                    if let Some(cell) = cells.last_mut() {
                        *cell = false;
                    }
                }
                _ => {}
            }
            if marks.len() > MAX_SLOTS * 4 {
                return None;
            }
            marks.push(Mark {
                tag,
                range: lo + token.range.start..lo + token.range.end,
            });
        }
        if cells.is_empty() {
            return (!marks.is_empty()).then_some((block.range.end, marks));
        }
        // Without a matching close, recover only the first raw HTML block.
        // A later Markdown paragraph or independent grid is not cell data.
        recovery.get_or_insert((block.range.end, marks.len()));
    }
    let (end, count) = recovery?;
    marks.truncate(count);
    Some((end, marks))
}

struct Element {
    tag: Tag,
    opening: Range<usize>,
    closing: Range<usize>,
    children: Vec<Element>,
}
impl Element {
    fn body(&self) -> Range<usize> {
        self.opening.end..self.closing.start
    }
    fn whole(&self) -> Range<usize> {
        self.opening.start..self.closing.end
    }
    fn authored(&self) -> bool {
        !self.opening.is_empty() && !self.closing.is_empty()
    }
}

/// Send the structural tokens to the existing WHATWG tree builder. Cell
/// contents are projected from their own source below. This avoids making a
/// second per-scalar DOM copy of long prose or parsing Markdown as markup.
fn tree(marks: Vec<Mark>, end: usize) -> Option<Vec<Element>> {
    let mut skeleton = String::new();
    for mark in &marks {
        skeleton.push('<');
        if mark.tag.end {
            skeleton.push('/');
        }
        skeleton.push_str(&mark.tag.name);
        skeleton.push('>');
    }
    let mut rendered = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    let mut source = marks.into_iter().peekable();
    for token in html5_tree::tokens(&skeleton) {
        let TokenKind::Tag(tag) = token.kind else {
            continue;
        };
        if !structural(&tag.name) {
            continue;
        }
        let matches = source
            .peek()
            .is_some_and(|mark| mark.tag.name == tag.name && mark.tag.end == tag.end);
        let Mark { tag, range } = if matches {
            source.next()?
        } else {
            // An omitted end tag closes immediately before the following
            // structural tag, including any preceding character data.
            let point = source.peek().map_or(end, |mark| mark.range.start);
            Mark {
                tag,
                range: point..point,
            }
        };
        if !tag.end {
            if stack.len() > 64 {
                return None;
            }
            stack.push(Element {
                tag,
                opening: range,
                closing: 0..0,
                children: Vec::new(),
            });
        } else {
            let mut node = stack.pop()?;
            if node.tag.name != tag.name || node.opening.end > range.start {
                return None;
            }
            node.closing = range;
            if let Some(parent) = stack.last_mut() {
                parent.children.push(node);
            } else {
                rendered.push(node);
            }
        }
    }
    (stack.is_empty() && source.next().is_none()).then_some(rendered)
}

fn integer(value: &str) -> Option<u32> {
    let value = value.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let value = value.strip_prefix('+').unwrap_or(value);
    let digits = value.bytes().take_while(u8::is_ascii_digit);
    value.as_bytes().first()?.is_ascii_digit().then(|| {
        digits.fold(0u32, |v, ch| {
            v.saturating_mul(10).saturating_add(u32::from(ch - b'0'))
        })
    })
}
fn dimension(tag: &Tag, name: &str) -> Option<u32> {
    let value = tag.attribute(name)?.trim();
    let pixels = value
        .split_at_checked(value.len().saturating_sub(2))
        .filter(|(_, unit)| unit.eq_ignore_ascii_case("px"))
        .map_or(value, |(number, _)| number);
    pixels.parse::<u32>().ok().filter(|&n| n > 0)
}
fn width(tag: &Tag) -> Option<TableWidth> {
    let value = tag.attribute("width")?.trim();
    if let Some(percent) = value.strip_suffix('%') {
        if !percent.bytes().all(|ch| ch.is_ascii_digit() || ch == b'.') {
            return None;
        }
        let n = (percent.parse::<f64>().ok()? * 1_000_000.).round();
        (n.is_finite() && n > 0.).then_some(TableWidth::PercentMillionths(n as u32))
    } else {
        dimension(tag, "width").map(TableWidth::Pixels)
    }
}
fn alignment(tag: &Tag) -> Option<TableAlignment> {
    match tag.attribute("align")?.trim().to_ascii_lowercase().as_str() {
        "center" => Some(TableAlignment::Center),
        "right" => Some(TableAlignment::Right),
        "left" => Some(TableAlignment::Left),
        _ => None,
    }
}
fn direction(tag: &Tag) -> Option<crate::document::WritingDirection> {
    use crate::document::WritingDirection;
    match tag.attribute("dir")?.trim().to_ascii_lowercase().as_str() {
        "rtl" => Some(WritingDirection::RightToLeft),
        "ltr" => Some(WritingDirection::LeftToRight),
        "auto" => Some(WritingDirection::Natural),
        _ => None,
    }
}
fn vertical(tag: &Tag) -> Option<TableVerticalAlignment> {
    match tag
        .attribute("valign")?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "top" => Some(TableVerticalAlignment::Top),
        "bottom" => Some(TableVerticalAlignment::Bottom),
        "baseline" => Some(TableVerticalAlignment::Baseline),
        "middle" => Some(TableVerticalAlignment::Middle),
        _ => None,
    }
}

fn merge_role(tag: &Tag, body: &str) -> HtmlCellMerge {
    // The menu and transaction must agree without re-tokenizing selected cells.
    let mut names = std::collections::HashSet::new();
    if tag.attributes.len() > 1 && tag.attributes.iter().any(|(key, _)| !names.insert(key)) {
        return HtmlCellMerge::Never;
    }
    if tag
        .attribute("id")
        .is_some_and(|id| id.is_empty() || id.bytes().any(|b| b.is_ascii_whitespace() || b == 0))
    {
        return HtmlCellMerge::Never;
    }
    if tag.attributes.iter().any(|(key, _)| {
        !matches!(
            key.as_str(),
            "rowspan" | "colspan" | "align" | "valign" | "width" | "height" | "nowrap" | "id"
        )
    }) || body.contains("<!--")
    {
        return HtmlCellMerge::FirstOnly;
    }
    HtmlCellMerge::Either
}

struct Cell {
    info: HtmlTableCell,
    body: Range<usize>,
    nested: Vec<Grid>,
}
struct Row {
    info: HtmlTableRow,
    body: Range<usize>,
    whole: Range<usize>,
    cells: Vec<Cell>,
}
struct Grid {
    info: HtmlTable,
    whole: Range<usize>,
    prelude: Vec<Range<usize>>,
    caption: Option<Range<usize>>,
    rows: Vec<Row>,
    columns: Vec<TableAlignment>,
}

fn raw_blocks(input: &NormalizedText, syntax: &Blocks, range: Range<usize>) -> Vec<Range<usize>> {
    let source = input.source_at(range.start)..input.source_at(range.end);
    let first = syntax
        .blocks
        .partition_point(|block| block.range.end <= source.start);
    syntax.blocks[first..]
        .iter()
        .take_while(|block| block.range.start < source.end)
        .filter(|block| matches!(block.role, BlockRole::Html))
        .map(|block| {
            input.normalized_at(block.range.start).max(range.start)
                ..input.normalized_at(block.range.end).min(range.end)
        })
        .filter(|part| !part.is_empty())
        .collect()
}

impl Grid {
    fn new(
        table: &Element,
        input: &NormalizedText,
        syntax: &Blocks,
        budget: &mut usize,
    ) -> Option<Self> {
        if table.tag.name != "table" || table.opening.is_empty() {
            return None;
        }
        let mut grid = Grid {
            info: HtmlTable {
                rtl: table
                    .tag
                    .attribute("dir")
                    .is_some_and(|v| v.eq_ignore_ascii_case("rtl")),
                centered: alignment(&table.tag) == Some(TableAlignment::Center),
                editable: table.authored(),
                isolated_rows: false,
                exit_offset: 0,
                inside_details: false,
                caption_back: None,
                caption_body: None,
                footer_start: None,
                empty_body_end: None,
                prelude_len: 0,
                column_groups: Vec::new(),
            },
            whole: table.whole(),
            prelude: Vec::new(),
            caption: None,
            rows: Vec::new(),
            columns: Vec::new(),
        };
        let mut groups = Vec::new();
        let mut seen_header = false;
        let mut seen_footer = false;
        let mut cursor = table.opening.end;
        for (group_id, group) in table.children.iter().enumerate() {
            grid.gap(input, cursor..group.opening.start);
            cursor = group.closing.end;
            match group.tag.name.as_str() {
                "caption" => {
                    grid.caption = Some(group.body());
                    grid.prelude.push(group.body());
                    continue;
                }
                "colgroup" | "col" => {
                    // GitHub ignores column sizing, but scope=colgroup needs
                    // these boundaries. No slots are allocated from a hint.
                    let span = |column: &Element| {
                        column
                            .tag
                            .attribute("span")
                            .and_then(integer)
                            .unwrap_or(1)
                            .clamp(1, 1000) as usize
                    };
                    let count = if group.children.is_empty() {
                        span(group)
                    } else {
                        group.children.iter().map(span).sum()
                    };
                    let first = grid.info.column_groups.last().map_or(0, |range| range.end);
                    grid.info
                        .column_groups
                        .push(first..first.checked_add(count)?);
                    continue;
                }
                "thead" | "tbody" | "tfoot" => {}
                _ => return None,
            }
            let head = group.tag.name == "thead" && !seen_header;
            let foot = group.tag.name == "tfoot" && !seen_footer;
            if foot {
                grid.info.footer_start = Some(
                    input.source_at(group.opening.start) - input.source_at(table.opening.start),
                );
            }
            if group.tag.name == "tbody" {
                grid.info.empty_body_end =
                    (group.children.is_empty() && group.authored()).then(|| {
                        input.source_at(group.closing.start) - input.source_at(table.opening.start)
                    });
            }
            seen_header |= head;
            seen_footer |= foot;
            groups.push((group_id, group, head, foot));
        }
        grid.gap(input, cursor..table.closing.start);
        groups.sort_by_key(|(_, _, head, foot)| {
            if *head {
                0
            } else if *foot {
                2
            } else {
                1
            }
        });
        let total = groups
            .iter()
            .map(|(_, group, ..)| group.children.len())
            .sum::<usize>();
        if total == 0 || total > MAX_SLOTS {
            return None;
        }
        for (group_id, group, head, foot) in groups {
            // A single active interval per covered column suffices. Never
            // allocate from an authored rowspan or from a span product.
            let mut occupied = vec![];
            let group_end = grid.rows.len() + group.children.len();
            let mut group_cursor = group.opening.end;
            for tr in &group.children {
                if tr.tag.name != "tr" {
                    return None;
                }
                grid.gap(input, group_cursor..tr.opening.start);
                group_cursor = tr.closing.end;
                // Explicit starts delimit source even when an optional end
                // tag is omitted. An implied row has no such boundary.
                grid.info.editable &= !tr.opening.is_empty();
                let row = grid.rows.len();
                let mut cells = Vec::new();
                let mut column = 0usize;
                let mut row_cursor = tr.opening.end;
                for cell in &tr.children {
                    if !matches!(cell.tag.name.as_str(), "th" | "td") {
                        return None;
                    }
                    grid.gap(input, row_cursor..cell.opening.start);
                    row_cursor = cell.closing.end;
                    grid.info.editable &= !cell.opening.is_empty();
                    while occupied.get(column).is_some_and(|&end| end > row) {
                        column += 1;
                    }
                    let span = cell
                        .tag
                        .attribute("rowspan")
                        .and_then(integer)
                        .unwrap_or(1)
                        .min(65534) as usize;
                    let rowspan = if span == 0 {
                        group_end - row
                    } else {
                        span.min(group_end - row)
                    };
                    let colspan = cell
                        .tag
                        .attribute("colspan")
                        .and_then(integer)
                        .unwrap_or(1)
                        .clamp(1, 1000) as usize;
                    let mut next = column.checked_add(colspan)?;
                    if next > MAX_SLOTS / total {
                        return None;
                    }
                    if occupied.len() < next {
                        occupied.resize(next, 0usize);
                    }
                    // Keep both origins visible on a model error. Clip the
                    // later rectangle at the first covered slot for display
                    // only. The ambiguous grid cannot be edited in Preview.
                    if let Some(free) = occupied[column..next].iter().position(|&end| end > row) {
                        grid.info.editable = false;
                        next = column + free;
                    }
                    let colspan = next - column;
                    occupied[column..next].fill(row + rowspan);
                    let authored_alignment = alignment(&cell.tag);
                    let alignment = authored_alignment
                        .or_else(|| alignment(&tr.tag))
                        .or_else(|| alignment(&group.tag))
                        .unwrap_or_default();
                    let vertical = [&cell.tag, &tr.tag, &group.tag]
                        .into_iter()
                        .find_map(vertical)
                        .unwrap_or_default();
                    let raw = raw_blocks(input, syntax, cell.body());
                    let markdown = !input.text[cell.body()].trim().is_empty()
                        && raw
                            .iter()
                            .all(|range| input.text[range.clone()].trim().is_empty());
                    let info = HtmlTableCell {
                        row,
                        column,
                        colspan,
                        rowspan,
                        alignment,
                        authored_alignment: authored_alignment.unwrap_or_default(),
                        vertical,
                        direction: [&cell.tag, &tr.tag, &group.tag, &table.tag]
                            .into_iter()
                            .find_map(direction),
                        markdown,
                        header: cell.tag.name == "th",
                        row_header: false,
                        blocks: Arc::default(),
                        scope: cell
                            .tag
                            .attribute("scope")
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|scope| {
                                matches!(scope.as_str(), "col" | "colgroup" | "row" | "rowgroup")
                            })
                            .map(Arc::from),
                        id: cell
                            .tag
                            .attribute("id")
                            .filter(|id| !id.is_empty())
                            .map(Arc::from),
                        headers: cell.tag.attribute("headers").map(Arc::from),
                        merge: merge_role(&cell.tag, &input.text[cell.body()]),
                        width: width(&cell.tag),
                        height: dimension(&cell.tag, "height"),
                        nowrap: cell.tag.attribute("nowrap").is_some(),
                        opening: input.source_hull(&cell.opening)?,
                        element: input.source_hull(&cell.whole())?,
                    };
                    let nested = cell
                        .children
                        .iter()
                        .map(|child| Grid::new(child, input, syntax, budget))
                        .collect::<Option<Vec<_>>>()?;
                    grid.info.editable &= nested.iter().all(|child| child.info.editable);
                    cells.push(Cell {
                        nested,
                        info,
                        body: cell.body(),
                    });
                    column = next;
                    if grid.columns.len() < next {
                        grid.columns.resize(next, TableAlignment::Unspecified);
                    }
                }
                grid.gap(input, row_cursor..tr.closing.start);
                grid.rows.push(Row {
                    info: HtmlTableRow {
                        group: group_id,
                        head,
                        foot,
                        height: dimension(&tr.tag, "height"),
                    },
                    body: tr.body(),
                    whole: tr.whole(),
                    cells,
                });
            }
            grid.gap(input, group_cursor..group.closing.start);
        }
        // A writer who has only started the first cell still needs the
        // editable literal fragment. Recover an unclosed table only once a
        // closing tag or the next origin establishes a real cell boundary.
        if grid.columns.is_empty()
            || !table.authored()
                && !grid
                    .rows
                    .iter()
                    .flat_map(|row| &row.cells)
                    .any(|cell| cell.body.end < table.closing.start)
        {
            return None;
        }
        *budget = budget.checked_sub(total * grid.columns.len())?;
        grid.infer_alignments();
        Some(grid)
    }

    fn gap(&mut self, input: &NormalizedText, range: Range<usize>) {
        if !range.is_empty() && !input.text[range.clone()].trim().is_empty() {
            // Text directly in a row/group is foster-parented before the grid.
            self.info.editable = false;
            self.prelude.push(range);
        }
    }

    fn infer_alignments(&mut self) {
        // A header follows only data below it. Keep the agreement per column
        // while walking upward, including the columns covered by data spans.
        let mut data = vec![None; self.columns.len()];
        for row in self.rows.iter_mut().rev() {
            let labels = !row.info.head && row.cells.iter().any(|c| !c.info.header);
            for cell in &mut row.cells {
                let info = &mut cell.info;
                let columns = &mut data[info.column..info.column + info.colspan];
                if info.header {
                    let column_header = match info.scope.as_deref() {
                        Some("row" | "rowgroup") => false,
                        Some("col" | "colgroup") => true,
                        _ => !labels,
                    };
                    info.row_header = !column_header;
                    if column_header
                        && info.alignment == TableAlignment::Unspecified
                        && columns.iter().all(|&v| v == columns[0])
                    {
                        info.alignment = columns[0].unwrap_or_default();
                    }
                } else {
                    for slot in columns {
                        *slot = Some(match *slot {
                            Some(value) if value != info.alignment => TableAlignment::Unspecified,
                            _ => info.alignment,
                        });
                    }
                }
            }
        }
        for (dest, value) in self.columns.iter_mut().zip(data) {
            *dest = value.unwrap_or_default();
        }
    }
}

fn trim(input: &NormalizedText, mut range: Range<usize>) -> Range<usize> {
    let text = &input.text[range.clone()];
    let body = text.trim_start_matches([' ', '\t', '\n', '\r']);
    range.start += text.len() - body.len();
    range.end = range.start + body.trim_end_matches([' ', '\t', '\n', '\r']).len();
    range
}

impl MarkdownBuilder<'_> {
    fn grid_boundary(&mut self, hard: &mut Vec<usize>) {
        hard.push(self.output.len());
        self.output.push('\n');
    }

    fn grid_content(
        &mut self,
        body: Range<usize>,
        hard: &mut Vec<usize>,
        blocks: &mut Vec<HtmlTableBlock>,
    ) {
        let mut cursor = body.start;
        let start = self.output.len();
        let raw = raw_blocks(self.input, self.source_syntax, body.clone());
        for region in raw.into_iter().chain(std::iter::once(body.end..body.end)) {
            let markdown = trim(self.input, cursor..region.start);
            if !markdown.is_empty() {
                if self.output.len() > start {
                    self.grid_boundary(hard);
                }
                // Use the whole document's block classification and references.
                // The already-cooked slice retains physical source coordinates
                // and cannot start front matter or consume a sibling table.
                let value = &self.source_text[markdown.clone()];
                if self.in_table
                    || (!value.contains('\n')
                        && !value.starts_with(['#', '-', '+', '*', '>', '~', '`'])
                        && !value.as_bytes()[0].is_ascii_digit()
                        && self.source_syntax.code.is_empty())
                {
                    let first = self.output.len();
                    self.parse_inline(markdown.start, markdown.end);
                    blocks.push(HtmlTableBlock {
                        range: first..self.output.len(),
                        kind: HtmlTableBlockKind::Paragraph,
                        markdown: true,
                    });
                } else {
                    let fragment = markdown_html::fragment(self.input, markdown);
                    let content = project_markdown_lines(
                        &fragment,
                        self.revision,
                        fragment.first_unit().unwrap().source.start,
                        fragment.last_unit().unwrap().source.end,
                        self.source_syntax,
                        MarkdownBlockContext {
                            in_cell: true,
                            ..self.block_context
                        },
                    );
                    self.emit_cell_fragment(content, true, hard, blocks);
                }
            }
            cursor = region.end;
            let html = trim(self.input, region);
            if html.is_empty() {
                continue;
            }
            if self.output.len() > start {
                self.grid_boundary(hard);
            }
            if !self.source_text[html.clone()]
                .bytes()
                .any(|b| matches!(b, b'<' | b'&' | b'\r' | b'\n' | b'\t'))
                && !self.source_text[html.clone()].contains("  ")
            {
                let first = self.output.len();
                self.emit_range(html.start, html.end);
                if first != start || cursor < body.end {
                    blocks.push(HtmlTableBlock {
                        range: first..self.output.len(),
                        kind: HtmlTableBlockKind::Paragraph,
                        markdown: false,
                    });
                }
                continue;
            }
            let fragment = markdown_html::block(self.input, html, self.revision);
            self.emit_cell_fragment(fragment, false, hard, blocks);
        }
    }

    fn emit_cell_fragment(
        &mut self,
        fragment: FormattedDocument,
        markdown: bool,
        hard: &mut Vec<usize>,
        blocks: &mut Vec<HtmlTableBlock>,
    ) {
        let offset = self.output.len();
        for block in fragment.blocks() {
            let kind = if block.style.is_code_block() {
                HtmlTableBlockKind::Code
            } else {
                match block.kind {
                    BlockKind::Heading(level) => HtmlTableBlockKind::Heading(level),
                    BlockKind::ListItem { ordered, .. } => HtmlTableBlockKind::Item { ordered },
                    _ if block.quote_depth > 0 => HtmlTableBlockKind::Quote,
                    _ => HtmlTableBlockKind::Paragraph,
                }
            };
            blocks.push(HtmlTableBlock {
                range: offset + block.range.start..offset + block.range.end,
                kind,
                markdown,
            });
        }
        self.inline_references.extend(
            fragment
                .inline_references_for_region(&(0..fragment.text_len()))
                .into_iter()
                .map(|mut reference| {
                    reference.range = offset + reference.range.start..offset + reference.range.end;
                    reference
                }),
        );
        fragment.text_tree().append_all_to(&mut self.output);
        for mut span in fragment.provenance() {
            span.formatted = offset + span.formatted.start..offset + span.formatted.end;
            self.push_provenance(span);
        }
        for mut span in fragment.style_spans().iter().cloned() {
            span.range = offset + span.range.start..offset + span.range.end;
            // Markdown code spans already carry both the semantic marker
            // used for editing and the named style used by the cascade.
            // Passive HTML supplies only the named style.
            if !markdown
                && matches!(&span.application, StyleApplication::Named(id) if id.0 == "Code")
            {
                self.styles.push(StyleSpan {
                    range: span.range.clone(),
                    application: StyleApplication::Semantic(SemanticInlineStyle::Code),
                });
            }
            self.styles.push(span);
        }
        self.inline_images.extend(
            fragment
                .inline_images_for_region(&(0..fragment.text_len()))
                .into_iter()
                .map(|mut image| {
                    image.range = offset + image.range.start..offset + image.range.end;
                    image
                }),
        );
        for index in 0..fragment.hard_line_count().saturating_sub(1) {
            hard.push(offset + fragment.hard_line_range(index).unwrap().end);
        }
    }

    fn grid_prose(
        &mut self,
        range: Range<usize>,
        kind: BlockKind,
        quote_depth: usize,
        hard: &mut Vec<usize>,
    ) {
        let range = trim(self.input, range);
        if range.is_empty() {
            return;
        }
        let start = self.output.len();
        self.grid_content(range, hard, &mut Vec::new());
        if start == self.output.len() {
            return;
        }
        let mut block = Block::new(0, start..self.output.len(), kind, "Paragraph".into(), None);
        block.quote_depth = quote_depth;
        block.markdown_html = true;
        self.blocks.push(block);
        self.grid_boundary(hard);
    }

    fn grid(
        &mut self,
        grid: Grid,
        kind: BlockKind,
        quote_depth: usize,
        hard: &mut Vec<usize>,
    ) -> MarkdownTable {
        let prelude_start = self.output.len();
        let mut caption_range = None;
        for caption in grid.prelude {
            let start = self.output.len();
            let is_caption = grid.caption.as_ref() == Some(&caption);
            self.grid_prose(caption, kind.clone(), quote_depth, hard);
            if is_caption && self.output.len() > start {
                caption_range = Some(start..self.output.len() - 1);
            }
        }
        let mut table = MarkdownTable {
            id: 0,
            range: self.output.len()..self.output.len(),
            source_range: self.input.source_at(grid.whole.start)
                ..self.input.source_at(grid.whole.end),
            columns: grid.columns,
            rows: Default::default(),
            source_rows: Default::default(),
            html: Some(grid.info),
        };
        let html = table.html.as_mut().unwrap();
        html.prelude_len = table.range.start - prelude_start;
        if let Some(body) = grid.caption {
            let base = table.source_range.start;
            html.caption_body = Some(
                self.input.source_at(body.start) - base..self.input.source_at(body.end) - base,
            );
        }
        if let Some(range) = caption_range {
            table.set_caption_range(range);
        }
        let mut active: Vec<Option<HtmlTableCell>> = vec![None; table.columns.len()];
        let mut emitted = false;
        for (index, row) in grid.rows.into_iter().enumerate() {
            if emitted && !row.cells.is_empty() {
                self.grid_boundary(hard);
            }
            let row_start = self.output.len();
            let mut cells = Vec::with_capacity(table.columns.len());
            let mut source_cells = Vec::with_capacity(row.cells.len());
            let mut origins = row.cells.into_iter().peekable();
            let mut boundary = self.input.source_at(row.body.start);
            for column in 0..table.columns.len() {
                let next = origins.next_if(|cell| cell.info.column == column);
                let missing = next.is_none();
                if !missing && !source_cells.is_empty() {
                    self.grid_boundary(hard);
                }
                let start = self.output.len();
                let mut nested = None;
                self.inline_pairs.clear();
                self.first_inline_source = None;
                let (source_range, html) = if let Some(cell) = next {
                    let mut info = cell.info;
                    source_cells.push(info.element.clone());
                    let source = info.opening.end..self.input.source_at(cell.body.end);
                    let mut content_blocks = Vec::new();
                    let contributors = self.provenance.mark(&self.output);
                    nested =
                        self.cell_with_children(cell.body, cell.nested, hard, &mut content_blocks);
                    for block in &mut content_blocks {
                        block.range = block.range.start - start..block.range.end - start;
                    }
                    if !content_blocks.is_empty() {
                        info.blocks = content_blocks.into();
                    }
                    // An empty wrapper or nested cell may already own the caret.
                    // A later seed at the cell opening would move typing outside it.
                    if start == self.output.len()
                        && !self
                            .provenance
                            .indivisible_since(contributors)
                            .any(|span| span.formatted == (start..start) && span.source.is_empty())
                    {
                        let point = source.start;
                        self.push_provenance(ProvenanceSpan {
                            formatted: start..start,
                            source: point..point,
                        });
                    }
                    boundary = info.element.end;
                    if info.colspan > 1 || info.rowspan > 1 {
                        active[column..column + info.colspan].fill(Some(info.clone()));
                    }
                    (source, Some(Box::new(info)))
                } else {
                    let origin = active[column]
                        .as_ref()
                        .filter(|c| c.row + c.rowspan > index);
                    (boundary..boundary, origin.cloned().map(Box::new))
                };
                let range = start..self.output.len();
                if !missing {
                    let style = if html.as_ref().is_some_and(|c| c.header) {
                        StyleId::TABLE_HEADER
                    } else {
                        StyleId::TABLE_CELL
                    };
                    let mut kind = kind.clone();
                    if emitted {
                        if let BlockKind::ListItem {
                            item_start,
                            container_start,
                            ..
                        } = &mut kind
                        {
                            *item_start = false;
                            *container_start = false;
                        }
                    }
                    let formatting = html.as_ref().and_then(|c| c.direction).and_then(|dir| {
                        BlockDirectFormatting::shared(
                            BlockProperties {
                                base_direction: Some(dir),
                                ..Default::default()
                            },
                            CharacterProperties {
                                direction: Some(dir),
                                ..Default::default()
                            },
                        )
                    });
                    let mut block = Block::new(0, range.clone(), kind, style.into(), formatting);
                    block.quote_depth = quote_depth;
                    block.markdown_html = !html.as_ref().is_some_and(|c| c.markdown);
                    if self.inline_paragraph_start == start
                        && !self.inline_pairs.is_empty()
                        && html
                            .as_ref()
                            .is_some_and(|c| c.blocks.len() == 1 && c.blocks[0].markdown)
                    {
                        let body = self.first_inline_source.unwrap_or(source_range.start).min(
                            self.inline_pairs
                                .iter()
                                .map(|pair| pair.opening.start)
                                .min()
                                .unwrap(),
                        );
                        self.install_inline_syntax(&mut block, body, None, 0);
                    }
                    self.blocks.push(block);
                    emitted = true;
                }
                cells.push(MarkdownTableCell {
                    id: 0,
                    range,
                    source_range,
                    missing,
                    html,
                    nested,
                });
            }
            let range = row_start..self.output.len();
            let source_range =
                self.input.source_at(row.whole.start)..self.input.source_at(row.whole.end);
            let source_body =
                self.input.source_at(row.body.start)..self.input.source_at(row.body.end);
            table.source_rows.push(MarkdownTableSourceRow {
                range: range.clone(),
                source_range: source_range.clone(),
                source_body,
                source_cells,
                delimiter: false,
            });
            table.rows.push(MarkdownTableRow {
                id: 0,
                range,
                source_range,
                cells,
                html: Some(row.info),
            });
        }
        table.range.end = self.output.len();
        table
    }
}

pub(super) fn project(
    builder: &mut MarkdownBuilder<'_>,
    source_start: usize,
    kind: BlockKind,
    quote_depth: usize,
    hard: &mut Vec<usize>,
    tables: &mut Vec<MarkdownTable>,
) -> Option<usize> {
    let input = builder.input;
    let (end, marks) = marks(input, builder.source_syntax, source_start)?;
    let elements = tree(marks, input.normalized_at(end))?;
    // A caption without a grid is an ordinary visible paragraph. Do not
    // manufacture an editable table slot, or swallow unmatched prose.
    if let [table] = elements.as_slice() {
        if table.authored()
            && table.tag.name == "table"
            && trim(
                input,
                input.normalized_at(source_start)..table.opening.start,
            )
            .is_empty()
            && trim(input, table.closing.end..input.normalized_at(end)).is_empty()
        {
            let body = match table.children.as_slice() {
                [caption]
                    if caption.tag.name == "caption"
                        && trim(input, table.opening.end..caption.opening.start).is_empty()
                        && trim(input, caption.closing.end..table.closing.start).is_empty() =>
                {
                    Some(caption.body())
                }
                [] if trim(input, table.body()).is_empty() => Some(table.body()),
                _ => None,
            };
            if let Some(body) = body {
                let start = builder.output.len();
                builder.grid_content(body, hard, &mut Vec::new());
                let mut block = Block::new(
                    0,
                    start..builder.output.len(),
                    kind,
                    "Paragraph".into(),
                    None,
                );
                block.quote_depth = quote_depth;
                block.markdown_html = true;
                builder.blocks.push(block);
                return Some(end);
            }
        }
    }
    let mut budget = MAX_SLOTS;
    let grids = elements
        .iter()
        .map(|element| Grid::new(element, input, builder.source_syntax, &mut budget))
        .collect::<Option<Vec<_>>>()?;
    if grids.is_empty() {
        return None;
    }
    let single = grids.len() == 1;
    let mut cursor = input.normalized_at(source_start);
    let mut previous = false;
    for mut grid in grids {
        grid.info.isolated_rows = single
            && grid.whole.start == cursor
            && matches!(
                &input.text[grid.whole.end..input.normalized_at(end)],
                "" | "\n"
            )
            && grid.prelude.is_empty()
            && grid
                .rows
                .windows(2)
                .all(|pair| pair[0].whole.end <= pair[1].whole.start);
        if previous {
            builder.grid_boundary(hard);
        }
        builder.grid_prose(cursor..grid.whole.start, kind.clone(), quote_depth, hard);
        cursor = grid.whole.end;
        tables.push(builder.grid(grid, kind.clone(), quote_depth, hard));
        previous = true;
    }
    let mut tail = trim(input, cursor..input.normalized_at(end));
    let mut end = end;
    // A blank line can put closing wrappers in their own HTML block.
    // Only cross that separator for a block made entirely of such tags.
    if tail.is_empty() {
        let blocks = &builder.source_syntax.blocks;
        let next = blocks.partition_point(|block| block.range.start < end);
        if let Some(block) = blocks.get(next).filter(|block| {
            matches!(block.role, BlockRole::Html)
                && block.range.end.saturating_sub(source_start) <= MAX_BYTES
                // Paragraph flow may already have folded the two physical
                // endings into a single logical separator.
                && matches!(&input.text[cursor..input.normalized_at(block.range.start)], "\n" | "\n\n")
        }) {
            let closing = trim(input, input.normalized_at(block.range.start)..input.normalized_at(block.range.end));
            if html::table_wrapper_end(&input.text[closing.clone()]) == Some(closing.len()) {
                tail = closing;
                end = block.range.end;
            }
        }
    }
    // Closing the table's wrappers has no visible line of its own. In
    // particular, Down at EOF must still see the table as the last block.
    if let Some(offset) = html::table_wrapper_end(&input.text[tail.clone()]) {
        let table = tables.last_mut()?;
        let meta = table.html.as_mut()?;
        meta.isolated_rows = false;
        meta.inside_details = offset < tail.len();
        let after = trim(input, tail.start..tail.start + offset);
        if !after.is_empty() {
            meta.exit_offset = input.source_at(after.end) - table.source_range.end;
        }
    } else if !tail.is_empty() {
        builder.grid_boundary(hard);
        let start = builder.output.len();
        // A standalone comment after the grid is literal source, including
        // tabs and repeated spaces. Passive HTML would collapse them.
        let suffix = &input.text[tail.clone()];
        if let Some(at) = suffix.find("<!--").filter(|&at| {
            !suffix.contains('\n')
                && html::table_line_comment_end(suffix) == Some(suffix.len())
                && suffix[at + 4..]
                    .strip_suffix("-->")
                    .is_some_and(|body| !body.contains("-->"))
        }) {
            builder.emit_range(tail.start + at, tail.end);
            builder.styles.push(StyleSpan {
                range: start..builder.output.len(),
                application: StyleApplication::Automatic("Comment".into()),
            });
        } else {
            builder.grid_content(tail.clone(), hard, &mut Vec::new());
        }
        // An empty paragraph before a disclosure closes has no visible
        // character to map. Give it a caret between its two authored tags.
        if builder.output.len() == start {
            if let Some((before, after)) = input.text[tail.clone()].split_once("<p></p>") {
                if (before.is_empty() || html::table_wrapper_end(before) == Some(before.len()))
                    && html::table_wrapper_end(after.trim_start()) == Some(0)
                {
                    let at = input.source_at(tail.start + before.len() + "<p>".len());
                    builder.push_provenance(ProvenanceSpan {
                        formatted: start..start,
                        source: at..at,
                    });
                }
            }
        }
        let mut block = Block::new(
            0,
            start..builder.output.len(),
            kind,
            "Paragraph".into(),
            None,
        );
        block.quote_depth = quote_depth;
        block.markdown_html = true;
        builder.blocks.push(block);
    }
    Some(end)
}

pub(super) fn pipe_grid(
    builder: &mut MarkdownBuilder<'_>,
    table: &crate::document::markdown_tables::TableSyntax,
    table_kind: impl Fn(bool) -> BlockKind,
    quote_depth: usize,
    hard_breaks: &mut Vec<usize>,
) -> MarkdownTable {
    let normalized = builder.input;
    let normalized_at = |at| normalized.normalized_at(at);
    let output_start = builder.output.len();
    let mut projected = MarkdownTable {
        id: 0,
        range: output_start..output_start,
        source_range: table.range.clone(),
        columns: table.columns.clone(),
        rows: Default::default(),
        source_rows: Default::default(),
        html: None,
    };
    let was_table = std::mem::replace(&mut builder.in_table, true);
    for source_row in &table.rows {
        let row_start = builder.output.len();
        let raw_end = normalized_at(source_row.body.end);
        let style = if source_row.delimiter || projected.rows.is_empty() {
            StyleId::TABLE_HEADER
        } else {
            StyleId::TABLE_CELL
        };
        let mut cells = Vec::new();
        if !source_row.delimiter {
            for column in 0..table.columns.len() {
                if column > 0 {
                    hard_breaks.push(builder.output.len());
                    builder.output.push('\n');
                }
                let start = builder.output.len();
                let raw = source_row
                    .cells
                    .get(column)
                    .cloned()
                    .unwrap_or(source_row.body.end..source_row.body.end);
                let a = normalized_at(raw.start).min(raw_end);
                let b = normalized_at(raw.end).min(raw_end);
                let value = &normalized.text[a..b];
                let left = a + value.len() - value.trim_start_matches([' ', '\t']).len();
                let right = a + value.trim_end_matches([' ', '\t']).len();
                let nested = builder.pipe_cell_content(left..right.max(left), hard_breaks);
                let source = if left < right {
                    builder.unit_at(left).unwrap().source.start
                        ..builder
                            .unit_at(
                                normalized.text[..right]
                                    .char_indices()
                                    .next_back()
                                    .unwrap()
                                    .0,
                            )
                            .unwrap()
                            .source
                            .end
                } else {
                    raw.start..raw.start
                };
                if start == builder.output.len() {
                    builder.push_provenance(ProvenanceSpan {
                        formatted: start..start,
                        source: source.clone(),
                    });
                }
                let range = start..builder.output.len();
                let mut block = Block::new(
                    0,
                    range.clone(),
                    table_kind(row_start == output_start && column == 0),
                    style.into(),
                    None,
                );
                block.quote_depth = quote_depth;
                if nested.is_none() && !range.is_empty() {
                    builder.install_inline_syntax(&mut block, source.start, None, 0);
                }
                builder.blocks.push(block);
                cells.push(MarkdownTableCell {
                    id: 0,
                    range,
                    source_range: source,
                    missing: column >= source_row.cells.len(),
                    html: None,
                    nested,
                });
            }
        }
        let row_end = builder.output.len();
        projected.source_rows.push(MarkdownTableSourceRow {
            range: row_start..row_end,
            source_range: source_row.range.clone(),
            source_body: source_row.body.clone(),
            source_cells: source_row.cells.clone(),
            delimiter: source_row.delimiter,
        });
        if !source_row.delimiter {
            projected.rows.push(MarkdownTableRow {
                id: 0,
                range: row_start..row_end,
                source_range: source_row.range.clone(),
                cells,
                html: None,
            });
        }
        if !source_row.delimiter {
            let last = source_row.range.end
                == table
                    .rows
                    .iter()
                    .rev()
                    .find(|row| !row.delimiter)
                    .unwrap()
                    .range
                    .end;
            if !last {
                hard_breaks.push(builder.output.len());
                builder.output.push('\n');
            }
        }
    }
    builder.in_table = was_table;
    projected.range.end = builder.output.len();
    projected
}

enum Child<'a> {
    Html(Box<Grid>),
    Pipe(&'a crate::document::markdown_tables::TableSyntax),
}

impl MarkdownBuilder<'_> {
    fn pipe_cell_content(
        &mut self,
        body: Range<usize>,
        hard: &mut Vec<usize>,
    ) -> Option<Arc<Vec<MarkdownTable>>> {
        let value = &self.source_text[body.clone()];
        if body.len() <= MAX_BYTES
            && value.contains('<')
            && value
                .as_bytes()
                .windows(6)
                .any(|w| w.eq_ignore_ascii_case(b"<table"))
        {
            let source = self.input.source_at(body.start)..self.input.source_at(body.end);
            let tags = &self.source_syntax.inline_html;
            let mut marks = Vec::new();
            for range in tags[tags.partition_point(|r| r.start < source.start)..]
                .iter()
                .take_while(|r| r.end <= source.end)
            {
                let range =
                    self.input.normalized_at(range.start)..self.input.normalized_at(range.end);
                for token in html::tokenize(&self.source_text[range.clone()]) {
                    if let TokenKind::Tag(tag) = token.kind {
                        if structural(&tag.name) {
                            marks.push(Mark {
                                tag,
                                range: range.clone(),
                            });
                        }
                    }
                }
            }
            if !marks.is_empty() {
                if let Some(nodes) = tree(marks, body.end) {
                    let mut budget = MAX_SLOTS;
                    if let Some(grids) = nodes
                        .iter()
                        .map(|node| Grid::new(node, self.input, self.source_syntax, &mut budget))
                        .collect::<Option<Vec<_>>>()
                    {
                        if !grids.is_empty() {
                            return self.cell_with_children(body, grids, hard, &mut Vec::new());
                        }
                    }
                }
            }
        }
        self.parse_inline(body.start, body.end);
        None
    }

    fn cell_with_children(
        &mut self,
        body: Range<usize>,
        grids: Vec<Grid>,
        hard: &mut Vec<usize>,
        content_blocks: &mut Vec<HtmlTableBlock>,
    ) -> Option<Arc<Vec<MarkdownTable>>> {
        let start = self.output.len();
        let input = self.input;
        let mut children: Vec<_> = grids
            .into_iter()
            .map(|g| (g.whole.clone(), Child::Html(Box::new(g))))
            .collect();
        let syntax = self.source_syntax;
        if !self.in_table && !syntax.tables.is_empty() {
            let source = input.source_at(body.start)..input.source_at(body.end);
            let first = syntax
                .tables
                .partition_point(|t| t.range.start < source.start);
            for pipe in syntax.tables[first..]
                .iter()
                .take_while(|t| t.range.end <= source.end)
            {
                let range =
                    input.normalized_at(pipe.range.start)..input.normalized_at(pipe.range.end);
                if !range.is_empty() {
                    children.push((range, Child::Pipe(pipe)));
                }
            }
            children.sort_by_key(|(range, _)| range.start);
        }
        if children.is_empty() {
            self.grid_content(body, hard, content_blocks);
            return None;
        }
        let mut cursor = body.start;
        let mut nested = Vec::with_capacity(children.len());
        let blocks = self.blocks.len();
        for (range, child) in children {
            if range.start < cursor {
                continue;
            }
            let prefix = trim(input, cursor..range.start);
            if !prefix.is_empty() {
                if cursor != body.start {
                    self.grid_boundary(hard);
                }
                self.grid_content(prefix, hard, content_blocks);
            }
            if self.output.len() > start {
                self.grid_boundary(hard);
            }
            nested.push(match child {
                Child::Html(child) => self.grid(*child, BlockKind::Paragraph, 0, hard),
                Child::Pipe(pipe) => pipe_grid(self, pipe, |_| BlockKind::Paragraph, 0, hard),
            });
            // Child cells own their text within the outer block. Register
            // just the parent in the disjoint paragraph/line partition.
            self.blocks.truncate(blocks);
            cursor = range.end;
        }
        let tail = trim(input, cursor..body.end);
        if !tail.is_empty() {
            self.grid_boundary(hard);
            self.grid_content(tail, hard, content_blocks);
        }
        Some(Arc::new(nested))
    }
}

/// A nested cell has no separate block ID. Its opening tag, like the
/// opening of a row or child table, survives inserting identical siblings
/// on either side. Index the source deltas once per affected projection.
pub(super) struct NestedLocations<'a> {
    patches: &'a [crate::document::SourcePatch],
    deltas: Vec<i128>,
}

impl<'a> NestedLocations<'a> {
    pub(super) fn new(patches: &'a [crate::document::SourcePatch]) -> Self {
        let mut deltas = vec![0];
        for patch in patches {
            deltas.push(
                deltas.last().unwrap() + patch.replacement().len() as i128
                    - patch.range().len() as i128,
            );
        }
        Self { patches, deltas }
    }

    fn key(&self, index: usize, start: usize) -> usize {
        // Unchanged projections and transfers do not supply source patches.
        if self.patches.is_empty() {
            index
        } else {
            start
        }
    }

    fn surviving<'b, T: 'b>(
        &self,
        old: impl Iterator<Item = &'b T>,
        owner: impl Fn(&T) -> Option<Range<usize>>,
    ) -> std::collections::HashMap<usize, &'b T> {
        old.enumerate()
            .filter_map(|(index, item)| {
                if self.patches.is_empty() {
                    return Some((index, item));
                }
                let anchor = owner(item)?;
                let i = self
                    .patches
                    .partition_point(|p| p.range().end <= anchor.start);
                if let Some(patch) = self
                    .patches
                    .get(i)
                    .filter(|p| p.range().start <= anchor.start)
                {
                    // Changing an opening tag's attributes retains the cell.
                    // Never transfer identity from a removed element to the
                    // next element that slides into its old source position.
                    if patch.range() != anchor || patch.replacement().is_empty() {
                        return None;
                    }
                }
                let at = usize::try_from(anchor.start as i128 + self.deltas[i]).ok()?;
                Some((at, item))
            })
            .collect()
    }
}

pub(super) fn assign_nested_ids(
    cell: &mut MarkdownTableCell,
    previous: Option<&MarkdownTableCell>,
    locations: &NestedLocations<'_>,
    next: &mut u64,
) -> Result<(), BlockIdentityError> {
    fn identity(previous: Option<u64>, next: &mut u64) -> Result<u64, BlockIdentityError> {
        if let Some(id) = previous {
            return Ok(id);
        }
        let id = *next;
        *next = next.checked_add(1).ok_or(BlockIdentityError::Exhausted)?;
        Ok(id)
    }
    let Some(nested) = &mut cell.nested else {
        return Ok(());
    };
    let mut tables = locations.surviving(
        previous
            .and_then(|c| c.nested.as_ref())
            .into_iter()
            .flat_map(|v| v.iter()),
        |t| Some(t.source_range.start..t.source_range.start),
    );
    for (index, table) in Arc::make_mut(nested).iter_mut().enumerate() {
        let old = tables.remove(&locations.key(index, table.source_range.start));
        table.id = identity(old.map(|t| t.id), next)?;
        let mut rows = locations.surviving(old.into_iter().flat_map(|t| t.rows.iter()), |r| {
            Some(r.source_range.start..r.source_range.start)
        });
        for (r, row) in table.rows.iter_mut().enumerate() {
            let old_row = rows.remove(&locations.key(r, row.source_range.start));
            row.id = identity(old_row.map(|r| r.id), next)?;
            let mut cells =
                locations.surviving(old_row.into_iter().flat_map(|r| r.cells.iter()), |c| {
                    (!c.missing).then(|| {
                        c.html
                            .as_ref()
                            .map_or_else(|| c.source_range.clone(), |h| h.opening.clone())
                    })
                });
            for (c, child) in row.cells.iter_mut().enumerate() {
                let start = child
                    .html
                    .as_ref()
                    .map_or(child.source_range.start, |h| h.opening.start);
                let old_cell = if child.missing && !locations.patches.is_empty() {
                    None
                } else {
                    cells.remove(&locations.key(c, start))
                };
                child.id = identity(old_cell.map(|c| c.id), next)?;
                assign_nested_ids(child, old_cell, locations, next)?;
            }
        }
        table.rows.freeze();
        table.source_rows.freeze();
    }
    Ok(())
}
