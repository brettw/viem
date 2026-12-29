//! Format-owned classification of physical source breaks. The editable
//! Markdown projection folds prose whitespace and maps paragraph separators.
use super::line_endings::{LineEnding, LogicalUnit, NormalizedText};
use std::collections::BTreeSet;
use std::ops::Range;

/// CommonMark's blank line: only spaces and tabs. Other Unicode spaces, such
/// as NBSP, are paragraph content.
fn blank(text: &str) -> bool {
    text.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
}

/// Separator endings `first..=last` that precede blank lines: each pair is
/// one paragraph boundary and an unpaired ending is trivia, as at the end of
/// a document. In WYSIWYG, whitespace on the blank lines is never paragraph
/// text, including the lines left between pairs as editable empty paragraphs;
/// Source shows those lines literally. `start` begins the first boundary, so
/// a leading run also hides line 0.
fn push_blank_run(
    input: &NormalizedText,
    lines: &[Range<usize>],
    replacements: &mut Vec<(Range<usize>, &'static str, bool)>,
    start: usize,
    first: usize,
    last: usize,
) {
    let pairs = (last - first).div_ceil(2);
    if pairs == 0 {
        replacements.push((start..input.endings[last].normalized.end, "", false));
    }
    // An odd run that ends with the final line terminator keeps that
    // terminator as trivia. The last empty paragraph is then the blank row
    // before it (inside its quote, where typing belongs), not the boundary
    // after the terminator. An even run needs every ending as separators.
    let terminal = pairs > 0
        && (last - first + 1) % 2 == 1
        && last + 1 == input.endings.len()
        && lines[last + 1].is_empty();
    for pair in 0..pairs {
        let from = first + pair * 2;
        let to = if pair + 1 < pairs {
            from + 1
        } else if terminal {
            last - 1
        } else {
            last
        };
        if pair + 1 == pairs && terminal {
            let begin = if pair == 0 {
                start
            } else {
                input.endings[from].normalized.start
            };
            replacements.push((begin..input.endings[to].normalized.end, "\n", true));
            if !lines[last].is_empty() {
                replacements.push((lines[last].clone(), "", false));
            }
            replacements.push((input.endings[last].normalized.clone(), "", false));
            continue;
        }
        let begin = if pair == 0 {
            start
        } else {
            input.endings[from].normalized.start
        };
        replacements.push((begin..input.endings[to].normalized.end, "\n", true));
        if pair + 1 < pairs {
            let empty = lines[to + 1].clone();
            if !empty.is_empty() {
                replacements.push((empty, "", false));
            }
        }
    }
    // A final blank line after the run is the last (empty) paragraph's text.
    if last + 1 == input.endings.len()
        && !lines[last + 1].is_empty()
        && blank(&input.text[lines[last + 1].clone()])
    {
        replacements.push((lines[last + 1].clone(), "", false));
    }
}

fn source_at(input: &NormalizedText, at: usize) -> usize {
    input.source_at(at)
}

fn comment_at(
    input: &NormalizedText,
    syntax: &super::markdown_syntax::Blocks,
    at: usize,
) -> Option<Range<usize>> {
    let block = syntax
        .blocks
        .get(syntax.blocks.partition_point(|block| block.range.end <= at))
        .filter(|block| matches!(block.role, super::markdown_syntax::BlockRole::Html))
        .map(|block| &block.range);
    let inline = syntax
        .inline_html
        .get(syntax.inline_html.partition_point(|range| range.end <= at));
    [block, inline]
        .into_iter()
        .flatten()
        .find(|range| {
            range.start <= at
                && at < range.end
                && input.text[input.normalized_at(range.start)..].starts_with("<!--")
        })
        .cloned()
}

/// A comment preserves indentation beyond its list owner's columns. If a
/// tab straddles that boundary, its remaining columns retain the original tab
/// as their shared contributor rather than creating source bytes.
fn strip_comment_owner_prefix(
    input: &NormalizedText,
    line: &Range<usize>,
    indent: usize,
    replacements: &mut Vec<(Range<usize>, &'static str, bool)>,
) {
    let mut columns = 0;
    let mut end = line.start;
    for byte in input.text[line.clone()]
        .bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
    {
        if columns >= indent {
            break;
        }
        let next = columns + if byte == b'\t' { 4 - columns % 4 } else { 1 };
        if next > indent {
            if line.start < end {
                replacements.push((line.start..end, "", false));
            }
            replacements.push((end..end + 1, ["", " ", "  ", "   "][next - indent], false));
            return;
        }
        columns = next;
        end += 1;
    }
    if line.start < end {
        replacements.push((line.start..end, "", false));
    }
}

pub(super) fn source_lines(input: &NormalizedText) -> Vec<Range<usize>> {
    let mut start = 0;
    let mut lines = Vec::new();
    for ending in &input.endings {
        lines.push(start..ending.normalized.start);
        start = ending.normalized.end;
    }
    lines.push(start..input.text.len());
    lines
}

/// Only grammar-owned prose breaks may fold. Looking at the surrounding
/// physical lines invents breaks in code, HTML and empty container prefixes.
pub(super) fn markdown_soft_breaks_with_syntax(
    input: &NormalizedText,
    syntax: &super::markdown_syntax::Blocks,
) -> BTreeSet<usize> {
    input
        .endings
        .iter()
        .filter_map(|ending| {
            let soft = syntax
                .soft_breaks
                .get(
                    syntax
                        .soft_breaks
                        .partition_point(|range| range.end <= ending.source.start),
                )
                .is_some_and(|range| {
                    range.start <= ending.source.start && ending.source.end <= range.end
                });
            // Reference definitions stay visible, but their physical continuation
            // lines belong to the same deliberately literal paragraph.
            let definition = syntax
                .definitions
                .get(
                    syntax
                        .definitions
                        .partition_point(|range| range.end <= ending.source.start),
                )
                .is_some_and(|range| {
                    range.start <= ending.source.start && ending.source.end < range.end
                });
            (soft || definition).then_some(ending.normalized.start)
        })
        .collect()
}

/// A cooked Unicode stream still maps each output unit to exact physical
/// bytes. Each canonical pair of source endings is one mapped paragraph
/// newline; repeated pairs retain authored empty paragraphs. Deleting a
/// semantic boundary owns its complete physical separator extent.
pub(super) fn markdown(input: &NormalizedText) -> (NormalizedText, BTreeSet<usize>) {
    markdown_projection(input, true)
}

/// A band of lines from inside a document: its first line may follow earlier
/// blocks, so leading blank lines are not document-start separators.
pub(super) fn markdown_region(input: &NormalizedText) -> (NormalizedText, BTreeSet<usize>) {
    markdown_projection(input, false)
}

fn markdown_projection(
    input: &NormalizedText,
    document_start: bool,
) -> (NormalizedText, BTreeSet<usize>) {
    let syntax = super::markdown_syntax::Blocks::parse(
        &super::markdown_syntax::grammar_text(input),
        if document_start {
            super::markdown_syntax::ParseContext::Document
        } else {
            super::markdown_syntax::ParseContext::Interior
        },
    )
    .into_source_offsets(input);
    markdown_with_syntax(input, document_start, &syntax)
}

pub(super) fn markdown_with_syntax(
    input: &NormalizedText,
    document_start: bool,
    syntax: &super::markdown_syntax::Blocks,
) -> (NormalizedText, BTreeSet<usize>) {
    let soft = markdown_soft_breaks_with_syntax(input, syntax);
    let quotes = super::markdown_quotes::classify_with_syntax(input, syntax);
    // Count blank physical lines before any block. Quote stripping can empty
    // a line that still owns container markers, so judge the original text.
    let leading_blank = if document_start {
        source_lines(input)
            .iter()
            .take_while(|line| blank(&input.text[(*line).clone()]))
            .count()
    } else {
        0
    };
    if quotes.iter().any(|line| line.depth > 0) {
        let body = super::markdown_quotes::strip(input, &quotes);
        let body_soft = input
            .endings
            .iter()
            .zip(&body.endings)
            .filter_map(|(before, after)| {
                soft.contains(&before.normalized.start)
                    .then_some(after.normalized.start)
            })
            .collect();
        return markdown_projection_with_soft_breaks(&body, leading_blank, body_soft, syntax);
    }
    markdown_projection_with_soft_breaks(input, leading_blank, soft, syntax)
}

fn markdown_projection_with_soft_breaks(
    input: &NormalizedText,
    leading_blank: usize,
    mut soft: BTreeSet<usize>,
    syntax: &super::markdown_syntax::Blocks,
) -> (NormalizedText, BTreeSet<usize>) {
    let lines = source_lines(input);
    // Under Unix interpretation a CR on an otherwise empty physical line
    // is editable content. Folding either neighbor would move its ^M cell
    // into a paragraph and introduce a space that looks like indentation.
    if input.text.as_bytes().contains(&b'\r') {
        for (index, line) in lines.iter().enumerate() {
            if &input.text[line.clone()] == "\r" {
                if index > 0 {
                    soft.remove(&input.endings[index - 1].normalized.start);
                }
                if let Some(ending) = input.endings.get(index) {
                    soft.remove(&ending.normalized.start);
                }
            }
        }
    }
    let lists = super::markdown_blocks::classify_with_syntax(input, syntax);
    let quotes = super::markdown_quotes::classify_with_syntax(input, syntax);
    let mut replacements: Vec<(Range<usize>, &'static str, bool)> = Vec::new();
    let mut explicit = BTreeSet::new();
    let mut i = 0;
    // Blank lines before the first block separate nothing, so all of their
    // endings are surplus: pairs retain empty paragraphs, exactly as they do
    // after the last block, and a single leading blank line is trivia. Like
    // an unpaired terminal ending, Source keeps it as an ordinary line, and a
    // band from inside a document has no leading run.
    if leading_blank > 0 {
        if input.endings.is_empty() {
            if !lines[0].is_empty() {
                replacements.push((lines[0].clone(), "", false));
            }
        } else {
            let last = leading_blank.min(input.endings.len()) - 1;
            push_blank_run(input, &lines, &mut replacements, 0, 0, last);
            i = last + 1;
        }
    }
    while i < input.endings.len() {
        let text = &input.text[quotes[i].content_start..lines[i].end];
        let ending = &input.endings[i];
        let html = syntax
            .blocks
            .get(
                syntax
                    .blocks
                    .partition_point(|block| block.range.end <= ending.source.start),
            )
            .is_some_and(|block| {
                if !matches!(block.role, super::markdown_syntax::BlockRole::Html)
                    || block.range.start > ending.source.start
                {
                    return false;
                }
                if ending.source.end < block.range.end {
                    return true;
                }
                let start = input
                    .unit_at_or_after_source(block.range.start)
                    .map_or(ending.normalized.start, |unit| unit.normalized.start);
                super::projection::markdown_html_open_pre(
                    &input.text[start..ending.normalized.start],
                )
            });
        if html {
            // Markdown whitespace rules do not run inside passive HTML blocks.
            i += 1;
            continue;
        }
        let inline_code = syntax
            .inline_code
            .get(
                syntax
                    .inline_code
                    .partition_point(|range| range.end <= ending.source.start),
            )
            .is_some_and(|range| {
                range.start <= ending.source.start && ending.source.end <= range.end
            });
        if inline_code {
            replacements.push((ending.normalized.clone(), " ", false));
            i += 1;
            continue;
        }
        let hard = syntax
            .hard_breaks
            .get(
                syntax
                    .hard_breaks
                    .partition_point(|range| range.end <= ending.source.start),
            )
            .is_some_and(|range| {
                range.start <= ending.source.start && ending.source.end <= range.end
            });
        let code = syntax.code.get(
            syntax
                .code
                .partition_point(|code| code.range.end <= ending.source.start),
        );
        if code.is_some_and(|code| {
            code.range.start <= ending.source.start && ending.source.start < code.body_end
        }) {
            // Literal endings follow parser-owned code scopes. Removing quote
            // prefixes must not let a fence consume a different container.
            i += 1;
            continue;
        }
        if lists[i].as_ref().is_some_and(|line|
            line.marker.is_some() && input.text[line.content_start..lines[i].end].trim().is_empty()
                && lists.get(i + 1).and_then(Option::as_ref).is_some_and(|next|
                    !next.code && matches!((&line.kind, &next.kind),
                        (super::BlockKind::ListItem { ordered: a, ordinal: b, level: c, .. },
                         super::BlockKind::ListItem { ordered: d, ordinal: e, level: f, item_start: false, .. })
                            if (a, b, c) == (d, e, f)))) {
            // An empty marker is structure before its first body, not prose
            // that contributes a leading folded space or an empty paragraph.
            replacements.push((ending.normalized.clone(), "", false));
            i += 1;
            continue;
        }
        if soft.contains(&ending.normalized.start) {
            let end = lists
                .get(i + 1)
                .and_then(Option::as_ref)
                .filter(|line| line.marker.is_none())
                .map_or(ending.normalized.end, |line| line.content_start);
            let end = input.text[end..]
                .char_indices()
                .take_while(|(_, ch)| matches!(ch, ' ' | '\t'))
                .last()
                .map_or(end, |(offset, ch)| end + offset + ch.len_utf8());
            let start = input.text[..ending.normalized.start]
                .trim_end_matches([' ', '\t'])
                .len();
            replacements.push((start..end, " ", false));
        } else if lines
            .get(i + 1)
            .is_some_and(|line| blank(&input.text[line.clone()]))
        {
            let mut last = i;
            while last + 1 < input.endings.len() && blank(&input.text[lines[last + 1].clone()]) {
                last += 1;
            }
            if last > i {
                push_blank_run(
                    input,
                    &lines,
                    &mut replacements,
                    input.endings[i].normalized.start,
                    i,
                    last,
                );
                i = last;
            } else if !hard {
                push_blank_run(
                    input,
                    &lines,
                    &mut replacements,
                    ending.normalized.start,
                    i,
                    i,
                );
            } else {
                let count = if text.ends_with('\\') {
                    1
                } else {
                    text.len() - text.trim_end_matches(' ').len()
                };
                replacements.push((
                    ending.normalized.start - count..ending.normalized.end,
                    "\n",
                    true,
                ));
                explicit.insert(ending.source.end);
            }
        } else if hard {
            let count = if text.ends_with('\\') {
                1
            } else {
                text.len() - text.trim_end_matches(' ').len()
            };
            replacements.push((
                ending.normalized.start - count..ending.normalized.end,
                "\n",
                true,
            ));
            explicit.insert(ending.source.end);
        }
        i += 1;
    }
    let mut comment_owner: Option<(Range<usize>, usize)> = None;
    for (index, context) in lists.iter().enumerate() {
        let start = source_at(input, lines[index].start);
        let end = source_at(input, lines[index].end);
        let comment = comment_at(input, syntax, start);
        let comment_indent = comment.as_ref().and_then(|comment| {
            context
                .as_ref()
                .map(|context| context.content_indent)
                .or_else(|| {
                    comment_owner
                        .as_ref()
                        .filter(|(owner, _)| owner == comment)
                        .map(|(_, indent)| *indent)
                })
        });
        // Blank rows have no ListLine, but a continuous literal comment
        // remains inside the same parser-owned item as its preceding row.
        comment_owner = comment_at(input, syntax, end).and_then(|comment| {
            context
                .as_ref()
                .map(|context| context.content_indent)
                .or(comment_indent)
                .map(|indent| (comment, indent))
        });
        if let Some(indent) = comment_indent {
            strip_comment_owner_prefix(input, &lines[index], indent, &mut replacements);
            continue;
        }
        // Parser ranges may begin after the container's indentation. Match
        // the whole row so that extra literal code spaces are never stripped.
        let indented = syntax
            .code
            .get(syntax.code.partition_point(|code| code.range.end <= start))
            .is_some_and(|code| !code.fenced && code.range.start <= end && start < code.range.end);
        let definition = syntax
            .definitions
            .get(
                syntax
                    .definitions
                    .partition_point(|range| range.end <= start),
            )
            .is_some_and(|range| range.start <= end && start < range.end);
        if let Some(context) = context
            .as_ref()
            .filter(|context| context.marker.is_none() && !indented && !definition)
        {
            if context.content_start > lines[index].start
                && (index == 0 || !soft.contains(&input.endings[index - 1].normalized.start))
            {
                replacements.push((lines[index].start..context.content_start, "", false));
            }
        }
    }
    for (index, line) in lines.iter().enumerate() {
        let start = source_at(input, line.start);
        let end = source_at(input, line.end);
        let definition = syntax
            .definitions
            .get(
                syntax
                    .definitions
                    .partition_point(|range| range.end <= start),
            )
            .is_some_and(|range| range.start <= end && start < range.end);
        if !definition {
            continue;
        }
        let text = &input.text[line.clone()];
        let leading = text.len() - text.trim_start_matches([' ', '\t']).len();
        if leading > 0 && (index == 0 || !soft.contains(&input.endings[index - 1].normalized.start))
        {
            replacements.push((line.start..line.start + leading, "", false));
        }
        let trailing = text.trim_end_matches([' ', '\t']).len();
        if trailing < text.len()
            && input
                .endings
                .get(index)
                .is_none_or(|ending| !soft.contains(&ending.normalized.start))
        {
            replacements.push((line.start + trailing..line.end, "", false));
        }
    }
    replacements.sort_by_key(|(range, _, _)| range.start);
    let mut result = NormalizedText::new(input.encoding);
    let mut cursor = 0;
    for (range, value, hard) in replacements {
        // As in the unit walk, only consume a replacement at its exact
        // start. An overlapping replacement cannot own a partial span.
        if range.start < cursor {
            break;
        }
        result.append_range(input, cursor..range.start);
        cursor = range.end;
        if value.is_empty() {
            continue;
        }
        let source = input
            .source_hull(&range)
            .expect("nonempty Markdown separator");
        let normalized = result.text.len()..result.text.len() + value.len();
        result.text.push_str(value);
        result.push_unit(LogicalUnit {
            normalized: normalized.clone(),
            source: source.clone(),
            decoding_diagnostic: None,
        });
        if hard {
            result.endings.push(LineEnding {
                normalized,
                source,
                original: input
                    .endings
                    .get(
                        input
                            .endings
                            .partition_point(|ending| ending.normalized.end < range.end),
                    )
                    .map_or(super::FileFormat::Unix, |ending| ending.original),
            });
        }
    }
    result.append_range(input, cursor..input.text.len());
    (result, explicit)
}
