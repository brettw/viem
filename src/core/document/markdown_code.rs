//! Source-local code-body insertion and literal delimiter edits. Fence growth
//! is a supporting syntax patch in the same transaction as authored text.
use super::{
    edit_boundary::InsertionKind, BoundaryAffinity, Document, DocumentError, Format, Revision,
    SemanticInlineStyle, StyleApplication,
};
use std::ops::Range;

/// The physical closing delimiter at an explicit downstream inline boundary.
/// Unlike a paragraph's implicit insertion context, that side is outside the
/// code span, including when a table cell or paragraph ends at this boundary.
pub(super) fn closing_boundary(
    document: &Document,
    at: usize,
) -> Result<Option<Range<usize>>, DocumentError> {
    if document.format() != Format::Markdown {
        return Ok(None);
    }
    if document
        .projection()
        .markdown_replacement_begins_in_code(&(at..at))
    {
        return Ok(None);
    }
    let Some(span) = document
        .projection()
        .style_spans_for_region(&(at.saturating_sub(1)..at))
        .into_iter()
        .find(|span| {
            span.range.end == at
                && !span.range.is_empty()
                && span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
        })
    else {
        return Ok(None);
    };
    let source = document
        .projection()
        .source_range(span.range)
        .ok_or(DocumentError::AmbiguousProjection)?;
    Ok(delimiter_ranges(document, &source)?.map(|(_, closing)| closing))
}

