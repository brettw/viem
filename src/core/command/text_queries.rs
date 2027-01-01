//! Bounded document queries for cursor positions and command ranges.
use super::*;

pub(super) fn document_char_at(document: &Document, at: usize) -> Option<char> {
    std::str::from_utf8(document.projection().text_tree().byte_chunk_at(at))
        .ok()?
        .chars()
        .next()
}

pub(super) fn document_char_before(document: &Document, at: usize) -> Option<char> {
    if at == 0 {
        return None;
    }
    let tree = document.projection().text_tree();
    let mut start = at - 1;
    while start > 0
        && tree
            .byte_chunk_at(start)
            .first()
            .is_some_and(|b| b & 0xc0 == 0x80)
    {
        start -= 1;
    }
    tree.slice(start..at).ok()?.chars().next()
}

pub(super) fn document_prefix_end(
    document: &Document,
    range: Range<usize>,
    predicate: impl Fn(char) -> bool,
) -> usize {
    let tree = document.projection().text_tree();
    let mut at = range.start;
    while at < range.end {
        let chunk = tree.byte_chunk_at(at);
        let chunk = &chunk[..chunk.len().min(range.end - at)];
        let text = std::str::from_utf8(chunk).expect("scalar-aligned formatted leaf");
        for c in text.chars() {
            if !predicate(c) {
                return at;
            }
            at += c.len_utf8();
        }
    }
    at
}

pub(super) fn first_nonblank_document(
    document: &Document,
    lines: &HardLineSnapshot,
    at: usize,
) -> usize {
    let start = line_start(lines, at);
    let end = line_end(lines, at);
    let position = document_prefix_end(document, start..end, char::is_whitespace);
    if position == end {
        start
    } else if lines.is_grapheme_boundary(position) {
        position
    } else {
        lines.previous_grapheme_boundary(position).unwrap_or(start)
    }
}

/// A few command-local cursor calculations, including direct history replay,
/// refer to a byte ordinal from before the text changed. Preserve the old
/// Normal-mode flooring behavior without copying the document to a string.
pub(super) fn normalize_normal_cursor_document(
    document: &Document,
    lines: &HardLineSnapshot,
    offset: usize,
) -> usize {
    let mut offset = offset.min(lines.text_length());
    if offset == lines.text_length() && document.addressable_hard_line_count() < lines.line_count()
    {
        offset = lines
            .line(document.addressable_hard_line_count() - 1)
            .expect("a literal file has a content line")
            .content_range()
            .end;
    }
    if !lines.is_grapheme_boundary(offset) {
        while offset > 0
            && document
                .projection()
                .text_tree()
                .byte_chunk_at(offset)
                .first()
                .is_some_and(|byte| byte & 0xc0 == 0x80)
        {
            offset -= 1;
        }
        if !lines.is_grapheme_boundary(offset) {
            offset = lines.previous_grapheme_boundary(offset).unwrap_or(0);
        }
    }
    normalize_normal_cursor_snapshot(lines, offset)
}

/// A Preview selection that reaches into a table from outside it selects the
/// whole table: a table is either completely selected or not selected. A
/// selection within one table keeps its exact cell-local extent.
pub(super) fn whole_table_extent(document: &Document, range: Range<usize>) -> Range<usize> {
    if !document.format().is_markdown() || range.is_empty() {
        return range;
    }
    let projection = document.projection();
    let first = projection
        .table_at(range.start)
        .filter(|table| table.range.start <= range.start && range.start < table.range.end);
    let last = projection
        .table_at(range.end)
        .filter(|table| table.range.start < range.end && range.end <= table.range.end);
    if first
        .zip(last)
        .is_some_and(|(first, last)| first.id == last.id)
    {
        return range;
    }
    first.map_or(range.start, |table| table.range.start)
        ..last.map_or(range.end, |table| table.range.end)
}

pub(super) fn directional_count(count: usize, positive: bool) -> isize {
    let magnitude = isize::try_from(count.max(1)).unwrap_or(isize::MAX);
    if positive {
        magnitude
    } else {
        -magnitude
    }
}

pub(super) fn covered_line_range(lines: &HardLineSnapshot, range: Range<usize>) -> Range<usize> {
    let start = line_start(lines, range.start);
    let end_line = if range.end > range.start {
        lines
            .previous_grapheme_boundary(range.end)
            .unwrap_or(range.end)
    } else {
        range.end
    };
    start..line_range(lines, end_line).end
}

pub(super) fn cursor_after_linewise_deletion(document: &Document, at: usize) -> usize {
    let lines = document.hard_line_snapshot();
    if at == lines.text_length()
        && at > 0
        && lines
            .line_at_offset(at)
            .is_ok_and(|line| line.content_range().is_empty())
    {
        first_nonblank_document(
            document,
            &lines,
            lines.previous_grapheme_boundary(at).unwrap_or(0),
        )
    } else {
        at
    }
}

pub(super) fn range_contains_hard_break(lines: &HardLineSnapshot, range: &Range<usize>) -> bool {
    !lines
        .capture(range.clone())
        .expect("operator extents use valid grapheme boundaries")
        .break_offsets()
        .is_empty()
}

pub(super) fn is_hard_line_separator(lines: &HardLineSnapshot, range: &Range<usize>) -> bool {
    lines
        .line_at_offset(range.start)
        .ok()
        .and_then(|line| line.separator_range())
        .is_some_and(|separator| separator == *range)
}

pub(super) fn hard_line_count_for_range(lines: &HardLineSnapshot, range: &Range<usize>) -> usize {
    if range.is_empty() {
        return 1;
    }
    let first = lines
        .line_at_offset(range.start)
        .expect("a command range starts at a valid hard-line boundary")
        .index();
    let last_offset = lines
        .previous_grapheme_boundary(range.end)
        .unwrap_or(range.start);
    let last = lines
        .line_at_offset(last_offset)
        .expect("a command range ends at a valid hard-line boundary")
        .index();
    last.saturating_sub(first).saturating_add(1)
}