pub(super) fn patches(
    document: &Document,
    range: &Range<usize>,
    replacement: &str,
) -> Result<Option<Vec<(Range<usize>, String)>>, DocumentError> {
    if document.format() != Format::Markdown {
        return Ok(None);
    }
    for block in document.projection().blocks_for_region(range) {
        if block.range.start <= range.start && range.end <= block.range.end {
            if block.is_front_matter() {
                return front_matter_body_patches(document, &block, range, replacement).map(Some);
            }
            if let Some(code) = super::markdown_indented_code::source_block(document, &block)? {
                let source = if range.is_empty() {
                    let at = super::source_edit::insertion_point(
                        document.projection(),
                        range.start,
                        None,
                    )
                    .ok_or(DocumentError::AmbiguousProjection)?;
                    at..at
                } else {
                    let start = super::source_edit::insertion_point(
                        document.projection(),
                        range.start,
                        None,
                    )
                    .ok_or(DocumentError::AmbiguousProjection)?;
                    let end =
                        super::source_edit::insertion_point(document.projection(), range.end, None)
                            .ok_or(DocumentError::AmbiguousProjection)?;
                    start..end
                };
                let bytes = document
                    .state()
                    .source
                    .bytes_in(code.source.start..code.lines[0].content_start)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let prefix = document
                    .encoding()
                    .decode_region(&bytes, code.source.start)?
                    .text;
                let quote = super::markdown_quotes::prefix(&prefix);
                let marker =
                    super::markdown_blocks::marker_prefix_length(&prefix[quote..]).unwrap_or(0);
                let prefix = if marker > 0 {
                    format!(
                        "{}{}{}",
                        &prefix[..quote],
                        " ".repeat(marker),
                        &prefix[quote + marker..]
                    )
                } else {
                    prefix
                };
                let mut syntax = replacement.replace(
                    '\n',
                    &format!("{}{prefix}", document.file_format().spelling()),
                );
                if range.is_empty() && !replacement.is_empty() {
                    if let Some(line) = code
                        .lines
                        .iter()
                        .find(|line| line.content_start == source.start)
                    {
                        let bytes = document
                            .state()
                            .source
                            .bytes_in(line.source.start..line.content_start)
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        let existing = document
                            .encoding()
                            .decode_region(&bytes, line.source.start)?
                            .text;
                        let quote = super::markdown_quotes::prefix(&existing);
                        let columns = existing[quote..].bytes().fold(0, |column, byte| {
                            column + if byte == b'\t' { 4 - column % 4 } else { 1 }
                        });
                        // A retained blank line may have less than code's
                        // required indent. Materializing text must supply it.
                        let missing = (code.container_indent + 4).saturating_sub(columns);
                        syntax.insert_str(0, &" ".repeat(missing));
                    }
                }
                return Ok(Some(vec![(source, syntax)]));
            }
        }
    }
    if let Some(patches) =
        super::markdown_quotes::empty_insertion_patches(document, range, replacement)?
    {
        return Ok(Some(patches));
    }
    if let Some(patches) = join_following_paragraph(document, range, replacement)? {
        return Ok(Some(patches));
    }
    let block = document
        .projection()
        .blocks_for_region(range)
        .into_iter()
        .find(|block| block.range.start <= range.start && range.end <= block.range.end);
    let quoted_code = block
        .as_ref()
        .map(|block| super::markdown_quotes::is_fenced_block(document, block))
        .transpose()?
        .unwrap_or(false);
    let code_block = quoted_code
        || block
            .as_ref()
            .is_some_and(|block| block.style.is_code_block());
    if code_block && block.as_ref().is_some_and(|block| block.range.is_empty()) {
        return empty_body_patches(document, block.as_ref().unwrap(), replacement, quoted_code)
            .map(Some);
    }
    if code_block {
        if let Some(fence) = fenced_source(document, block.as_ref().unwrap())? {
            return fenced_body_patches(
                document,
                block.as_ref().unwrap(),
                range,
                replacement,
                fence,
            )
            .map(Some);
        }
    }
    if code_block && !replacement.contains(['`', '~']) {
        let block = block.as_ref().unwrap();
        if block.range.is_empty() {
            return Ok(None);
        }
        // The final code-body boundary is inside its fence, even when the
        // typing caret's ordinary downstream side would be after that syntax.
        // Keep this common path local: no full code-body or source capture.
        if !range.is_empty() || replacement.contains('\n') || range.end == block.range.end {
            let source = if range.is_empty() {
                let at = document.insertion_site(
                    block,
                    range.start,
                    BoundaryAffinity::Downstream,
                    InsertionKind::Split,
                )?;
                at..at
            } else {
                let mut source = document
                    .projection()
                    .source_range(range.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                if document
                    .projection()
                    .hard_line_at_offset(range.end)
                    .and_then(|index| document.projection().hard_line_range(index))
                    .is_some_and(|line| line.start == range.end)
                {
                    source.end =
                        super::source_edit::insertion_point(document.projection(), range.end, None)
                            .ok_or(DocumentError::AmbiguousProjection)?;
                }
                source
            };
            let mut separator = document.file_format().spelling().to_owned();
            if replacement.contains('\n')
                && (quoted_code || matches!(block.kind, super::BlockKind::ListItem { .. }))
            {
                let first = document.insertion_site(
                    block,
                    block.range.start,
                    BoundaryAffinity::Downstream,
                    InsertionKind::Split,
                )?;
                let line = document
                    .state()
                    .source_hard_lines
                    .line_at_offset(first)
                    .and_then(|index| document.state().source_hard_lines.get(index))
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let prefix = document
                    .state()
                    .source
                    .bytes_in(line.start..first)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let prefix = document.encoding().decode_region(&prefix, line.start)?.text;
                if quoted_code || prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
                    separator.push_str(&prefix);
                }
            }
            return Ok(Some(vec![(source, replacement.replace('\n', &separator))]));
        }
        return Ok(None);
    }
    if !replacement.contains(['`', '~']) {
        // EOF has no following inline context. Its insertion point is inside
        // the last span's closing delimiter, so text typed there stays literal.
        // Paragraph breaks still go through structural split translation.
        if range.is_empty()
            && range.start == document.projection().text_tree().byte_len()
            && !replacement.contains('\n')
            && document
                .projection()
                .style_spans_for_region(&(range.start.saturating_sub(1)..range.end))
                .iter()
                .any(|span| {
                    span.range.end == range.start
                        && span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
                })
        {
            let at = super::source_edit::insertion_point(document.projection(), range.start, None)
                .ok_or(DocumentError::AmbiguousProjection)?;
            return Ok(Some(vec![(at..at, replacement.to_owned())]));
        }
        return Ok(None);
    }
    let content = if code_block {
        block.unwrap().range
    } else {
        let Some(span) = document
            .projection()
            .style_spans_for_region(
                &(range.start.saturating_sub(1)..(range.end + 1).min(document.text_len())),
            )
            .into_iter()
            .find(|span| {
                span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
                    && span.range.start <= range.start
                    && range.end <= span.range.end
            })
        else {
            return Ok(None);
        };
        span.range
    };
    if content.is_empty() {
        return Ok(None);
    }
    let source_content = document
        .projection()
        .source_range(content.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let source_edit = if range.is_empty() && range.start == content.end {
        source_content.end..source_content.end
    } else if range.is_empty() && range.start == content.start {
        source_content.start..source_content.start
    } else {
        document
            .projection()
            .source_range(range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?
    };
    let decoded = document.encoding().decode(&document.source_bytes())?;
    let input = super::line_endings::normalize(&decoded, document.file_format());
    let input = if quoted_code {
        super::markdown_quotes::strip(&input, &super::markdown_quotes::classify(&input))
    } else {
        input
    };
    let builder = super::rich_text::Builder::new(&input, Revision(0));
    let start = input
        .unit_with_source_start(source_content.start)
        .map(|unit| unit.normalized.start)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let end = input
        .unit(input.unit_partition_point(|unit| unit.source.end < source_content.end))
        .filter(|unit| unit.source.end == source_content.end)
        .map(|unit| unit.normalized.end)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let mut body = document.formatted_slice(content.clone())?;
    body.replace_range(
        range.start - content.start..range.end - content.start,
        replacement,
    );
    let mut result = vec![(
        source_edit,
        replacement.replace('\n', document.file_format().spelling()),
    )];
    if code_block {
        let mut offset = 0;
        let mut fence = None;
        let mut closing = None;
        for line in input.text.split_inclusive('\n') {
            let plain = line.trim_end_matches('\n');
            if let Some((open, delimiter, length)) = fence.clone() {
                if offset > start && super::markdown_syntax::fence_close(plain, delimiter, length) {
                    closing = Some(offset..offset + plain.len());
                    break;
                }
                if offset + line.len() <= start
                    && super::markdown_syntax::fence_close(plain, delimiter, length)
                {
                    fence = None;
                } else {
                    fence = Some((open, delimiter, length));
                }
            } else if let Some((delimiter, length)) = super::projection::markdown_fence(plain) {
                let indent = plain.len() - plain.trim_start_matches(' ').len();
                fence = Some((offset + indent..offset + indent + length, delimiter, length));
            }
            offset += line.len();
        }
        let Some((open, delimiter, old_length)) = fence else {
            return Err(DocumentError::AmbiguousProjection);
        };
        let needed = body
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                (!line.is_empty() && line.bytes().all(|c| c == delimiter)).then_some(line.len() + 1)
            })
            .max()
            .unwrap_or(0)
            .max(old_length);
        if needed > old_length {
            let marker = (delimiter as char).to_string().repeat(needed);
            result.push((builder.source_range(open), marker.clone()));
            if let Some(close) = closing {
                result.push((builder.source_range(close), marker));
            }
        }
    } else {
        if body.contains('\n') {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let bytes = input.text.as_bytes();
        let mut left = start;
        let mut right = end;
        if left > 0 && bytes[left - 1] == b' ' {
            left -= 1;
        }
        if bytes.get(right) == Some(&b' ') {
            right += 1;
        }
        let open_end = left;
        while left > 0 && bytes[left - 1] == b'`' {
            left -= 1;
        }
        let close_start = right;
        while bytes.get(right) == Some(&b'`') {
            right += 1;
        }
        let old_length = open_end - left;
        if old_length == 0 || right - close_start != old_length {
            return Err(DocumentError::AmbiguousProjection);
        }
        let needed = body
            .split(|c| c != '`')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(old_length);
        let marker = "`".repeat(needed);
        let pad = if body.starts_with('`')
            || body.ends_with('`')
            || (body.starts_with(' ') && body.ends_with(' ') && !body.trim().is_empty())
        {
            " "
        } else {
            ""
        };
        let open = format!("{marker}{pad}");
        let close = format!("{pad}{marker}");
        if input.text[left..start] != open {
            result.push((builder.source_range(left..start), open));
        }
        if input.text[end..right] != close {
            result.push((builder.source_range(end..right), close));
        }
    }
    Ok(Some(result))
}

/// Keep literal edits inside their current fence. Only the touched physical
/// lines and delimiter runs are inspected; untouched body bytes stay outside
/// the supporting indentation and fence-growth patches.
/// Front matter has fixed delimiters: ordinary body edits remain literal and
/// local, but a new delimiter row cannot be represented inside this owner.
fn front_matter_body_patches(
    document: &Document,
    block: &super::Block,
    range: &Range<usize>,
    replacement: &str,
) -> Result<Vec<(Range<usize>, String)>, DocumentError> {
    let projection = document.projection();
    let fence = fenced_source(document, block)?.ok_or(DocumentError::AmbiguousProjection)?;
    let start = if block.range.is_empty() {
        fence.body.start
    } else {
        document.insertion_site(
            block,
            range.start,
            BoundaryAffinity::Downstream,
            InsertionKind::Split,
        )?
    };
    let end = if range.is_empty() {
        start
    } else {
        document.insertion_site(
            block,
            range.end,
            BoundaryAffinity::Downstream,
            InsertionKind::Split,
        )?
    };
    let first = projection
        .hard_line_at_offset(range.start)
        .and_then(|index| projection.hard_line_range(index))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let last = projection
        .hard_line_at_offset(range.end)
        .and_then(|index| projection.hard_line_range(index))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let mut changed = projection
        .text_tree()
        .slice(first.start..range.start)
        .map_err(DocumentError::FormattedTextStorage)?;
    changed.push_str(replacement);
    changed.push_str(
        &projection
            .text_tree()
            .slice(range.end..last.end)
            .map_err(DocumentError::FormattedTextStorage)?,
    );
    if changed.split('\n').any(front_matter_delimiter) {
        return Err(DocumentError::UnsupportedFormatting);
    }
    let mut syntax = replacement.replace('\n', document.file_format().spelling());
    if block.range.is_empty()
        && !replacement.is_empty()
        && fence
            .closing
            .as_ref()
            .is_some_and(|closing| closing.start == start)
    {
        syntax.push_str(document.file_format().spelling());
    }
    Ok(vec![(start..end, syntax)])
}

fn front_matter_delimiter(line: &str) -> bool {
    super::markdown_front_matter::is_delimiter(line)
}

fn fenced_body_patches(
    document: &Document,
    block: &super::Block,
    range: &Range<usize>,
    replacement: &str,
    fence: FencedSource,
) -> Result<Vec<(Range<usize>, String)>, DocumentError> {
    let projection = document.projection();
    let start = document.insertion_site(
        block,
        range.start,
        BoundaryAffinity::Downstream,
        InsertionKind::Split,
    )?;
    let end = if range.is_empty() {
        start
    } else {
        document.insertion_site(
            block,
            range.end,
            BoundaryAffinity::Downstream,
            InsertionKind::Split,
        )?
    };
    let source = start..end;
    let lines = &document.state().source_hard_lines;
    let first = lines
        .line_at_offset(start)
        .and_then(|index| lines.get(index))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let last = lines
        .line_at_offset(end)
        .and_then(|index| lines.get(index))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let read = |range: Range<usize>| {
        let bytes = document
            .state()
            .source
            .bytes_in(range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        document
            .encoding()
            .decode_region(&bytes, range.start)
            .map(|decoded| decoded.text)
    };
    let opening = read(fence.opening.clone())?;
    let quote = super::markdown_quotes::prefix(&opening);
    let list = matches!(block.kind, super::BlockKind::ListItem { .. });
    let indent = if list {
        0
    } else {
        opening[quote..]
            .bytes()
            .take_while(|byte| *byte == b' ')
            .count()
    };
    let container = if list {
        fence.body_prefix.clone()
    } else {
        opening[..quote].to_owned()
    };
    let prefix = format!("{container}{}", " ".repeat(indent));
    let separator = format!("{}{prefix}", document.file_format().spelling());
    let mut syntax = replacement.replace('\n', &separator);
    let exposes_space = replacement.starts_with(' ')
        || replacement.is_empty()
            && range.end < block.range.end
            && projection
                .text_tree()
                .slice(range.end..range.end + 1)
                .is_ok_and(|next| next == " ");
    if exposes_space
        && projection
            .hard_line_at_offset(range.start)
            .and_then(|index| projection.hard_line_range(index))
            .is_some_and(|line| line.start == range.start)
    {
        let existing = read(first.start..start)?;
        let quote = super::markdown_quotes::prefix(&existing);
        let hidden = existing[quote..]
            .bytes()
            .take_while(|byte| *byte == b' ')
            .count();
        syntax.insert_str(0, &" ".repeat(indent.saturating_sub(hidden)));
    }

    let mut affected = document
        .state()
        .source
        .bytes_in(first.start..last.end)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let encoded = document.encoding().encode_fragment(&syntax)?;
    affected.splice(start - first.start..end - first.start, encoded);
    let decoded = document.encoding().decode_region(&affected, first.start)?;
    let normalized = super::line_endings::normalize(&decoded, document.file_format());
    let needed = normalized
        .text
        .split('\n')
        .filter_map(|raw| {
            let quote = if block.quote_depth > 0 {
                super::markdown_quotes::prefix(raw)
            } else {
                0
            };
            let mut raw = &raw[quote..];
            if list {
                let spaces = container[super::markdown_quotes::prefix(&container)..].len();
                let skip = raw
                    .bytes()
                    .take(spaces)
                    .take_while(|byte| *byte == b' ')
                    .count();
                raw = &raw[skip..];
            }
            super::markdown_syntax::fence_close(raw, fence.delimiter, fence.width).then(|| {
                raw.trim_start_matches(' ')
                    .bytes()
                    .take_while(|byte| *byte == fence.delimiter)
                    .count()
                    + 1
            })
        })
        .max()
        .unwrap_or(fence.width);
    let mut patches = vec![(source, syntax)];
    if needed > fence.width {
        let marker = (fence.delimiter as char).to_string().repeat(needed);
        let old = (fence.delimiter as char).to_string().repeat(fence.width);
        let length = document.encoding().encode_fragment(&old)?.len();
        patches.push((
            fence.opening_marker..fence.opening_marker + length,
            marker.clone(),
        ));
        if let Some(closing) = fence.closing {
            let raw = read(closing.clone())?;
            let at = raw
                .find(fence.delimiter as char)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let width = raw[at..]
                .bytes()
                .take_while(|byte| *byte == fence.delimiter)
                .count();
            if width < needed {
                let begin = closing.start + document.encoding().encode_fragment(&raw[..at])?.len();
                let length = document
                    .encoding()
                    .encode_fragment(&(fence.delimiter as char).to_string().repeat(width))?
                    .len();
                patches.push((begin..begin + length, marker));
            }
        }
    }
    Ok(patches)
}

/// An empty code body may already own a blank physical line, or its insertion
/// seed may be on the closing fence (or after an unterminated opener). Preserve
/// that distinction and the container prefix when materializing its text.
fn empty_body_patches(
    document: &Document,
    block: &super::Block,
    replacement: &str,
    quoted: bool,
) -> Result<Vec<(Range<usize>, String)>, DocumentError> {
    if let Some(fence) = fenced_source(document, block)?.filter(|fence| {
        fence
            .body_prefix
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'>'))
            && (fence
                .closing
                .as_ref()
                .is_some_and(|closing| closing.contains(&fence.body.start))
                || document
                    .state()
                    .source_hard_lines
                    .line_at_offset(fence.body.start)
                    .and_then(|index| document.state().source_hard_lines.get(index))
                    .and_then(|line| document.state().source.bytes_in(fence.body.start..line.end))
                    .and_then(|bytes| {
                        document
                            .encoding()
                            .decode_region(&bytes, fence.body.start)
                            .ok()
                    })
                    .is_some_and(|decoded| {
                        super::line_endings::normalize(&decoded, document.file_format())
                            .text
                            .trim_end_matches('\n')
                            .is_empty()
                    }))
    }) {
        // The empty body seed is either on an explicit blank body row or
        // after the container prefix of its closing fence. In the latter
        // case, materializing text also gives the closer its own physical row.
        let separator = format!("{}{}", document.file_format().spelling(), fence.body_prefix);
        let mut syntax = replacement.replace('\n', &separator);
        if fence
            .closing
            .as_ref()
            .is_some_and(|closing| closing.contains(&fence.body.start))
        {
            syntax.push_str(&separator);
        }
        let mut patches = vec![(fence.body.clone(), syntax)];
        let needed = replacement
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                (!line.is_empty() && line.bytes().all(|byte| byte == fence.delimiter))
                    .then_some(line.len() + 1)
            })
            .max()
            .unwrap_or(0)
            .max(fence.width);
        if needed > fence.width {
            let marker = (fence.delimiter as char).to_string().repeat(needed);
            let encoded_width = document
                .encoding()
                .encode_fragment(&(fence.delimiter as char).to_string().repeat(fence.width))?
                .len();
            patches.push((
                fence.opening_marker..fence.opening_marker + encoded_width,
                marker.clone(),
            ));
            if let Some(closing) = fence.closing {
                let bytes = document
                    .state()
                    .source
                    .bytes_in(closing.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let raw = document
                    .encoding()
                    .decode_region(&bytes, closing.start)?
                    .text;
                let quote = super::markdown_quotes::prefix(&raw);
                let prefix =
                    quote + raw[quote..].len() - raw[quote..].trim_start_matches([' ', '\t']).len();
                let start =
                    closing.start + document.encoding().encode_fragment(&raw[..prefix])?.len();
                patches.push((start..start + encoded_width, marker));
            }
        }
        return Ok(patches);
    }
    let at = super::source_edit::insertion_point(document.projection(), block.range.start, None)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let decoded = document.encoding().decode(&document.source_bytes())?;
    let original = super::line_endings::normalize(&decoded, document.file_format());
    let input = if quoted {
        super::markdown_quotes::strip(&original, &super::markdown_quotes::classify(&original))
    } else {
        original.clone()
    };
    let mapper = super::rich_text::Builder::new(&input, document.revision());
    let position = input
        .unit_with_source_start(at)
        .map_or(input.text.len(), |unit| unit.normalized.start);
    let mut opening = None;
    let mut closing = None;
    let mut offset = 0;
    for line in input.text.split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        if let Some((_, delimiter, length)) = opening.as_ref() {
            if super::markdown_syntax::fence_close(body, *delimiter, *length) {
                if offset >= position {
                    closing = Some(offset..offset + body.len());
                    break;
                }
                opening = None;
            }
        } else if let Some((delimiter, length)) = super::projection::markdown_fence(body) {
            let indent = body.len() - body.trim_start_matches(' ').len();
            opening = Some((offset + indent..offset + indent + length, delimiter, length));
        }
        offset += line.len();
    }
    let (opening, delimiter, length) = opening.ok_or(DocumentError::AmbiguousProjection)?;
    let source_open = mapper.source_range(opening.clone());
    let physical = &document.state().source_hard_lines;
    let prefix_at = if position > 0 && !input.text[..position].ends_with('\n') {
        source_open.start
    } else {
        at
    };
    let prefix_line = physical
        .line_at_offset(prefix_at)
        .and_then(|index| physical.get(index))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let prefix_bytes = document
        .state()
        .source
        .bytes_in(prefix_line.start..prefix_at)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let prefix = document
        .encoding()
        .decode_region(&prefix_bytes, prefix_line.start)?
        .text;
    let prefix = if prefix
        .bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'>'))
    {
        prefix
    } else {
        String::new()
    };
    let separator = format!("{}{prefix}", document.file_format().spelling());
    let mut syntax = String::new();
    if position > 0 && !input.text[..position].ends_with('\n') {
        syntax.push_str(&separator);
    }
    syntax.push_str(&replacement.replace('\n', &separator));
    if position < input.text.len() && !input.text[position..].starts_with('\n') {
        syntax.push_str(&separator);
    }
    let mut patches = vec![(at..at, syntax)];
    let needed = replacement
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            (!line.is_empty() && line.bytes().all(|byte| byte == delimiter))
                .then_some(line.len() + 1)
        })
        .max()
        .unwrap_or(0)
        .max(length);
    if needed > length {
        let marker = (delimiter as char).to_string().repeat(needed);
        patches.push((source_open, marker.clone()));
        if let Some(closing) = closing {
            patches.push((mapper.source_range(closing), marker));
        }
    }
    Ok(patches)
}

/// Joining the last code line owns its closing fence. Move that fence after
/// the following paragraph's visible content; otherwise removing only the
/// projected separator leaves source grammar between the joined characters.
fn join_following_paragraph(
    document: &Document,
    range: &Range<usize>,
    replacement: &str,
) -> Result<Option<Vec<(Range<usize>, String)>>, DocumentError> {
    if range.is_empty() {
        return Ok(None);
    }
    if !replacement.contains('\n') {
        if let Some(patches) = join_code_into_previous(document, range, replacement)? {
            return Ok(Some(patches));
        }
    }
    let projection = document.projection();
    let blocks = projection.blocks_for_region(range);
    let Some(code) = blocks.iter().find(|block| {
        block.range.start <= range.start
            && range.start <= block.range.end
            && block.range.end < range.end
    }) else {
        return Ok(None);
    };
    if !is_fenced_paragraph(document, code)? {
        return Ok(None);
    }
    let Some(following) = blocks.iter().find(|block| {
        code.range.end < block.range.start
            && block.range.start <= range.end
            && range.end <= block.range.end
    }) else {
        return Ok(None);
    };
    let Some(fence) = fenced_source(document, code)? else {
        return join_following_into_pre(document, code, following, range, replacement);
    };
    let Some(closing_text) = fence.closing_text.as_deref() else {
        return Ok(None);
    };
    let code_source = fence.body.clone();
    let delimiter = fence.delimiter;
    let opening_width = fence.width;
    let closing_width = closing_text.trim().len();
    // The appended body supplies the fence's container prefix once. A
    // standalone fence's optional indentation is also in closing_text.
    let closing_text = closing_text.trim_start_matches([' ', '\t']);
    let following_source = projection
        .source_range(following.range.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let source_lines = &document.state().source_hard_lines;
    let end_line = source_lines
        .line_at_offset(following_source.end.saturating_sub(1))
        .and_then(|index| source_lines.get(index))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let bytes = document
        .state()
        .source
        .bytes_in(end_line.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let decoded = document.encoding().decode_region(&bytes, end_line.start)?;
    let normalized = super::line_endings::normalize(&decoded, document.file_format());
    let mut end = normalized
        .endings
        .last()
        .filter(|ending| ending.source.end == end_line.end)
        .map_or(end_line.end, |ending| ending.source.start);
    if is_fenced_paragraph(document, following)? {
        if let Some(following_fence) = fenced_source(document, following)? {
            end = following_fence
                .closing_content_end
                .unwrap_or(following_fence.body.end);
        }
    } else if following.range.is_empty() {
        end = following_source.end;
    }
    let tail = projection
        .text_tree()
        .slice(range.end..following.range.end)
        .map_err(DocumentError::FormattedTextStorage)?;
    let mut appended = replacement.to_owned();
    appended.push_str(&tail);
    let last_line = projection
        .hard_line_at_offset(range.start)
        .and_then(|index| projection.hard_line_range(index))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let mut joined_tail = projection
        .text_tree()
        .slice(last_line.start..range.start)
        .map_err(DocumentError::FormattedTextStorage)?;
    joined_tail.push_str(&appended);
    if code.is_front_matter() && joined_tail.split('\n').any(front_matter_delimiter) {
        return Err(DocumentError::UnsupportedFormatting);
    }
    let needed = if code.is_front_matter() {
        opening_width
    } else {
        joined_tail
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                (!line.is_empty() && line.bytes().all(|byte| byte == delimiter))
                    .then_some(line.len() + 1)
            })
            .max()
            .unwrap_or(opening_width)
            .max(opening_width)
    };
    let mut patches = Vec::new();
    if needed > opening_width {
        let start = fence.opening_marker;
        let end = start
            + document
                .encoding()
                .encode_fragment(&(delimiter as char).to_string().repeat(opening_width))?
                .len();
        let marker = (delimiter as char).to_string().repeat(needed);
        patches.push((start..end, marker));
    }
    let closing_text = if needed > closing_width {
        (delimiter as char).to_string().repeat(needed)
    } else {
        closing_text.to_owned()
    };
    appended.push('\n');
    appended.push_str(&closing_text);
    let edit_start = if range.start == code.range.start {
        code_source.start
    } else {
        // A line-start boundary is after its hidden container prefix. Keep
        // that prefix so the joined body remains inside its quote or item.
        document.insertion_site(
            code,
            range.start,
            BoundaryAffinity::Downstream,
            InsertionKind::Split,
        )?
    };
    patches.push((
        edit_start..end,
        appended.replace(
            '\n',
            &format!("{}{}", document.file_format().spelling(), fence.body_prefix),
        ),
    ));
    Ok(Some(patches))
}

/// A passive `<pre>` keeps its tag and every attribute when the following
/// paragraph joins it: the paragraph's visible text moves before `</pre>`,
/// escaped as literal HTML text. Anything else between the body and the end
/// tag declines to the general Markdown conversion.
pub(super) fn join_following_into_pre(
    document: &Document,
    code: &super::Block,
    following: &super::Block,
    range: &Range<usize>,
    replacement: &str,
) -> Result<Option<Vec<(Range<usize>, String)>>, DocumentError> {
    let projection = document.projection();
    if code.range.is_empty() || range.start != code.range.end {
        return Ok(None);
    }
    let body_end = projection
        .source_range(code.range.clone())
        .ok_or(DocumentError::AmbiguousProjection)?
        .end;
    let following_source = projection
        .source_range(following.range.clone())
        .or_else(|| {
            projection
                .source_insertion_point(following.range.start, true)
                .map(|at| at..at)
        })
        .ok_or(DocumentError::AmbiguousProjection)?;
    let bytes = document
        .state()
        .source
        .bytes_in(body_end..following_source.end)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let between = document.encoding().decode_region(&bytes, body_end)?.text;
    let Some(tag) = between.to_ascii_lowercase().find("</pre") else {
        return Ok(None);
    };
    let Some(close) = between[tag..].find('>').map(|at| tag + at + 1) else {
        return Ok(None);
    };
    if !between[..tag].trim().is_empty() {
        return Ok(None);
    }
    let tail = projection
        .text_tree()
        .slice(range.end..following.range.end)
        .map_err(DocumentError::FormattedTextStorage)?;
    let mut joined = String::new();
    for ch in format!("{replacement}{tail}").chars() {
        match ch {
            '&' => joined.push_str("&amp;"),
            '<' => joined.push_str("&lt;"),
            '>' => joined.push_str("&gt;"),
            '\n' => joined.push_str(document.file_format().spelling()),
            ch if document
                .encoding()
                .encode_fragment(&ch.to_string())
                .is_err() =>
            {
                joined.push_str(&format!("&#{};", ch as u32));
            }
            ch => joined.push(ch),
        }
    }
    joined.push_str(&between[..close]);
    // The end tag's own row may continue after it; the joined paragraph's
    // syntax before its text is replaced, its trailing source is kept.
    let after_tag = &between[close..];
    let row_end = after_tag.find(['\n', '\r']).unwrap_or(after_tag.len());
    if !after_tag[..row_end].trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(vec![(body_end..following_source.end, joined)]))
}

/// Once a code paragraph joins preceding prose, its literal body needs prose
/// escaping and inline hard breaks. The selected contributors and delimiters
/// are separate patches so surrounding inline syntax remains intact.
fn join_code_into_previous(
    document: &Document,
    range: &Range<usize>,
    replacement: &str,
) -> Result<Option<Vec<(Range<usize>, String)>>, DocumentError> {
    let projection = document.projection();
    let blocks = projection.blocks_for_region(range);
    let Some(first) = blocks
        .iter()
        .find(|block| block.range.start <= range.start && range.start <= block.range.end)
    else {
        return Ok(None);
    };
    if is_fenced_paragraph(document, first)? {
        return Ok(None);
    }
    let Some(code) = blocks.iter().find(|block| {
        first.range.end < block.range.start
            && block.range.start <= range.end
            && range.end <= block.range.end
    }) else {
        return Ok(None);
    };
    if !is_fenced_paragraph(document, code)? {
        return Ok(None);
    }
    let (body, closing_range) = if let Some(fence) = fenced_source(document, code)? {
        let closing = fence.closing.map(|closing| fence.body.end..closing.end);
        (fence.body, closing)
    } else if super::markdown_indented_code::source_block(document, code)?.is_some() {
        (
            projection
                .source_range(code.range.clone())
                .ok_or(DocumentError::AmbiguousProjection)?,
            None,
        )
    } else {
        return Ok(None);
    };
    let mut ranges = Vec::new();
    let mut start = range.start;
    // A completely selected table owns its generated cell/row separators.
    // Consume its explicit source owner once, without trying to reverse-map
    // those generated separators as independently editable characters.
    for table in projection
        .tables()
        .iter()
        .filter(|table| range.start <= table.range.start && table.range.end <= range.end)
    {
        if start < table.range.start {
            ranges.extend(
                super::source_edit::visible_runs(projection, &(start..table.range.start))?
                    .into_iter()
                    .map(|run| run.source),
            );
        }
        ranges.push(table.source_range.clone());
        start = table.range.end;
    }
    if start < range.end {
        ranges.extend(
            super::source_edit::visible_runs(projection, &(start..range.end))?
                .into_iter()
                .map(|run| run.source),
        );
    }
    ranges.extend(selected_inline_delimiters(document, range)?);
    let separator = projection
        .source_range(first.range.end..first.range.end + 1)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let tail = projection
        .text_tree()
        .slice(range.end..code.range.end)
        .map_err(DocumentError::FormattedTextStorage)?;
    let tail_source = document.insertion_site(
        code,
        range.end,
        BoundaryAffinity::Downstream,
        InsertionKind::Split,
    )?..body.end;
    ranges.push(separator.start..tail_source.start);
    let mut tail_syntax = tail
        .split('\n')
        .map(|text| {
            let leading = text.len() - text.trim_start_matches([' ', '\t']).len();
            let trailing = text.trim_end_matches([' ', '\t']).len().max(leading);
            let whitespace = |value: &str| {
                value
                    .chars()
                    .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                    .collect::<String>()
            };
            format!(
                "{}{}{}",
                whitespace(&text[..leading]),
                super::projection::escape_markdown_insert_in_encoding(
                    &text[leading..trailing],
                    document.encoding()
                ),
                whitespace(&text[trailing..])
            )
        })
        .collect::<Vec<_>>()
        .join("<br>");
    if let Some(closing) = &closing_range {
        let following = code.range.end < projection.text_tree().byte_len();
        if following {
            tail_syntax.push_str(document.file_format().spelling());
            tail_syntax.push_str(document.file_format().spelling());
        }
        // The body suffix and its closing fence form one explicit conversion
        // patch; keep the following paragraph's source untouched.
        ranges.push(tail_source.start..closing.end);
    } else {
        ranges.push(tail_source);
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(previous) = merged
            .last_mut()
            .filter(|previous| range.start <= previous.end)
        {
            previous.end = previous.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    let last = merged.len() - 1;
    Ok(Some(
        merged
            .into_iter()
            .enumerate()
            .map(|(index, source)| {
                let mut syntax = if index == 0 {
                    super::projection::escape_markdown_insert_in_encoding(
                        replacement,
                        document.encoding(),
                    )
                } else {
                    String::new()
                };
                if index == last {
                    syntax.push_str(&tail_syntax);
                }
                (source, syntax)
            })
            .collect(),
    ))
}

pub(super) struct FencedSource {
    pub(super) body: Range<usize>,
    pub(super) opening: Range<usize>,
    pub(super) closing: Option<Range<usize>>,
    pub(super) closing_content_end: Option<usize>,
    pub(super) closing_text: Option<String>,
    pub(super) delimiter: u8,
    pub(super) width: usize,
    pub(super) opening_marker: usize,
    pub(super) body_prefix: String,
}

/// A list wraps the literal code owner rather than replacing its leaf style.
/// Patch each physical prefix so body bytes, fence spelling and annotation are
/// retained, including an intentionally unclosed fence.
pub(super) fn list_wrapper_patches(
    document: &Document,
    block: &super::Block,
    marker: &str,
) -> Result<Vec<(Range<usize>, String)>, DocumentError> {
    let source = if let Some(fence) = fenced_source(document, block)? {
        fence.opening.start..fence.closing.map_or(fence.body.end, |closing| closing.end)
    } else if let Some(code) = super::markdown_indented_code::source_block(document, block)? {
        code.source
    } else {
        return Err(DocumentError::UnsupportedFormatting);
    };
    let lines = &document.state().source_hard_lines;
    let first = lines
        .line_at_offset(source.start)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let last = lines
        .line_at_offset(source.end.saturating_sub(1).max(source.start))
        .ok_or(DocumentError::AmbiguousProjection)?;
    let mut patches = Vec::new();
    for index in first..=last {
        let line = lines.get(index).ok_or(DocumentError::AmbiguousProjection)?;
        let bytes = document
            .state()
            .source
            .bytes_in(line.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = document.encoding().decode_region(&bytes, line.start)?;
        let quote = super::markdown_quotes::prefix(&decoded.text);
        let at = line.start
            + document
                .encoding()
                .encode_fragment(&decoded.text[..quote])?
                .len();
        patches.push((
            at..at,
            if index == first {
                marker.to_owned()
            } else {
                " ".repeat(marker.len())
            },
        ));
    }
    Ok(patches)
}

fn is_fenced_paragraph(document: &Document, block: &super::Block) -> Result<bool, DocumentError> {
    Ok(block.style.is_code_block() || super::markdown_quotes::is_fenced_block(document, block)?)
}

/// Fence syntax belongs to the paragraph even when its body has no characters.
/// Inspect only neighboring physical source lines around the projected body.
pub(super) fn fenced_source(
    document: &Document,
    block: &super::Block,
) -> Result<Option<FencedSource>, DocumentError> {
    let body = document
        .projection()
        .source_range(block.range.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let lines = &document.state().source_hard_lines;
    let first = lines
        .line_at_offset(body.start)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let first_line = lines.get(first).ok_or(DocumentError::AmbiguousProjection)?;
    let read = |line: &Range<usize>| {
        let bytes = document
            .state()
            .source
            .bytes_in(line.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        document.encoding().decode_region(&bytes, line.start)
    };
    // An unclosed empty fence can anchor its body at the end of the opening
    // row itself. Prefer that proven opener over an unrelated preceding row.
    let same_row_opener = if !block.is_front_matter()
        && block.range.is_empty()
        && body.is_empty()
        && body.end == document.source_byte_len()
        && first_line.end == body.start
    {
        let text = read(&first_line)?;
        let prefix = super::markdown_quotes::container_prefix(&text.text);
        super::projection::markdown_fence(&text.text[prefix..]).is_some()
    } else {
        false
    };
    let Some(mut opening) = (if same_row_opener {
        Some(first_line.clone())
    } else {
        lines.get(first.saturating_sub(1))
    }) else {
        return Ok(None);
    };
    if block.is_front_matter() {
        // The physical first row also owns the BOM. The metadata envelope
        // starts after it, including when a linewise edit removes that owner.
        opening.start = document.projection().source_content_start();
    }
    let text = read(&opening)?;
    let prefix = super::markdown_quotes::container_prefix(&text.text);
    let marker = if block.is_front_matter() {
        let normalized = super::line_endings::normalize(&text, document.file_format());
        front_matter_delimiter(normalized.text.trim_end_matches('\n')).then_some((b'-', 3))
    } else {
        super::projection::markdown_fence(&text.text[prefix..])
    };
    let Some((delimiter, width)) = marker else {
        return Ok(None);
    };
    let opening_marker = opening.start
        + document
            .encoding()
            .encode_fragment(&text.text[..prefix])?
            .len();
    let prefix_bytes = document
        .state()
        .source
        .bytes_in(first_line.start..body.start)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let body_prefix = document
        .encoding()
        .decode_region(&prefix_bytes, first_line.start)?
        .text;
    let last = lines
        .line_at_offset(body.end)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let mut result = FencedSource {
        body,
        opening,
        closing: None,
        closing_content_end: None,
        closing_text: None,
        delimiter,
        width,
        opening_marker,
        body_prefix,
    };
    for index in [last, last + 1] {
        let Some(line) = lines.get(index) else {
            continue;
        };
        // An empty body may be anchored after the closing row's container
        // prefix. That row still owns the closer even though its start lies
        // before the zero-width insertion point.
        if line.start < result.opening.end
            || line.start < result.body.end && !result.body.is_empty()
        {
            continue;
        }
        let decoded = read(&line)?;
        let normalized = super::line_endings::normalize(&decoded, document.file_format());
        let quote = super::markdown_quotes::prefix(&normalized.text);
        let line_body = normalized.text[quote..].trim_end_matches('\n');
        let container = if matches!(block.kind, super::BlockKind::ListItem { .. }) {
            result.body_prefix[super::markdown_quotes::prefix(&result.body_prefix)..]
                .bytes()
                .fold(0, |column, byte| {
                    column + if byte == b'\t' { 4 - column % 4 } else { 1 }
                })
        } else {
            0
        };
        let (trim, padding) = if container == 0 {
            (0, 0)
        } else {
            let Some(indent) = super::markdown_indented_code::strip_indent(line_body, container)
            else {
                continue;
            };
            indent
        };
        // A tab can supply the item's indentation and up to three remaining
        // fence-indent columns. Retain those columns for closing recognition.
        let value = if padding == 0 {
            std::borrow::Cow::Borrowed(&line_body[trim..])
        } else {
            std::borrow::Cow::Owned(format!("{}{}", " ".repeat(padding), &line_body[trim..]))
        };
        if if block.is_front_matter() {
            front_matter_delimiter(&value)
        } else {
            super::markdown_syntax::fence_close(&value, delimiter, width)
        } {
            result.closing_content_end = Some(
                normalized
                    .endings
                    .last()
                    .filter(|ending| ending.source.end == line.end)
                    .map_or(line.end, |ending| ending.source.start),
            );
            result.closing_text = Some(value.into_owned());
            result.closing = Some(line);
            break;
        }
    }
    Ok(Some(result))
}

pub(super) fn delimiter_ranges(
    document: &Document,
    source: &Range<usize>,
) -> Result<Option<(Range<usize>, Range<usize>)>, DocumentError> {
    if document
        .projection()
        .map_source_boundary(
            document.revision(),
            source.start,
            super::BoundaryAffinity::Downstream,
        )
        .ok()
        .is_some_and(|point| {
            document
                .projection()
                .blocks_for_region(&(point.formatted_offset..point.formatted_offset))
                .iter()
                .any(|block| block.style.is_code_block())
        })
    {
        // Block fences own literal endings and their own empty-body repair.
        return Ok(None);
    }
    let tick = document.encoding().encode_fragment("`")?;
    let space = document.encoding().encode_fragment(" ")?;
    let slash = document.encoding().encode_fragment("\\")?;
    let ending = document
        .encoding()
        .encode_fragment(document.file_format().spelling())?;
    let width = tick.len();
    let matches = |at: usize, spelling: &[u8]| {
        document
            .state()
            .source
            .bytes_in(at..at + spelling.len())
            .as_deref()
            == Some(spelling)
    };
    let mut left = source.start;
    let mut right = source.end;
    if left >= width && matches(left - width, &space) {
        left -= width;
    } else if left >= ending.len() && matches(left - ending.len(), &ending) {
        // GFM normalizes an ending to a space before trimming code padding.
        left -= ending.len();
    }
    if matches(right, &space) {
        right += width;
    } else if matches(right, &ending) {
        right += ending.len();
    }
    let open_end = left;
    let close_start = right;
    while left >= width && matches(left - width, &tick) {
        left -= width;
    }
    let mut escaped = left;
    while escaped >= width && matches(escaped - width, &slash) {
        escaped -= width;
    }
    if left < open_end && (left - escaped) / width % 2 == 1 {
        left += width;
    }
    while matches(right, &tick) {
        right += width;
    }
    if open_end == left || open_end - left != right - close_start {
        return Ok(None);
    }
    Ok(Some((left..source.start, source.end..right)))
}

/// An entirely consumed inline code span also owns its delimiters. Keeping an
/// empty backtick pair would create literal characters after a paragraph join.
pub(super) fn selected_inline_delimiters(
    document: &Document,
    selected: &Range<usize>,
) -> Result<Vec<Range<usize>>, DocumentError> {
    let projection = document.projection();
    let mut ranges = Vec::new();
    for span in projection.style_spans_for_region(selected) {
        if span.application != StyleApplication::Semantic(SemanticInlineStyle::Code)
            || span.range.is_empty()
            || span.range.start < selected.start
            || selected.end < span.range.end
        {
            continue;
        }
        let source = projection
            .source_range(span.range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        if let Some((opening, closing)) = delimiter_ranges(document, &source)? {
            ranges.extend([opening, closing]);
        }
    }
    Ok(ranges)
}

/// Backtick syntax must remain paired after every text/payload translation.
/// Remove empty spans, join newly adjacent spans, and update required padding;
/// retained body bytes stay outside these supporting syntax patches.
pub(super) fn preserve_edited_inline_delimiters(
    document: &Document,
    edits: &[super::TextEdit],
    patches: &mut Vec<super::SourcePatch>,
) -> Result<(), DocumentError> {
    struct Run {
        opening: Range<usize>,
        closing: Range<usize>,
        body: String,
        width: usize,
    }
    let mut spans = edits
        .iter()
        .flat_map(|edit| {
            let band = edit.range.start.saturating_sub(1)
                ..(edit.range.end + 1).min(document.projection().text_tree().byte_len());
            document.projection().style_spans_for_region(&band)
        })
        .filter(|span| span.application == StyleApplication::Semantic(SemanticInlineStyle::Code))
        .collect::<Vec<_>>();
    spans.sort_by_key(|span| (span.range.start, span.range.end));
    spans.dedup_by(|left, right| left.range == right.range);
    let mut runs = Vec::new();
    let mut support = Vec::new();
    for span in spans {
        if span.range.is_empty() {
            continue;
        }
        if edits.iter().any(|edit| {
            edit.replacement.contains('\n')
                && span.range.start <= edit.range.start
                && edit.range.end <= span.range.end
        }) {
            // Structural split translation closes and reopens the code scope
            // around the requested break. Those new backticks are delimiters,
            // not literal body characters requiring a wider original marker.
            continue;
        }
        let content = document
            .projection()
            .source_range(span.range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let Some((opening, closing)) = delimiter_ranges(document, &content)? else {
            continue;
        };
        for edit in edits.iter().filter(|edit| {
            edit.range.is_empty()
                && span.range.start < edit.range.start
                && edit.range.start < span.range.end
                && edit.replacement.starts_with('>')
        }) {
            // A quote marker at a physical continuation start interrupts an
            // otherwise valid multiline code span. Its preceding ending is
            // already a visible code space; spelling that one contributor as
            // a literal space keeps the new marker inside the code owner.
            for folded in document.projection().provenance_touching(&edit.range) {
                if folded.formatted.end != edit.range.start
                    || folded.formatted.is_empty()
                    || document
                        .projection()
                        .text_tree()
                        .slice(folded.formatted.clone())
                        .as_deref()
                        != Ok(" ")
                    || patches.iter().any(|patch| {
                        patch.range().start < folded.source.end
                            && folded.source.start < patch.range().end
                    })
                {
                    continue;
                }
                let bytes = document
                    .state()
                    .source
                    .bytes_in(folded.source.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let decoded = document
                    .encoding()
                    .decode_region(&bytes, folded.source.start)?;
                if !super::line_endings::normalize(&decoded, document.file_format())
                    .endings
                    .is_empty()
                {
                    support.push(super::SourcePatch::primary(
                        folded.source,
                        document.encoding().encode_fragment(" ")?,
                    ));
                }
            }
        }
        // Fence conversions and explicit code-typing rewrites own their syntax.
        if patches.iter().any(|patch| {
            !patch.replacement().is_empty()
                && (patch.range().start < content.start && opening.start < patch.range().end
                    || patch.range().start < closing.end && content.end < patch.range().end)
        }) {
            continue;
        }
        let body = edited_source_fragment(document, &content, patches)?;
        if body.is_empty() {
            super::source_edit::append_uncovered_deletions(&opening, patches, &mut support);
            super::source_edit::append_uncovered_deletions(&closing, patches, &mut support);
            continue;
        }
        let body = document
            .encoding()
            .decode_region(&body, content.start)?
            .text;
        let body = body.replace(document.file_format().spelling(), " ");
        let bytes = document
            .state()
            .source
            .bytes_in(opening.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let marker = document
            .encoding()
            .decode_region(&bytes, opening.start)?
            .text;
        let width = marker.bytes().take_while(|byte| *byte == b'`').count();
        runs.push(Run {
            opening,
            closing,
            body,
            width,
        });
    }
    // Empty-span cleanup can be the only syntax between two surviving spans.
    patches.extend(support);
    let mut support = Vec::new();
    let mut first = 0;
    while first < runs.len() {
        let mut end = first + 1;
        while end < runs.len() {
            let gap = runs[end - 1].closing.end..runs[end].opening.start;
            if gap.start > gap.end || !edited_source_fragment(document, &gap, patches)?.is_empty() {
                break;
            }
            end += 1;
        }
        let group = &runs[first..end];
        first = end;
        let body = group
            .iter()
            .map(|run| run.body.as_str())
            .collect::<String>();
        if group.len() == 1 {
            let run = &group[0];
            let read = |range: &Range<usize>| {
                let bytes = document
                    .state()
                    .source
                    .bytes_in(range.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                document
                    .encoding()
                    .decode_region(&bytes, range.start)
                    .map(|decoded| decoded.text)
            };
            let opening = read(&run.opening)?;
            let closing = read(&run.closing)?;
            let left_pad = opening.trim_start_matches('`');
            let right_pad = closing.trim_end_matches('`');
            let raw = format!("{left_pad}{body}{right_pad}")
                .replace(document.file_format().spelling(), " ");
            let projected = if raw.starts_with(' ')
                && raw.ends_with(' ')
                && !raw.chars().all(|character| character == ' ')
            {
                &raw[1..raw.len() - 1]
            } else {
                &raw
            };
            if projected == body
                && !raw.starts_with('`')
                && !raw.ends_with('`')
                && !raw
                    .split(|character| character != '`')
                    .any(|ticks| ticks.len() == run.width)
            {
                // Optional original padding and a longer marker are preserved
                // whenever the surviving body still has its exact spelling.
                continue;
            }
        }
        let width = group.iter().map(|run| run.width).max().unwrap().max(
            body.split(|character| character != '`')
                .map(str::len)
                .max()
                .unwrap_or(0)
                + 1,
        );
        let marker = "`".repeat(width);
        let pad = if body.starts_with('`')
            || body.ends_with('`')
            || body.starts_with(' ') && body.ends_with(' ') && !body.trim().is_empty()
        {
            " "
        } else {
            ""
        };
        for (range, syntax) in [
            (&group[0].opening, format!("{marker}{pad}")),
            (&group.last().unwrap().closing, format!("{pad}{marker}")),
        ] {
            let replacement = document.encoding().encode_fragment(&syntax)?;
            if document.state().source.bytes_in(range.clone()).as_deref()
                != Some(replacement.as_slice())
            {
                support.push(super::SourcePatch::primary(range.clone(), replacement));
            }
        }
        for pair in group.windows(2) {
            super::source_edit::append_uncovered_deletions(&pair[0].closing, patches, &mut support);
            super::source_edit::append_uncovered_deletions(&pair[1].opening, patches, &mut support);
        }
    }
    patches.extend(support);
    Ok(())
}

pub(super) fn edited_source_fragment(
    document: &Document,
    content: &Range<usize>,
    patches: &[super::SourcePatch],
) -> Result<Vec<u8>, DocumentError> {
    if content.start > content.end
        || patches
            .iter()
            .any(|patch| patch.range().start > patch.range().end)
    {
        return Err(DocumentError::UnsupportedFormatting);
    }
    let mut body = document
        .state()
        .source
        .bytes_in(content.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let mut relevant = patches
        .iter()
        .filter(|patch| {
            patch.range().start < content.end && content.start < patch.range().end
                || patch.range().is_empty()
                    && content.start <= patch.range().start
                    && patch.range().start <= content.end
        })
        .collect::<Vec<_>>();
    relevant.sort_by_key(|patch| (patch.range().start, patch.range().end));
    for patch in relevant.into_iter().rev() {
        let start = patch.range().start.max(content.start) - content.start;
        let end = patch.range().end.min(content.end) - content.start;
        if start > end || end > body.len() {
            return Err(DocumentError::UnsupportedFormatting);
        }
        body.splice(start..end, patch.replacement().iter().copied());
    }
    Ok(body)
}

/// Remove code appearance from a subrange while retaining literal code on both
/// sides. Only the old delimiters and selected source extent are patched.
pub(super) fn clear_patches(
    document: &Document,
    span: &Range<usize>,
    selected: &Range<usize>,
) -> Result<Vec<(Range<usize>, String)>, DocumentError> {
    let content = document
        .projection()
        .source_range(span.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let source = document
        .projection()
        .source_range(selected.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let (opening, closing) =
        delimiter_ranges(document, &content)?.ok_or(DocumentError::UnsupportedFormatting)?;
    let bytes = document.source_bytes();
    let decoded = document
        .encoding()
        .decode_region(&bytes[opening.clone()], opening.start)?;
    let marker = "`".repeat(
        decoded
            .text
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count(),
    );
    let tree = document.projection().text_tree();
    let pad = |range: Range<usize>| -> Result<&'static str, DocumentError> {
        let first = tree.byte_chunk_at(range.start).first();
        let last = tree.byte_chunk_before(range.end).last();
        if first == Some(&b'`')
            || last == Some(&b'`')
            || (first == Some(&b' ')
                && last == Some(&b' ')
                && !tree
                    .is_blank(&range)
                    .map_err(DocumentError::FormattedTextStorage)?)
        {
            Ok(" ")
        } else {
            Ok("")
        }
    };
    let prefix = span.start..selected.start;
    let suffix = selected.end..span.end;
    let (open, prefix_end) = if prefix.is_empty() {
        (String::new(), String::new())
    } else {
        let pad = pad(prefix.clone())?;
        (format!("{marker}{pad}"), format!("{pad}{marker}"))
    };
    let (suffix_start, close) = if suffix.is_empty() {
        (String::new(), String::new())
    } else {
        let pad = pad(suffix)?;
        (format!("{marker}{pad}"), format!("{pad}{marker}"))
    };
    // A URL that is no longer code is an autolink, where escapes are text.
    let preceding = if prefix.is_empty() {
        document.autolink_prefix(opening.start)?
    } else {
        Some(prefix_end.clone())
    };
    let text = super::projection::escape_markdown_prose_in_encoding(
        preceding.as_deref(),
        &document.formatted_slice(selected.clone())?,
        document.encoding(),
    );
    Ok(vec![
        (opening, open),
        (source, format!("{prefix_end}{text}{suffix_start}")),
        (closing, close),
    ])
}
