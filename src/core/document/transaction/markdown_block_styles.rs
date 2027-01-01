//! Supporting syntax edits when a flowed Markdown paragraph becomes a heading
//! or list item, or when removing that syntax would join neighboring prose.
use super::{Document, DocumentError, SourcePatch, TextEdit};
use crate::document::{line_endings, paragraph_flow, BlockKind};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// Removing literal text can expose punctuation as newly active Markdown:
/// deleting `!` from an unsupported image spelling, for example, must leave
/// the displayed brackets rather than silently turn them into a hidden link.
/// Reparse only the affected physical lines and escape only retained literal
/// contributors which that candidate would consume as syntax.
pub(super) fn preserve_retained_literals(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    preserve_retained_literals_in_regions(document, edits, &[], patches)
}

/// Repairing a paired inline scope can activate previously literal markers
/// anywhere within that scope. Those grammar dependencies extend inspection,
/// while only the original requested ranges count as selected content.
pub(super) fn preserve_retained_literals_in_regions(
    document: &Document,
    edits: &[TextEdit],
    regions: &[Range<usize>],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    // Escaping one character of a run can leave the next one to pair
    // instead. Each pass that changes anything protects another retained
    // contributor, which later passes skip.
    for _ in 0..8 {
        let before = patches.len();
        preserve_retained_literals_pass(document, edits, regions, patches)?;
        if patches.len() == before {
            break;
        }
    }
    Ok(())
}

fn preserve_retained_literals_pass(
    document: &Document,
    edits: &[TextEdit],
    regions: &[Range<usize>],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let mut support = Vec::new();
    let mut bands = LocalBandCache::default();
    let selected = OverlapIndex::new(edits.iter().map(|edit| edit.range.clone()));
    let patched = OverlapIndex::new(patches.iter().map(|patch| patch.range.clone()));
    for edit in edits {
        if document
            .projection()
            .markdown_replacement_begins_in_code(&edit.range)
            || document
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| block.markdown_html)
        {
            continue;
        }
        let text = document.projection().text_tree();
        let is_boundary = |ch: char| ch.is_ascii_punctuation() || matches!(ch, ' ' | '\t');
        let mut start = edit.range.start;
        let mut end = edit.range.end;
        if !edit.replacement.is_empty() {
            // A whitespace-only body can contain an inline HTML hard break.
            // Typing after that break may make Markdown trim the original
            // indentation before it, even though it is another logical row.
            for block in document.projection().blocks_for_region(&edit.range) {
                if block.range.start >= start {
                    continue;
                }
                let mut inspected = block.range.start;
                while inspected < block.range.end {
                    let chunk = text.byte_chunk_at(inspected);
                    let length = chunk.len().min(block.range.end - inspected);
                    if length == 0
                        || !chunk[..length]
                            .iter()
                            .all(|byte| matches!(byte, b' ' | b'\t' | b'\n'))
                    {
                        break;
                    }
                    inspected += length;
                }
                if inspected == block.range.end {
                    start = block.range.start;
                }
            }
        }
        if !edit.replacement.contains('\n')
            && text
                .slice(edit.range.clone())
                .is_ok_and(|value| value.contains('\n'))
        {
            // Paragraph boundaries prevent inline delimiters from pairing.
            // A join can activate punctuation anywhere in the two adjacent
            // lines, even when letters separate it from the edited boundary.
            if let Some(line) = document
                .projection()
                .hard_line_at_offset(start)
                .and_then(|index| document.projection().hard_line_range(index))
            {
                start = line.start;
            }
            if let Some(line) = document
                .projection()
                .hard_line_at_offset(end)
                .and_then(|index| document.projection().hard_line_range(index))
            {
                end = line.end;
            }
        }
        for region in regions
            .iter()
            .filter(|region| region.start <= edit.range.end && edit.range.start <= region.end)
        {
            start = start.min(region.start);
            end = end.max(region.end);
        }
        while let Some(previous) = document.previous_grapheme_boundary(start) {
            if !text
                .slice(previous..start)
                .map_err(DocumentError::FormattedTextStorage)?
                .chars()
                .all(is_boundary)
            {
                break;
            }
            start = previous;
        }
        while let Some(next) = document.next_grapheme_boundary(end) {
            if !text
                .slice(end..next)
                .map_err(DocumentError::FormattedTextStorage)?
                .chars()
                .all(is_boundary)
            {
                break;
            }
            end = next;
        }
        let spans = document
            .projection()
            .provenance_for_region(&(start..end))
            .into_iter()
            .filter(|span| {
                !span.formatted.is_empty()
                    && !span.source.is_empty()
                    // A boundary join can start outside a code owner even
                    // while this retained contributor remains literal code.
                    // Prose escapes would themselves become visible there.
                    && !document.projection().markdown_replacement_begins_in_code(&span.formatted)
                    && !selected.overlaps(&span.formatted)
                    && !patched.overlaps(&span.source)
                    && text
                        .slice(span.formatted.clone())
                        .is_ok_and(|text| text.chars().all(|ch| ch.is_ascii_punctuation() || matches!(ch, ' ' | '\t')))
            })
            .collect::<Vec<_>>();
        let Some(last) = spans.last() else {
            continue;
        };
        // Inline delimiters pair across a paragraph's folded line endings,
        // so a marker the edit activates can close an opener on an earlier
        // row. Check the whole paragraph when it is small.
        let (band, boundary) = paragraph_band(document, &(start..end), &last.source)
            .unwrap_or((start..end, last.source.clone()));
        let Some(candidate) = bands.project(document, &band, &boundary, patches, 0)? else {
            continue;
        };
        let projected = &candidate.projected;
        for span in spans {
            let visible = text
                .slice(span.formatted.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            if document.state().source.bytes_in(span.source.clone())
                != Some(document.encoding().encode_fragment(&visible)?)
            {
                continue;
            }
            let at = candidate.patched_start(&span.source)?;
            let after = at..at + span.source.len();
            if visible.chars().all(|ch| matches!(ch, ' ' | '\t')) {
                if let Some(previous) = document
                    .projection()
                    .provenance_touching(&(span.formatted.start..span.formatted.start))
                    .into_iter()
                    .find(|previous| {
                        !previous.formatted.is_empty()
                            && previous.formatted.end == span.formatted.start
                            && previous.source.end < span.source.start
                    })
                {
                    // A trailing whitespace row has no visible folded
                    // break. Once it gains text, retain that old absence
                    // rather than introduce an extra space before it.
                    let gap = previous.source.end..span.source.start;
                    let bytes = document
                        .state()
                        .source
                        .bytes_in(gap.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    let decoded = document.encoding().decode_region(&bytes, gap.start)?;
                    if line_endings::normalize(&decoded, document.file_format()).text == "\n"
                        && !patches
                            .iter()
                            .any(|patch| patch.range.start < gap.end && gap.start < patch.range.end)
                    {
                        if let Some(row) = document
                            .state()
                            .source_hard_lines
                            .line_at_offset(span.source.start)
                            .and_then(|index| document.state().source_hard_lines.get(index))
                        {
                            let bytes = document
                                .state()
                                .source
                                .bytes_in(row.clone())
                                .ok_or(DocumentError::AmbiguousProjection)?;
                            if document
                                .encoding()
                                .decode_region(&bytes, row.start)?
                                .text
                                .trim()
                                .is_empty()
                            {
                                support.push(SourcePatch::primary(gap, Vec::new()));
                            }
                        }
                    }
                }
            }
            if !projected
                .provenance_contained_in_source(&after)
                .iter()
                .any(|mapped| {
                    mapped.source == after
                        && !mapped.formatted.is_empty()
                        && projected
                            .text_tree()
                            .slice(mapped.formatted.clone())
                            .as_deref()
                            == Ok(visible.as_str())
                })
            {
                if visible.chars().all(|ch| matches!(ch, ' ' | '\t')) {
                    // Materializing a whitespace-only line can turn its
                    // retained spaces into hidden Markdown indentation.
                    // Protect only contributors the candidate would consume.
                    let syntax = visible
                        .chars()
                        .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                        .collect::<String>();
                    support.push(SourcePatch::primary(
                        span.source.clone(),
                        document.encoding().encode_fragment(&syntax)?,
                    ));
                } else {
                    escape_retained_punctuation(document, span.formatted.start, &mut support)?;
                }
            }
        }
    }
    support.sort_by_key(|patch| (patch.range.start, patch.range.end));
    support.dedup_by(|left, right| left.range == right.range);
    patches.extend(support);
    Ok(())
}

/// A consumed physical break also owns the following line's hidden quote or
/// list-continuation prefix. Otherwise that prefix becomes visible mid-line.
pub(super) fn preserve_deleted_source_prefixes(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let mut support = Vec::new();
    for edit in edits
        .iter()
        .filter(|edit| !edit.range.is_empty() || edit.replacement.contains('\n'))
    {
        let band = edit.range.start.saturating_sub(1)
            ..(edit.range.end + 1).min(document.projection().text_tree().byte_len());
        for span in document.projection().provenance_for_region(&band) {
            if span.source.is_empty() {
                continue;
            }
            let visible = document
                .projection()
                .text_tree()
                .slice(span.formatted.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            if visible != " " && visible != "\n" {
                continue;
            }
            let blocks = document.projection().blocks_for_region(&span.formatted);
            if blocks.iter().any(|block| block.style.is_code_block()) {
                continue;
            }
            let bytes = document
                .state()
                .source
                .bytes_in(span.source.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = document
                .encoding()
                .decode_region(&bytes, span.source.start)?;
            let normalized = line_endings::normalize(&decoded, document.file_format());
            for ending in normalized.endings {
                // Retained-break replacements keep their physical prefix.
                if !patches.iter().any(|patch| {
                    patch.range.start <= ending.source.start
                        && ending.source.end <= patch.range.end
                        && !document
                            .encoding()
                            .decode_region(&patch.replacement, patch.range.start)
                            .is_ok_and(|decoded| {
                                decoded.text.contains(document.file_format().spelling())
                            })
                }) {
                    continue;
                }
                let Some(line) = document
                    .state()
                    .source_hard_lines
                    .line_at_offset(ending.source.end)
                    .and_then(|index| document.state().source_hard_lines.get(index))
                else {
                    continue;
                };
                let bytes = document
                    .state()
                    .source
                    .bytes_in(line.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let decoded = document.encoding().decode_region(&bytes, line.start)?;
                let mut prefix = super::super::markdown_quotes::prefix(&decoded.text);
                if blocks
                    .iter()
                    .any(|block| matches!(block.kind, BlockKind::ListItem { .. }))
                {
                    let body = &decoded.text[prefix..];
                    let indent = body.len() - body.trim_start_matches([' ', '\t']).len();
                    let marker = super::super::markdown_blocks::marker_prefix_length(body);
                    let hidden_marker = if let Some(length) = marker {
                        let start = line.start
                            + document
                                .encoding()
                                .encode_fragment(&decoded.text[..prefix + indent])?
                                .len();
                        let end = line.start
                            + document
                                .encoding()
                                .encode_fragment(&decoded.text[..prefix + length])?
                                .len();
                        (!document
                            .projection()
                            .provenance_contained_in_source(&(start..end))
                            .iter()
                            .any(|span| !span.formatted.is_empty()))
                        .then_some(length)
                    } else {
                        None
                    };
                    // A numbered-looking continuation can be literal prose.
                    // Its digits and punctuation survive deletion of the fold.
                    prefix += hidden_marker.unwrap_or(indent);
                    if hidden_marker.is_some() {
                        if let Some(task) = super::super::markdown_blocks::task_prefix_length(
                            &decoded.text[prefix..],
                        ) {
                            let start = decoded
                                .source_boundary(prefix)
                                .ok_or(DocumentError::AmbiguousProjection)?;
                            let end = decoded
                                .source_boundary(prefix + task)
                                .ok_or(DocumentError::AmbiguousProjection)?;
                            if !document
                                .projection()
                                .provenance_contained_in_source(&(start..end))
                                .iter()
                                .any(|span| !span.formatted.is_empty())
                            {
                                prefix += task;
                            }
                        }
                    }
                }
                if prefix > 0 {
                    let end = line.start
                        + document
                            .encoding()
                            .encode_fragment(&decoded.text[..prefix])?
                            .len();
                    super::super::source_edit::append_uncovered_deletions(
                        &(line.start..end),
                        patches,
                        &mut support,
                    );
                }
            }
        }
    }
    patches.extend(support);
    Ok(())
}

/// Removing or typing beside a lone CR ends its special paragraph flow.
/// Give the surviving row boundaries their ordinary Markdown spelling in
/// the same transaction, while the original row still identifies them.
pub(super) fn carriage_return_row_support(
    document: &Document,
    edits: &[TextEdit],
) -> Result<Vec<SourcePatch>, DocumentError> {
    let projection = document.projection();
    let text = projection.text_tree();
    let mut support = BTreeMap::new();
    for edit in edits {
        for at in [edit.range.start, edit.range.end] {
            if text.byte_chunk_at(at).first() != Some(&b'\r')
                && (at == 0 || text.byte_chunk_at(at - 1).first() != Some(&b'\r'))
            {
                continue;
            }
            let Some(line) = projection
                .hard_line_at_offset(at)
                .and_then(|i| projection.hard_line_range(i))
            else {
                continue;
            };
            if line.len() != 1 || text.byte_chunk_at(line.start).first() != Some(&b'\r') {
                continue;
            }
            let Some(block) = projection
                .blocks_for_region(&line)
                .into_iter()
                .find(|block| {
                    block.range == line
                        && block.kind == BlockKind::Paragraph
                        && !block.markdown_html
                })
            else {
                continue;
            };
            if crate::document::edit_boundary::is_code_paragraph(document, &block)? {
                continue;
            }
            let removes_body = edit.replacement.is_empty()
                && edit.range.start <= line.start
                && line.end <= edit.range.end;
            let Some(control) = projection.source_range(line.clone()) else {
                continue;
            };
            let probe = SourcePatch::primary(control, document.encoding().encode_fragment("x")?);
            let context = line.start.saturating_sub(1)..line.end;
            for boundary in [line.start.checked_sub(1), Some(line.end)]
                .into_iter()
                .flatten()
            {
                if boundary >= text.byte_len() || edit.range.contains(&boundary) {
                    continue;
                }
                let Some(source) = hard_boundary_contributor(document, boundary..boundary + 1)
                else {
                    continue;
                };
                let ending = document
                    .encoding()
                    .encode_fragment(document.file_format().spelling())?;
                if source.len() == ending.len()
                    && document.source_bytes_in(source.clone())? == ending
                {
                    // A heading already separates a nonempty body. Only an
                    // ending that folds beside ordinary text needs doubling.
                    if !removes_body {
                        if let Some(candidate) = project_local_candidate_with_limit(
                            document,
                            &context,
                            &source,
                            std::slice::from_ref(&probe),
                            false,
                            Some(32768),
                        )? {
                            if candidate.contributor_survives(&source, "\n")? {
                                continue;
                            }
                        }
                    }
                    let separator = format!(
                        "{}{}",
                        "> ".repeat(block.quote_depth),
                        document.file_format().spelling()
                    );
                    support.insert(source.end, document.encoding().encode_fragment(&separator)?);
                }
            }
        }
    }
    Ok(support
        .into_iter()
        .map(|(at, bytes)| SourcePatch::primary(at..at, bytes))
        .collect())
}

/// Deleting a physical-line body can expose a formerly folded newline or
/// list-prefix whitespace. Preserve each retained visible space as an entity
/// only when the locally reparsed source would otherwise consume it.
pub(super) fn preserve_deleted_boundary_spaces(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let projection = document.projection();
    let mut seen = BTreeSet::new();
    let mut bands = LocalBandCache::default();
    let mut generation = 0;
    let selected = OverlapIndex::new(edits.iter().map(|edit| edit.range.clone()));
    // Removed patches may linger in the index; that only costs a scan.
    let mut patched = OverlapIndex::new(patches.iter().map(|patch| patch.range.clone()));
    let mut added: Vec<Range<usize>> = Vec::new();
    for edit in edits
        .iter()
        .filter(|edit| !edit.range.is_empty() || edit.replacement.contains('\n'))
    {
        let mut band = edit.range.start.saturating_sub(1)
            ..(edit.range.end + 1).min(projection.text_tree().byte_len());
        // Deleting the last letter beside a retained CR can leave that CR
        // alone on its source line. Check the folded space on its far side.
        let text = projection.text_tree();
        if edit.range.start > 0 && text.byte_chunk_at(edit.range.start - 1).first() == Some(&b'\r')
        {
            band.start = band.start.saturating_sub(1);
        }
        if text.byte_chunk_at(edit.range.end).first() == Some(&b'\r') {
            band.end = (band.end + 1).min(text.byte_len());
        }
        for span in projection.provenance_for_region(&band) {
            let visible = projection
                .text_tree()
                .slice(span.formatted.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            if !seen.insert((span.source.start, span.source.end))
                || span.source.is_empty()
                || selected.overlaps(&span.formatted)
                || visible != " " && visible != "\n"
                || projection.markdown_replacement_begins_in_code(&span.formatted)
                // Most contributors overlap no patch at all; scan the
                // patches only for those that do.
                || (patched.overlaps(&span.source) || added.iter().any(|range| {
                    range.start < span.source.end && span.source.start < range.end
                })) && patches.iter().any(|patch| {
                    patch.range.start < span.source.end && span.source.start < patch.range.end
                        && !(span.source.start <= patch.range.start
                            && patch.range.end <= span.source.end
                            && patch.replacement.is_empty())
                })
            {
                continue;
            }
            let replacement = if visible == "\n" {
                // A retained hard break also needs protection when deleting
                // all of its preceding body turns the source row into a blank
                // separator. The candidate below decides whether it survives.
                let bytes = document
                    .state()
                    .source
                    .bytes_in(span.source.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let decoded = document
                    .encoding()
                    .decode_region(&bytes, span.source.start)?;
                let raw = line_endings::normalize(&decoded, document.file_format());
                if raw.text != "  \n" && raw.text != "\\\n" {
                    continue;
                }
                "<br>".to_owned()
            } else {
                "&#32;".to_owned()
            };
            let Some(candidate) =
                bands.project(document, &band, &span.source, patches, generation)?
            else {
                continue;
            };
            let start = candidate.patched_start(&span.source)?;
            let end = start + span.source.len();
            let survives = candidate.units_starting_at(start).iter().any(|unit| {
                end <= unit.source.end
                    && candidate
                        .projected
                        .text_tree()
                        .slice(unit.formatted.clone())
                        .as_deref()
                        == Ok(visible.as_str())
            });
            if !survives {
                generation += 1;
                // The folded contributor can already contain a supporting
                // removal of its old list indentation. Rewrite that shared
                // contributor once, including the consumed indentation.
                patches.retain(|patch| {
                    !(span.source.start <= patch.range.start
                        && patch.range.end <= span.source.end
                        && patch.replacement.is_empty()
                        && !patch.range.is_empty())
                });
                added.push(span.source.clone());
                let patch = SourcePatch::primary(
                    span.source,
                    document.encoding().encode_fragment(&replacement)?,
                );
                if visible == " " {
                    document.protect_url_before_reference(span.formatted.start, patch, patches)?;
                } else {
                    patches.push(patch);
                }
                if added.len() > 64 {
                    patched = OverlapIndex::new(patches.iter().map(|patch| patch.range.clone()));
                    added.clear();
                }
            }
        }
    }
    Ok(())
}

/// Once an entire continuation body is gone, its old indentation is no
/// longer list syntax and would become literal text on the remaining row.
pub(super) fn remove_empty_continuation_prefixes(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let mut seen = BTreeSet::new();
    let mut support = Vec::new();
    for edit in edits.iter().filter(|edit| !edit.range.is_empty()) {
        if !document
            .projection()
            .blocks_for_region(&edit.range)
            .iter()
            .any(|block| {
                matches!(block.kind, BlockKind::ListItem { .. }) && !block.style.is_code_block()
            })
        {
            continue;
        }
        for span in document.projection().provenance_for_region(&edit.range) {
            let Some(line) = document
                .state()
                .source_hard_lines
                .line_at_offset(span.source.start)
                .and_then(|index| document.state().source_hard_lines.get(index))
            else {
                continue;
            };
            if !seen.insert(line.start) {
                continue;
            }
            let bytes = document
                .state()
                .source
                .bytes_in(line.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = document.encoding().decode_region(&bytes, line.start)?;
            let quote_prefix = super::super::markdown_quotes::prefix(&decoded.text);
            let body = &decoded.text[quote_prefix..];
            let prefix = quote_prefix + body.len() - body.trim_start_matches([' ', '\t']).len();
            if prefix == quote_prefix
                || super::super::markdown_blocks::marker_prefix_length(body).is_some()
            {
                continue;
            }
            let normalized = line_endings::normalize(&decoded, document.file_format());
            let end = normalized
                .endings
                .last()
                .map_or(line.end, |ending| ending.source.start);
            let body_start = line.start
                + document
                    .encoding()
                    .encode_fragment(&decoded.text[..prefix])?
                    .len();
            // Joining the next body into a generated empty paragraph
            // consumes its placeholder but still uses this indentation.
            if document
                .state()
                .source
                .placeholder_in(line.clone())
                .is_some()
                && patches
                    .iter()
                    .any(|patch| patch.range.start <= end && end < patch.range.end)
            {
                continue;
            }
            if body_start >= end
                || document
                    .projection()
                    .provenance_contained_in_source(&(line.start..body_start))
                    .iter()
                    .any(|span| !span.formatted.is_empty())
            {
                continue;
            }
            let mut uncovered = Vec::new();
            super::super::source_edit::append_uncovered_deletions(
                &(body_start..end),
                patches,
                &mut uncovered,
            );
            if uncovered.is_empty()
                && !patches.iter().any(|patch| {
                    !patch.replacement.is_empty()
                        && patch.range.start < end
                        && body_start < patch.range.end
                })
            {
                super::super::source_edit::append_uncovered_deletions(
                    &(line.start
                        + document
                            .encoding()
                            .encode_fragment(&decoded.text[..quote_prefix])?
                            .len()..body_start),
                    patches,
                    &mut support,
                );
            }
        }
    }
    patches.extend(support);
    Ok(())
}

/// Ordered edits starting here can remove a body in several adjacent
/// pieces. The boundary repair and the local parser must agree when the
/// last piece leaves an empty paragraph.
pub(super) fn empties_body(edits: &[TextEdit], range: &Range<usize>) -> bool {
    let mut at = range.start;
    for edit in edits {
        if edit.range.start != at || !edit.replacement.is_empty() {
            break;
        }
        at = edit.range.end;
        if at >= range.end {
            return at == range.end && !range.is_empty();
        }
    }
    false
}

/// Give a retained paragraph a body only if the deletion removes all
/// of its syntax. An authored anchor can already hold the paragraph open.
pub(super) fn preserve_empty_body(
    document: &Document,
    block: &super::super::Block,
    patches: &mut [SourcePatch],
) -> Result<(), DocumentError> {
    let start = document.markdown_body_start(block)?;
    // A whole-paragraph deletion (including clearing the sole paragraph)
    // owns the list prefix too. Only a retained owner needs an empty body.
    if patches
        .iter()
        .any(|patch| patch.range.start < start && start <= patch.range.end)
    {
        return Ok(());
    }
    let end = document
        .projection()
        .source_insertion_point(block.range.end, false)
        .ok_or(DocumentError::AmbiguousProjection)?;
    let (_, line) = document.physical_line_ranges(document.physical_line_index_at_source(end)?)?;
    let mut retained = Vec::new();
    super::super::source_edit::append_uncovered_deletions(
        &(start..line.end),
        patches,
        &mut retained,
    );
    if retained.is_empty() {
        if let Some(patch) = patches.iter_mut().find(|patch| {
            patch.range.start < end && end <= patch.range.end && patch.replacement.is_empty()
        }) {
            patch.replacement = document
                .encoding()
                .encode_fragment(super::super::markdown_quotes::PLACEHOLDER)?;
        }
    }
    Ok(())
}

/// An emptied continuation paragraph joins its two physical separators into
/// one run. Preserve both retained logical boundaries: Markdown represents two
/// paragraph boundaries with four physical endings, not three. An emptied
/// first or last paragraph similarly needs a pair of endings on its inner side.
pub(super) fn preserve_empty_continuation_paragraphs(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let projection = document.projection();
    for (index, edit) in edits.iter().enumerate() {
        if edit.range.is_empty() || !edit.replacement.is_empty() {
            continue;
        }
        for block in projection.blocks_for_region(&edit.range) {
            if block.range.is_empty()
                || block.style.is_code_block()
                || !matches!(
                    block.kind,
                    BlockKind::Paragraph
                        | BlockKind::ListItem {
                            item_start: false,
                            ..
                        }
                )
                || !empties_body(&edits[index..], &block.range)
            {
                continue;
            }
            let first = block.range.start == 0;
            let terminal = block.range.end == projection.text_tree().byte_len();
            if first && terminal {
                continue;
            }
            // Separator endings pair up wherever they occur, including at the
            // document's edges: a boundary on each side needs four, a paragraph
            // at either edge only its inner two.
            let required_endings = if first || terminal { 2 } else { 4 };
            let mut boundaries = Vec::new();
            if !first {
                boundaries.push(block.range.start - 1..block.range.start);
            }
            if !terminal {
                boundaries.push(block.range.end..block.range.end + 1);
            }
            if edits.iter().any(|other| {
                boundaries.iter().any(|boundary| {
                    other.range.start < boundary.end && boundary.start < other.range.end
                })
            }) {
                continue;
            }
            // Blank lines can preserve the paragraph count but cannot
            // own list indentation. Supply a body before prefix cleanup.
            if matches!(block.kind, BlockKind::ListItem { .. }) && !block.markdown_html {
                preserve_empty_body(document, &block, patches)?;
                continue;
            }
            let mut count = 0;
            let mut implicit_boundary = false;
            for boundary in boundaries {
                let Some(source) = hard_boundary_contributor(document, boundary) else {
                    implicit_boundary = true;
                    count = required_endings;
                    break;
                };
                let bytes = document
                    .state()
                    .source
                    .bytes_in(source.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let decoded = document.encoding().decode_region(&bytes, source.start)?;
                let normalized = line_endings::normalize(&decoded, document.file_format());
                if !normalized.text.split('\n').all(|line| {
                    line[super::super::markdown_quotes::prefix(line)..]
                        .chars()
                        .all(char::is_whitespace)
                }) {
                    implicit_boundary = true;
                    count = required_endings;
                    break;
                }
                count += normalized.endings.len();
            }
            if implicit_boundary && block.kind == BlockKind::Paragraph && !block.markdown_html {
                // Hidden structural syntax (for example a setext underline)
                // owns a boundary here. Retain the emptied paragraph's body
                // without changing that syntax or an unselected neighbor.
                let at = projection
                    .source_insertion_point(block.range.end, false)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                if let Some(patch) = patches.iter_mut().find(|patch| {
                    patch.range.end == at && patch.replacement.is_empty() && !patch.range.is_empty()
                }) {
                    patch.replacement = document.encoding().encode_fragment("<span></span>")?;
                    continue;
                }
            }
            if count >= required_endings {
                continue;
            }
            let at = projection
                .source_insertion_point(block.range.end, false)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let source_line = document
                .state()
                .source_hard_lines
                .line_at_offset(at)
                .and_then(|index| document.state().source_hard_lines.get(index))
                .ok_or(DocumentError::AmbiguousProjection)?;
            let bytes = document
                .state()
                .source
                .bytes_in(source_line.start..at)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = document
                .encoding()
                .decode_region(&bytes, source_line.start)?;
            let prefix = &decoded.text[..super::super::markdown_quotes::prefix(&decoded.text)];
            let separator = format!("{}{prefix}", document.file_format().spelling());
            let added = document
                .encoding()
                .encode_fragment(&separator.repeat(required_endings - count))?;
            if let Some(patch) = patches.iter_mut().find(|patch| patch.range.end == at) {
                patch.replacement.extend(added);
            } else {
                patches.push(SourcePatch::primary(at..at, added));
            }
        }
    }
    Ok(())
}

/// A new source line must not reinterpret retained text as block syntax or
/// turn an existing folded source break into another hard boundary. Preserve
/// only those exposed contributors; authored text keeps its own translation.
pub(super) fn preserve_split_literals(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    preserve_split_heading_closings(document, edits, patches)?;
    let projection = document.projection();
    let mut support = Vec::new();
    for edit in edits {
        if projection.markdown_replacement_begins_in_code(&edit.range)
            || projection
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| block.markdown_html)
        {
            continue;
        }
        // Inserting an escaped delimiter can split a previously literal run
        // into matching code/emphasis delimiters. Escape the adjacent visible
        // run as one grammatical contributor, leaving semantic markers alone.
        for character in edit
            .replacement
            .chars()
            .filter(|character| matches!(character, '`' | '*' | '_'))
            .collect::<BTreeSet<_>>()
        {
            // Bounded reads; the flat text would be retained by this state.
            let byte_at = |at: usize| projection.text_tree().byte_chunk_at(at).first().copied();
            let mut start = edit.range.start;
            while start > 0 && byte_at(start - 1) == Some(character as u8) {
                start -= character.len_utf8();
            }
            let mut end = edit.range.end;
            while byte_at(end) == Some(character as u8) {
                end += character.len_utf8();
            }
            for at in (start..edit.range.start).chain(edit.range.end..end) {
                escape_retained_punctuation(document, at, &mut support)?;
            }
        }
        if !edit.replacement.contains('\n') {
            continue;
        }
        let list = projection
            .blocks_for_region(&edit.range)
            .into_iter()
            .find(|block| {
                block.range.start <= edit.range.start
                    && edit.range.end <= block.range.end
                    && matches!(block.kind, BlockKind::ListItem { .. })
            });
        // Splitting a list's inherited scope can expose indentation on any
        // continuation line of that paragraph, not only beside the caret.
        let band = list.map_or_else(
            || {
                let mut end = document
                    .next_grapheme_boundary(edit.range.end)
                    .unwrap_or(edit.range.end);
                // A hard break retained at the new line's start may be a tag
                // alone on its source row, which would begin an HTML block
                // there. Check the folded ending after it as well.
                if projection
                    .hard_breaks_for_region(&(edit.range.end..end))
                    .contains(&edit.range.end)
                {
                    end = document.next_grapheme_boundary(end).unwrap_or(end);
                }
                document
                    .previous_grapheme_boundary(edit.range.start)
                    .unwrap_or(edit.range.start)..end
            },
            |block| block.range,
        );
        let mut folded = Vec::new();
        for span in projection.provenance_for_region(&band) {
            if span.formatted.len() != 1
                || span.source.is_empty()
                || projection
                    .text_tree()
                    .byte_chunk_at(span.formatted.start)
                    .first()
                    != Some(&b' ')
                || edits.iter().any(|edit| {
                    edit.range.start < span.formatted.end && span.formatted.start < edit.range.end
                })
            {
                continue;
            }
            let bytes = document
                .state()
                .source
                .bytes_in(span.source.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = document
                .encoding()
                .decode_region(&bytes, span.source.start)?;
            let normalized = line_endings::normalize(&decoded, document.file_format());
            if !normalized.endings.is_empty()
                && normalized.text.split('\n').all(|row| {
                    row[crate::document::markdown_quotes::prefix(row)..]
                        .chars()
                        .all(char::is_whitespace)
                })
            {
                folded.push(span);
            }
        }
        if let Some(last) = folded.last() {
            if let Some(candidate) =
                project_local_candidate(document, &band, &last.source, patches, false)?
            {
                for span in folded {
                    if !candidate.contributor_survives(&span.source, " ")? {
                        support.push(SourcePatch::primary(
                            span.source,
                            document.encoding().encode_fragment("&#32;")?,
                        ));
                    }
                }
            }
        }
        if !edit.replacement.ends_with('\n') {
            continue;
        }
        let line_end = projection
            .hard_line_at_offset(edit.range.end)
            .and_then(|line| projection.hard_line_range(line))
            .map_or(edit.range.end, |line| line.end.max(edit.range.end));
        let line = projection
            .text_tree()
            .slice(edit.range.end..line_end)
            .map_err(DocumentError::FormattedTextStorage)?;
        let line = line.as_str();
        let whitespace = line
            .bytes()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        for span in projection.provenance_for_region(&(edit.range.end..edit.range.end + whitespace))
        {
            if span.formatted.is_empty() || span.source.is_empty() {
                continue;
            }
            let body = projection
                .text_tree()
                .slice(span.formatted.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            if body.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
                let syntax = body
                    .bytes()
                    .map(|byte| if byte == b' ' { "&#32;" } else { "&#9;" })
                    .collect::<String>();
                support.push(SourcePatch::primary(
                    span.source,
                    document.encoding().encode_fragment(&syntax)?,
                ));
            }
        }
        let indent = line.bytes().take_while(|byte| *byte == b' ').count();
        let (_, kind) = crate::document::projection::markdown_block_prefix(line, 0, line.len());
        let punctuation = match kind {
            BlockKind::Heading(_) => Some(0),
            BlockKind::ListItem { ordered: true, .. } => Some(
                indent
                    + line[indent..]
                        .bytes()
                        .take_while(u8::is_ascii_digit)
                        .count(),
            ),
            BlockKind::ListItem { .. } => Some(indent),
            BlockKind::Paragraph
                if line[indent..].starts_with('>')
                    || crate::document::projection::markdown_fence(line).is_some() =>
            {
                Some(indent)
            }
            _ => None,
        };
        if let Some(offset) = punctuation {
            escape_retained_punctuation(document, edit.range.end + offset, &mut support)?;
        }
    }
    support.sort_by_key(|patch| (patch.range.start, patch.range.end));
    support.dedup_by(|left, right| left.range == right.range);
    for patch in support {
        if patches.iter().any(|existing| {
            existing.range.start < patch.range.end && patch.range.start < existing.range.end
        }) {
            continue;
        }
        patches.push(patch);
    }
    Ok(())
}

/// A pasted paragraph break can leave an ATX heading's optional closing hashes
/// on an ordinary paragraph. Remove only closing syntax that becomes visible;
/// inline delimiters and a closing sequence that still belongs to a heading
/// remain byte-identical.
fn preserve_split_heading_closings(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let projection = document.projection();
    let mut seen = BTreeSet::new();
    let mut support = Vec::new();
    for edit in edits.iter().filter(|edit| edit.replacement.contains('\n')) {
        for block in projection
            .blocks_for_region(&edit.range)
            .into_iter()
            .filter(|block| block.style.is_heading() && edit.range.end <= block.range.end)
        {
            let Some(body) = projection.source_range(block.range.clone()) else {
                continue;
            };
            let line = document
                .state()
                .source_hard_lines
                .line_at_offset(body.end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let (_, content) = document.physical_line_ranges(line)?;
            if body.end >= content.end || !seen.insert(body.end) {
                continue;
            }
            let bytes = document
                .state()
                .source
                .bytes_in(body.end..content.end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = document.encoding().decode_region(&bytes, body.end)?;
            let tail = decoded.text.trim_end_matches([' ', '\t']);
            let hashes = tail.bytes().rev().take_while(|byte| *byte == b'#').count();
            if hashes == 0 {
                continue;
            }
            let before = &tail[..tail.len() - hashes];
            if !before.ends_with([' ', '\t']) {
                continue;
            }
            let start = decoded
                .source_boundary(before.trim_end_matches([' ', '\t']).len())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let closing = start..content.end;
            if patches
                .iter()
                .any(|patch| patch.range.start < closing.end && closing.start < patch.range.end)
                || projection
                    .provenance_contained_in_source(&closing)
                    .iter()
                    .any(|span| !span.formatted.is_empty())
            {
                continue;
            }
            let Some(candidate) =
                project_local_candidate(document, &block.range, &closing, patches, false)?
            else {
                continue;
            };
            let delta = candidate
                .patches
                .iter()
                .filter(|patch| patch.range.end <= closing.start)
                .map(|patch| patch.replacement.len() as isize - patch.range.len() as isize)
                .sum::<isize>();
            let mapped_start = (closing.start - candidate.source_start)
                .checked_add_signed(delta)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let mapped = mapped_start..mapped_start + closing.len();
            let projected = crate::document::projection::project_band(
                &candidate.normalized,
                super::Format::Markdown,
                document.revision(),
                0,
                candidate.source_len,
                candidate.source_start == document.projection().source_content_start(),
            );
            if projected
                .provenance_contained_in_source(&mapped)
                .iter()
                .any(|span| !span.formatted.is_empty())
            {
                support.push(SourcePatch::primary(closing, Vec::new()));
            }
        }
    }
    patches.extend(support);
    Ok(())
}

fn escape_retained_punctuation(
    document: &Document,
    at: usize,
    support: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let Some(end) = document.next_grapheme_boundary(at) else {
        return Ok(());
    };
    let text = document
        .projection()
        .text_tree()
        .slice(at..end)
        .map_err(DocumentError::FormattedTextStorage)?;
    let Some(character) = text.chars().next().filter(char::is_ascii_punctuation) else {
        return Ok(());
    };
    let range = at..at + character.len_utf8();
    let Some(span) = document
        .projection()
        .provenance_for_region(&range)
        .into_iter()
        .find(|span| span.formatted == range && !span.source.is_empty())
    else {
        return Ok(());
    };
    let literal = document
        .encoding()
        .encode_fragment(&character.to_string())?;
    if document
        .state()
        .source
        .bytes_in(span.source.clone())
        .as_deref()
        == Some(literal.as_slice())
    {
        support.push(SourcePatch::primary(
            span.source,
            document
                .encoding()
                .encode_fragment(&format!("\\{character}"))?,
        ));
    }
    Ok(())
}

/// Removing a boundary or indentation can make the joined line ordinary
/// flowed prose. Preserve its following hard boundary if the local candidate
/// would otherwise collapse it, without rewriting either paragraph's content.
pub(super) fn preserve_join_boundaries(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let projection = document.projection();
    let mut preserve = BTreeSet::new();
    for edit in edits {
        if edit.replacement.contains('\n')
            || edit.range.is_empty()
            || !projection
                .text_tree()
                .slice(edit.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?
                .contains('\n')
        {
            continue;
        }
        let Some(last_line) = projection
            .hard_line_at_offset(edit.range.end)
            .and_then(|index| projection.hard_line_range(index))
        else {
            continue;
        };
        let formatted_boundary = last_line.end..last_line.end + 1;
        if formatted_boundary.end > projection.text_tree().byte_len()
            || edits.iter().any(|edit| {
                edit.range.start < formatted_boundary.end
                    && formatted_boundary.start < edit.range.end
            })
            || projection
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| block.style.is_code_block())
        {
            continue;
        }
        let Some(boundary) = hard_boundary_contributor(document, formatted_boundary) else {
            continue;
        };
        if patches
            .iter()
            .any(|patch| patch.range.start < boundary.end && boundary.start < patch.range.end)
        {
            continue;
        }
        let source = &document.state().source;
        let spelling = source
            .bytes_in(boundary.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = document
            .encoding()
            .decode_region(&spelling, boundary.start)?;
        if line_endings::normalize(&decoded, document.file_format()).text != "\n" {
            continue;
        }
        let include_preceding = edit.replacement.is_empty()
            && projection
                .blocks_for_region(&edit.range)
                .first()
                .is_some_and(|block| block.range.start == edit.range.start)
            && edit.range.end == last_line.end
            && edit.range.start > 0;
        let Some(still_hard) = source_contributor_survives(
            document,
            &edit.range,
            &boundary,
            patches,
            include_preceding,
            "\n",
        )?
        else {
            continue;
        };
        if !still_hard {
            preserve.insert(boundary.end);
        }
    }
    for at in preserve {
        let ending = document
            .encoding()
            .encode_fragment(document.file_format().spelling())?;
        if let Some(patch) = patches.iter_mut().find(|patch| patch.range.start == at) {
            patch.replacement.splice(0..0, ending);
        } else {
            patches.push(SourcePatch::primary(at..at, ending));
        }
    }
    Ok(())
}

// Delimiter preservation concerns the break's contributing bytes. Endpoint
// insertion associations can additionally encompass a neighboring empty block.
fn hard_boundary_contributor(document: &Document, range: Range<usize>) -> Option<Range<usize>> {
    document
        .projection()
        .provenance_for_region(&range)
        .into_iter()
        .find(|span| span.formatted == range && !span.source.is_empty())
        .map(|span| span.source)
}

/// A pair of physical endings separated only by blank quote prefixes is an
/// explicit prose separator. Its proof does not depend on the following body.
pub(super) fn explicit_paragraph_separator(
    document: &Document,
    boundary: &Range<usize>,
    patches: &[SourcePatch],
) -> Result<bool, DocumentError> {
    if boundary.len() > 32768 {
        return Ok(false);
    }
    let mut bytes = document
        .state()
        .source
        .bytes_in(boundary.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    let mut local = patches
        .iter()
        .filter(|patch| {
            boundary.start < patch.range.start
                && patch.range.start <= boundary.end
                && patch.range.end <= boundary.end
        })
        .collect::<Vec<_>>();
    if boundary.len().saturating_add(
        local
            .iter()
            .map(|patch| patch.replacement.len())
            .sum::<usize>(),
    ) > 32768
        || patches.iter().any(|patch| {
            !patch.range.is_empty()
                && patch.range.start < boundary.end
                && boundary.start < patch.range.end
                && (patch.range.start <= boundary.start || patch.range.end > boundary.end)
        })
    {
        return Ok(false);
    }
    local.sort_by_key(|patch| (patch.range.start, patch.range.end));
    for patch in local.into_iter().rev() {
        bytes.splice(
            patch.range.start - boundary.start..patch.range.end - boundary.start,
            patch.replacement.iter().copied(),
        );
    }
    let decoded = document.encoding().decode_region(&bytes, boundary.start)?;
    let normalized = line_endings::normalize(&decoded, document.file_format());
    Ok(normalized.endings.len() >= 2
        && normalized.text.split('\n').all(|line| {
            line[crate::document::markdown_quotes::prefix(line)..]
                .chars()
                .all(|character| matches!(character, ' ' | '\t'))
        }))
}

/// Whether a retained source contributor still produces its original flowed
/// content after nearby syntax edits, without being absorbed into another unit.
fn source_contributor_survives(
    document: &Document,
    range: &Range<usize>,
    boundary: &Range<usize>,
    patches: &[SourcePatch],
    include_preceding: bool,
    expected: &str,
) -> Result<Option<bool>, DocumentError> {
    let Some(candidate) =
        project_local_candidate(document, range, boundary, patches, include_preceding)?
    else {
        return Ok(None);
    };
    Ok(Some(candidate.contributor_survives(boundary, expected)?))
}

struct LocalCandidate<'a> {
    source_start: usize,
    patches: Vec<&'a SourcePatch>,
    flowed: line_endings::NormalizedText,
    normalized: line_endings::NormalizedText,
    source_len: usize,
}

impl LocalCandidate<'_> {
    fn contributor_survives(
        &self,
        boundary: &Range<usize>,
        expected: &str,
    ) -> Result<bool, DocumentError> {
        let delta = self
            .patches
            .iter()
            .filter(|patch| patch.range.end <= boundary.start)
            .map(|patch| patch.replacement.len() as isize - patch.range.len() as isize)
            .sum::<isize>();
        let start = boundary
            .start
            .checked_sub(self.source_start)
            .and_then(|start| start.checked_add_signed(delta))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let end = start + boundary.len();
        Ok(self
            .flowed
            .unit_with_source_start(start)
            .is_some_and(|unit| {
                end <= unit.source.end && &self.flowed.text[unit.normalized.clone()] == expected
            }))
    }
}

/// The physical source lines from a formatted range's start through a
/// source boundary, before supporting patches widen them.
/// The formatted range and source boundary of the paragraphs around
/// `range`, when their source is at most 32 KiB.
fn paragraph_band(
    document: &Document,
    range: &Range<usize>,
    boundary: &Range<usize>,
) -> Option<(Range<usize>, Range<usize>)> {
    let projection = document.projection();
    let owner = |at: usize| {
        projection
            .blocks_for_region(&(at..at))
            .into_iter()
            .find(|block| block.range.start <= at && at <= block.range.end)
            .map(|block| block.range.clone())
    };
    let paragraphs = owner(range.start)?.start..owner(range.end)?.end;
    let source = projection.source_range(paragraphs.clone())?;
    (source.len() <= 32768 && boundary.end <= source.end)
        .then_some((paragraphs.start..range.end, source.end..source.end))
}

fn local_candidate_lines(
    document: &Document,
    range: &Range<usize>,
    boundary: &Range<usize>,
) -> Option<Range<usize>> {
    let start = document
        .projection()
        .source_insertion_point(range.start, false)?;
    let source_lines = &document.state().source_hard_lines;
    let first = source_lines
        .line_at_offset(start)
        .and_then(|index| source_lines.get(index))?;
    let following = source_lines
        .line_at_offset(boundary.end)
        .and_then(|index| source_lines.get(index))?;
    Some(first.start..following.end)
}

/// Answers whether any of a fixed set of ranges overlaps a query range in
/// logarithmic time, so batches with many edits avoid pairwise scans.
struct OverlapIndex {
    starts: Vec<usize>,
    /// The greatest end among the ranges up to each sorted start.
    ends: Vec<usize>,
}

impl OverlapIndex {
    fn new(ranges: impl Iterator<Item = Range<usize>>) -> Self {
        let mut ranges = ranges.collect::<Vec<_>>();
        ranges.sort_by_key(|range| range.start);
        let mut end = 0;
        let ends = ranges
            .iter()
            .map(|range| {
                end = end.max(range.end);
                end
            })
            .collect();
        Self {
            starts: ranges.into_iter().map(|range| range.start).collect(),
            ends,
        }
    }

    /// Whether some range starts before `range` ends and ends after it starts.
    fn overlaps(&self, range: &Range<usize>) -> bool {
        let before = self.starts.partition_point(|start| *start < range.end);
        before
            .checked_sub(1)
            .is_some_and(|last| self.ends[last] > range.start)
    }
}

/// A local candidate band, projected once for one set of patches.
struct ProjectedLocalBand {
    source_start: usize,
    /// Each local patch's end with the total length change of the patches
    /// ending at or before it, ordered by end.
    shifts: Vec<(usize, isize)>,
    projected: crate::document::projection::FormattedDocument,
    /// The projection's provenance ordered by source start.
    units: Vec<crate::document::projection::ProvenanceSpan>,
}

impl ProjectedLocalBand {
    /// Where an original source range starts in the patched band.
    fn patched_start(&self, source: &Range<usize>) -> Result<usize, DocumentError> {
        let before = self.shifts.partition_point(|(end, _)| *end <= source.start);
        let delta = before
            .checked_sub(1)
            .map_or(0, |index| self.shifts[index].1);
        (source.start - self.source_start)
            .checked_add_signed(delta)
            .ok_or(DocumentError::AmbiguousProjection)
    }

    fn units_starting_at(&self, start: usize) -> &[crate::document::projection::ProvenanceSpan] {
        let first = self.units.partition_point(|unit| unit.source.start < start);
        let last = first + self.units[first..].partition_point(|unit| unit.source.start == start);
        &self.units[first..last]
    }
}

/// Reuses a projected local band while its lines and patches are unchanged.
/// A batch such as a case change across one long paragraph inspects many
/// contributors in the same band; projecting it for each contributor would
/// make the batch quadratic in the paragraph's length.
#[derive(Default)]
struct LocalBandCache {
    entry: Option<((Range<usize>, usize), Option<ProjectedLocalBand>)>,
}

impl LocalBandCache {
    /// `generation` must change whenever `patches` changes.
    fn project(
        &mut self,
        document: &Document,
        range: &Range<usize>,
        boundary: &Range<usize>,
        patches: &[SourcePatch],
        generation: usize,
    ) -> Result<Option<&ProjectedLocalBand>, DocumentError> {
        let Some(lines) = local_candidate_lines(document, range, boundary) else {
            return Ok(None);
        };
        let key = (lines, generation);
        if self.entry.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let band = project_local_candidate(document, range, boundary, patches, false)?.map(
                |candidate| {
                    let projected = super::super::projection::project_band(
                        &candidate.normalized,
                        super::Format::Markdown,
                        document.revision(),
                        0,
                        candidate.source_len,
                        candidate.source_start == document.projection().source_content_start(),
                    );
                    let mut units = projected.provenance();
                    units.sort_by_key(|unit| unit.source.start);
                    let mut shifts = candidate
                        .patches
                        .iter()
                        .map(|patch| {
                            (
                                patch.range.end,
                                patch.replacement.len() as isize - patch.range.len() as isize,
                            )
                        })
                        .collect::<Vec<_>>();
                    shifts.sort_by_key(|(end, _)| *end);
                    let mut total = 0;
                    for (_, shift) in &mut shifts {
                        total += *shift;
                        *shift = total;
                    }
                    ProjectedLocalBand {
                        source_start: candidate.source_start,
                        shifts,
                        projected,
                        units,
                    }
                },
            );
            self.entry = Some((key, band));
        }
        Ok(self.entry.as_ref().and_then(|(_, band)| band.as_ref()))
    }
}

fn project_local_candidate<'a>(
    document: &Document,
    range: &Range<usize>,
    boundary: &Range<usize>,
    patches: &'a [SourcePatch],
    include_preceding: bool,
) -> Result<Option<LocalCandidate<'a>>, DocumentError> {
    project_local_candidate_with_limit(document, range, boundary, patches, include_preceding, None)
}

fn project_local_candidate_with_limit<'a>(
    document: &Document,
    range: &Range<usize>,
    boundary: &Range<usize>,
    patches: &'a [SourcePatch],
    include_preceding: bool,
    byte_limit: Option<usize>,
) -> Result<Option<LocalCandidate<'a>>, DocumentError> {
    let projection = document.projection();
    let source = &document.state().source;
    let source_lines = &document.state().source_hard_lines;
    let Some(mut band) = local_candidate_lines(document, range, boundary) else {
        return Ok(None);
    };
    if band.start > band.end
        || patches
            .iter()
            .any(|patch| patch.range.start > patch.range.end)
    {
        // A discontiguous owner (for example another table cell) cannot be
        // simulated as one contiguous local source band.
        return Ok(None);
    }
    // If all merged content disappears, the source delimiters on both
    // sides become one blank run. Include the preceding delimiter when
    // checking whether that run still represents two logical boundaries.
    if include_preceding && range.start > 0 {
        if let Some(before) = projection.source_range(range.start - 1..range.start) {
            band.start = before.start;
        }
    }
    // Supporting edits can touch an earlier continuation-line delimiter.
    // Include its whole physical line so the simulation has the same syntax
    // context instead of dropping the boundary check at a crossed edge.
    loop {
        let mut expanded = band.clone();
        for patch in patches
            .iter()
            .filter(|patch| patch.range.start <= band.end && band.start <= patch.range.end)
        {
            if patch.range.start < expanded.start {
                expanded.start = source_lines
                    .line_at_offset(patch.range.start)
                    .and_then(|index| source_lines.get(index))
                    .map_or(patch.range.start, |line| line.start);
            }
            if patch.range.end > expanded.end {
                expanded.end = source_lines
                    .line_at_offset(patch.range.end)
                    .and_then(|index| source_lines.get(index))
                    .map_or(patch.range.end, |line| line.end);
            }
        }
        if expanded == band {
            break;
        }
        band = expanded;
    }
    let mut local = patches
        .iter()
        .filter(|patch| patch.range.start <= band.end && band.start <= patch.range.end)
        .collect::<Vec<_>>();
    if byte_limit.is_some_and(|limit| {
        band.len().saturating_add(
            local
                .iter()
                .map(|patch| patch.replacement.len())
                .sum::<usize>(),
        ) > limit
    }) {
        return Ok(None);
    }
    local.sort_by_key(|patch| (patch.range.start, patch.range.end));
    // Commit rejects overlapping patches (`validate_source_patches`); reject
    // them before splicing too, where they would index past the band.
    if local
        .windows(2)
        .any(|pair| pair[0].range.end > pair[1].range.start)
    {
        return Err(DocumentError::AmbiguousProjection);
    }
    let mut bytes = source
        .bytes_in(band.clone())
        .ok_or(DocumentError::AmbiguousProjection)?;
    for patch in local.iter().rev() {
        if patch.range.start < band.start || patch.range.end > band.end {
            return Ok(None);
        }
        bytes.splice(
            patch.range.start - band.start..patch.range.end - band.start,
            patch.replacement.iter().copied(),
        );
    }
    let decoded = document.encoding().decode_region(&bytes, 0)?;
    let normalized = line_endings::normalize(&decoded, document.file_format());
    let (flowed, _) = paragraph_flow::markdown_region(&normalized);
    Ok(Some(LocalCandidate {
        source_start: band.start,
        patches: local,
        flowed,
        normalized,
        source_len: bytes.len(),
    }))
}

/// Typing must retain paragraph boundaries which a neighboring line's grammar
/// can otherwise absorb, including empty prose and setext-like thematic rules.
pub(super) fn preserve_edited_paragraph_boundaries(
    document: &Document,
    edits: &[TextEdit],
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    // Empty paragraphs may be represented by a single physical ending before
    // a structural block. Once prose is typed there, that ending can fold or
    // become a setext underline boundary. Keep the untouched logical separator.
    let mut boundaries = BTreeMap::new();
    let mut is_definition = document.reference_definition_checks();
    for edit in edits.iter().filter(|edit| {
        (!edit.replacement.is_empty() || !edit.range.is_empty()) && !edit.replacement.contains('\n')
    }) {
        let Some(paragraph) = document
            .projection()
            .blocks_for_region(&edit.range)
            .into_iter()
            .find(|block| {
                block.range.start <= edit.range.start
                    && edit.range.end <= block.range.end
                    && block.kind == BlockKind::Paragraph
                    && !block.markdown_html
                    && !crate::document::edit_boundary::is_code_paragraph(document, block)
                        .unwrap_or(true)
            })
        else {
            continue;
        };
        let Some(index) = document.projection().hard_line_at_offset(edit.range.start) else {
            continue;
        };
        let Some(line) = document.projection().hard_line_range(index) else {
            continue;
        };
        if edit.range.end > line.end {
            continue;
        }
        if line.end < paragraph.range.end
            && document
                .projection()
                .hard_breaks_for_region(&(line.end..line.end + 1))
                .contains(&line.end)
        {
            // An empty hard line inside a literal owner (for example a
            // visible comment) is not an implicit paragraph separator.
            // Doubling it would add an unrequested visible blank line.
            continue;
        }
        let next_is_rule = document
            .projection()
            .hard_line_range(index + 1)
            .is_some_and(|next| {
                document
                    .projection()
                    .blocks_for_region(&next)
                    .iter()
                    .any(|block| block.thematic_break)
            });
        let mut reference_definition = false;
        for span in document.projection().style_spans_for_region(&line) {
            if span.application
                == crate::document::StyleApplication::Automatic("Markdown reference".into())
                && is_definition(&span.range)?
            {
                reference_definition = true;
                break;
            }
        }
        if !line.is_empty() && !next_is_rule && !reference_definition {
            continue;
        }
        let Some(boundary) = hard_boundary_contributor(document, line.end..line.end + 1) else {
            continue;
        };
        if patches
            .iter()
            .any(|patch| patch.range.start < boundary.end && boundary.start < patch.range.end)
        {
            continue;
        }
        if explicit_paragraph_separator(document, &boundary, patches)? {
            continue;
        }
        let Some(candidate) = project_local_candidate_with_limit(
            document,
            &edit.range,
            &boundary,
            patches,
            false,
            Some(32768),
        )?
        else {
            // A double ending guarantees a prose boundary without parsing an
            // arbitrarily long following row merely to prove a single ending.
            boundaries.insert(boundary.end, paragraph.quote_depth);
            continue;
        };
        let delta = candidate
            .patches
            .iter()
            .filter(|patch| patch.range.end <= boundary.start)
            .map(|patch| patch.replacement.len() as isize - patch.range.len() as isize)
            .sum::<isize>();
        let start = (boundary.start - candidate.source_start)
            .checked_add_signed(delta)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let mapped = start..start + boundary.len();
        let projected = crate::document::projection::project_band(
            &candidate.normalized,
            super::Format::Markdown,
            document.revision(),
            0,
            candidate.source_len,
            candidate.source_start == document.projection().source_content_start(),
        );
        if !projected.provenance().iter().any(|span| {
            span.source.start <= mapped.start
                && mapped.end <= span.source.end
                && projected
                    .text_tree()
                    .slice(span.formatted.clone())
                    .as_deref()
                    == Ok("\n")
        }) {
            boundaries.insert(boundary.end, paragraph.quote_depth);
        }
    }
    for (at, depth) in boundaries {
        let prefix = "> ".repeat(depth);
        let suffix = document
            .encoding()
            .encode_fragment(&format!("{prefix}{}", document.file_format().spelling()))?;
        if let Some(patch) = patches.iter_mut().find(|patch| patch.range.start == at) {
            patch.replacement.splice(0..0, suffix);
        } else {
            patches.push(SourcePatch::primary(at..at, suffix));
        }
    }
    Ok(())
}
/// A split must preserve an existing following hard boundary even when the
/// inserted separator and that boundary become one source-whitespace run.
pub(super) fn preserve_split_boundaries<'a>(
    document: &Document,
    ranges: impl Iterator<Item = &'a Range<usize>>,
    patches: &mut Vec<SourcePatch>,
) -> Result<(), DocumentError> {
    let projection = document.projection();
    let mut boundaries = BTreeSet::new();
    for range in ranges {
        if projection.blocks_for_region(range).iter().any(|block| {
            block.range.start <= range.start
                && range.end <= block.range.end
                && crate::document::edit_boundary::is_code_paragraph(document, block)
                    .unwrap_or(false)
        }) {
            // Code owns literal internal endings. A paragraph-flow probe
            // without its opener would fold them and add spurious blank rows.
            continue;
        }
        let Some(index) = projection.hard_line_at_offset(range.end) else {
            continue;
        };
        let Some(line) = projection.hard_line_range(index) else {
            continue;
        };
        if range.start < line.start {
            continue;
        }
        // Opening a paragraph at its beginning also preserves the boundary
        // behind it. A preceding fence may contribute only one physical ending.
        if range.is_empty() && range.start == line.start && index > 0 {
            let previous = crate::document::edit_boundary::paragraph_at(document, line.start - 1)?;
            if previous.as_ref().is_some_and(|block| {
                block.range.is_empty()
                    && !block.thematic_break
                    && !matches!(block.kind, BlockKind::ListItem { .. })
            }) {
                if let Some(boundary) =
                    hard_boundary_contributor(document, line.start - 1..line.start)
                {
                    let bytes = document
                        .state()
                        .source
                        .bytes_in(boundary.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    let decoded = document.encoding().decode_region(&bytes, boundary.start)?;
                    if line_endings::normalize(&decoded, document.file_format()).text == "\n" {
                        // A leading empty paragraph can use one source ending.
                        // After a split its old ending shares the new blank run,
                        // where each paragraph needs a pair of endings.
                        boundaries.insert(boundary.end);
                    }
                }
            }
            if previous
                .as_ref()
                .is_some_and(|block| !block.style.is_code_block())
            {
                if let Some(boundary) =
                    hard_boundary_contributor(document, line.start - 1..line.start)
                {
                    let at = projection
                        .source_insertion_point(range.start, true)
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    if let Some(patch) = patches.iter().find(|patch| patch.range == (at..at)) {
                        let existing = document
                            .state()
                            .source
                            .bytes_in(boundary.clone())
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        let existing = document
                            .encoding()
                            .decode_region(&existing, boundary.start)?;
                        let added = document.encoding().decode_region(&patch.replacement, at)?;
                        if line_endings::normalize(&existing, document.file_format()).text == "\n"
                            && added.text.chars().all(char::is_whitespace)
                            && !line_endings::normalize(&added, document.file_format())
                                .endings
                                .is_empty()
                        {
                            boundaries.insert(boundary.end);
                        }
                    }
                }
            }
            if let Some(previous) = previous.filter(|block| block.style.is_code_block()) {
                let fence = crate::document::markdown_code::fenced_source(document, &previous)?;
                let end = if let Some(fence) = fence {
                    fence.closing_content_end
                } else {
                    projection.source_insertion_point(previous.range.end, false)
                };
                {
                    if let Some(end) = end {
                        let at = projection
                            .source_insertion_point(range.start, true)
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        if let Some(patch) =
                            patches.iter_mut().find(|patch| patch.range == (at..at))
                        {
                            let bytes = document
                                .state()
                                .source
                                .bytes_in(end..at)
                                .ok_or(DocumentError::AmbiguousProjection)?;
                            let existing = document.encoding().decode_region(&bytes, end)?;
                            let added =
                                document.encoding().decode_region(&patch.replacement, at)?;
                            let endings =
                                line_endings::normalize(&existing, document.file_format())
                                    .endings
                                    .len()
                                    + line_endings::normalize(&added, document.file_format())
                                        .endings
                                        .len();
                            if existing.text.chars().all(char::is_whitespace)
                                && added.text.chars().all(char::is_whitespace)
                                && endings < 4
                            {
                                patch
                                    .replacement
                                    .extend(document.encoding().encode_fragment(
                                        &document.file_format().spelling().repeat(4 - endings),
                                    )?);
                            }
                        }
                    }
                }
            }
        }
        if projection.hard_line_range(index + 1).is_none() {
            continue;
        }
        let Some(source) = hard_boundary_contributor(document, line.end..line.end + 1) else {
            continue;
        };
        if patches
            .iter()
            .any(|patch| patch.range.start < source.end && source.start < patch.range.end)
        {
            continue;
        }
        let bytes = document
            .state()
            .source
            .bytes_in(source.clone())
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded = document.encoding().decode_region(&bytes, source.start)?;
        if line_endings::normalize(&decoded, document.file_format()).text == "\n"
            && source_contributor_survives(document, range, &source, patches, false, "\n")?
                == Some(false)
        {
            boundaries.insert(source.end);
        }
    }
    for at in boundaries {
        let suffix = document
            .encoding()
            .encode_fragment(document.file_format().spelling())?;
        // An edit at the following paragraph start must follow this separator.
        if let Some(patch) = patches.iter_mut().find(|patch| patch.range.start == at) {
            patch.replacement.splice(0..0, suffix);
        } else {
            patches.push(SourcePatch::primary(at..at, suffix));
        }
    }
    Ok(())
}

pub(super) fn support_patches(
    document: &Document,
    range: &Range<usize>,
    make_structural: bool,
    remove_structure: bool,
) -> Result<Vec<SourcePatch>, DocumentError> {
    support_patches_impl(document, range, make_structural, remove_structure, false)
}

/// Block prefixes trim body-edge whitespace and make physical hard-break
/// punctuation literal. Protect the selected body's visible contributors.
pub(super) fn protect_structured_body(
    document: &Document,
    range: &Range<usize>,
    headings: bool,
) -> Result<Vec<SourcePatch>, DocumentError> {
    let projection = document.projection();
    let mut patches = Vec::new();
    for block in projection
        .blocks_for_region(range)
        .into_iter()
        .filter(|block| {
            if range.is_empty() {
                block.range.start <= range.start && range.start <= block.range.end
            } else {
                block.range.start < range.end && range.start < block.range.end
            }
        })
    {
        if block.style.is_code_block() {
            continue;
        }
        let body = projection
            .text_tree()
            .slice(block.range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let leading = body.len() - body.trim_start_matches([' ', '\t']).len();
        let trailing = body.trim_end_matches([' ', '\t']).len();
        for span in projection.provenance_for_region(&block.range) {
            let visible = projection
                .text_tree()
                .slice(span.formatted.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let edge_space = span.formatted.end <= block.range.start + leading
                || block.range.start + trailing <= span.formatted.start;
            if span.source.is_empty()
                || projection.markdown_replacement_begins_in_code(&span.formatted)
            {
                continue;
            }
            let bytes = document
                .state()
                .source
                .bytes_in(span.source.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = document
                .encoding()
                .decode_region(&bytes, span.source.start)?;
            let syntax = if edge_space
                && !visible.is_empty()
                && visible.chars().all(|ch| matches!(ch, ' ' | '\t'))
                && decoded.text == visible
            {
                visible
                    .chars()
                    .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                    .collect::<String>()
            } else if headings
                && visible == "\n"
                && matches!(
                    line_endings::normalize(&decoded, document.file_format())
                        .text
                        .as_str(),
                    "\\\n" | "  \n"
                )
            {
                document.file_format().spelling().to_owned()
            } else {
                continue;
            };
            patches.push(SourcePatch::primary(
                span.source,
                document.encoding().encode_fragment(&syntax)?,
            ));
        }
    }
    patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
    patches.dedup_by(|left, right| left.range == right.range);
    Ok(patches)
}

pub(super) fn code_removal_patches(
    document: &Document,
    range: &Range<usize>,
) -> Result<Vec<SourcePatch>, DocumentError> {
    support_patches_impl(document, range, false, true, true)
}

fn support_patches_impl(
    document: &Document,
    range: &Range<usize>,
    make_structural: bool,
    remove_structure: bool,
    remove_code: bool,
) -> Result<Vec<SourcePatch>, DocumentError> {
    let projection = document.projection();
    let first = projection
        .hard_line_at_offset(range.start)
        .ok_or(DocumentError::InternalInconsistency)?;
    let last = if range.is_empty() {
        first
    } else {
        projection
            .hard_line_at_offset(
                document
                    .previous_grapheme_boundary(range.end)
                    .ok_or(DocumentError::InternalInconsistency)?,
            )
            .ok_or(DocumentError::InternalInconsistency)?
    };
    let mut patches = Vec::new();
    if make_structural {
        for index in first..=last {
            let line = projection
                .hard_line_range(index)
                .ok_or(DocumentError::InternalInconsistency)?;
            if line.is_empty() {
                continue;
            }
            let spans = projection.provenance_for_region(&line);
            let source_start = spans
                .first()
                .map(|span| span.source.start)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let source_end = spans
                .last()
                .map(|span| span.source.end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let source_lines = &document.state().source_hard_lines;
            let first_source = source_lines
                .line_at_offset(source_start)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let last_source = source_lines
                .line_at_offset(source_end.saturating_sub(1).max(source_start))
                .ok_or(DocumentError::AmbiguousProjection)?;
            if first_source == last_source {
                continue;
            }
            for span in spans {
                if projection
                    .text_tree()
                    .slice(span.formatted.clone())
                    .as_deref()
                    != Ok(" ")
                {
                    continue;
                }
                let bytes = document
                    .state()
                    .source
                    .bytes_in(span.source.clone())
                    .ok_or(DocumentError::InternalInconsistency)?;
                let decoded = document
                    .encoding()
                    .decode_region(&bytes, span.source.start)?;
                if line_endings::normalize(&decoded, document.file_format())
                    .endings
                    .is_empty()
                {
                    continue;
                }
                let end = crate::document::source_edit::document_insertion_point(
                    document,
                    span.formatted.end,
                    Some(crate::document::BoundaryAffinity::Upstream),
                )?
                .unwrap_or(span.source.end)
                .max(span.source.end);
                patches.push(SourcePatch::primary(
                    span.source.start..end,
                    document.encoding().encode_fragment(" ")?,
                ));
            }
        }
    }
    if remove_structure {
        // Removing a quote/container does not yet remove a surviving fenced
        // body. Its literal internal endings must not be doubled as prose.
        let adjacent = projection
            .hard_line_range(first.saturating_sub(1))
            .unwrap()
            .start
            ..projection
                .hard_line_range((last + 1).min(projection.hard_line_count() - 1))
                .unwrap()
                .end;
        let mut fenced = BTreeSet::new();
        for block in projection.blocks_for_region(&adjacent) {
            if !remove_code
                && (block.style.is_code_block()
                    || crate::document::markdown_quotes::is_fenced_block(document, &block)?)
            {
                fenced.insert(block.id);
            }
        }
        let mut boundaries = BTreeSet::new();
        for index in first..=last {
            if index > 0 {
                boundaries.insert(index - 1);
            }
            if index + 1 < projection.hard_line_count() {
                boundaries.insert(index);
            }
        }
        let resulting_prose = |index: usize| -> bool {
            let Some(line) = projection.hard_line_range(index) else {
                return false;
            };
            let Some(block) = projection
                .blocks_for_region(&line)
                .into_iter()
                .find(|block| block.range.start <= line.start && line.start <= block.range.end)
            else {
                return false;
            };
            if fenced.contains(&block.id) {
                return false;
            }
            if (first..=last).contains(&index) {
                matches!(
                    block.kind,
                    BlockKind::Paragraph | BlockKind::Heading(_) | BlockKind::ListItem { .. }
                )
            } else {
                block.kind == BlockKind::Paragraph && !block.style.is_code_block()
            }
        };
        for index in boundaries {
            let left = projection.hard_line_range(index).unwrap();
            let right = projection.hard_line_range(index + 1).unwrap();
            if projection
                .table_at(left.start)
                .zip(projection.table_at(right.start))
                .is_some_and(|(left, right)| left.id == right.id)
            {
                // Removing an enclosing list/quote leaves the table intact.
                // Its cell separators are synthetic, not prose endings that
                // need a supporting blank source row.
                continue;
            }
            // A source continuation or literal code break is internal to one
            // paragraph. Only its outer boundaries need prose separators.
            if projection
                .blocks_for_region(&left)
                .iter()
                .any(|block| block.range.start <= left.start && right.end <= block.range.end)
            {
                continue;
            }
            let untouched_list = |at: usize| {
                !(first..=last).contains(&at)
                    && projection.hard_line_range(at).is_some_and(|line| {
                        projection
                            .blocks_for_region(&line)
                            .iter()
                            .any(|block| matches!(block.kind, BlockKind::ListItem { .. }))
                    })
            };
            if !(resulting_prose(index) && resulting_prose(index + 1)
                || left.is_empty() && resulting_prose(index)
                || right.is_empty() && resulting_prose(index + 1)
                || (first..=last).contains(&index) && untouched_list(index + 1)
                || untouched_list(index) && (first..=last).contains(&(index + 1)))
            {
                continue;
            }
            let end = projection.hard_line_range(index).unwrap().end;
            let spans = projection.provenance_for_region(&(end..end + 1));
            let source = spans
                .iter()
                .find(|span| !span.formatted.is_empty())
                .zip(spans.iter().rev().find(|span| !span.formatted.is_empty()))
                .map(|(first, last)| first.source.start..last.source.end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let bytes = document
                .state()
                .source
                .bytes_in(source.clone())
                .ok_or(DocumentError::InternalInconsistency)?;
            let decoded = document.encoding().decode_region(&bytes, source.start)?;
            let normalized = line_endings::normalize(&decoded, document.file_format());
            if normalized.text == "\n" {
                patches.push(SourcePatch::primary(
                    source.end..source.end,
                    document
                        .encoding()
                        .encode_fragment(document.file_format().spelling())?,
                ));
            }
        }
    }
    Ok(patches)
}

/// Whitespace on a blank line is trivia in WYSIWYG, so an empty top-level
/// paragraph shows none of it. Text typed there replaces that whitespace:
/// left in place it would become a visible trailing space or, at four
/// columns, an indented code block once the line has content. Container
/// lines keep their whitespace, which can be required indentation.
pub(super) fn absorb_blank_line_trivia(
    document: &Document,
    patches: &mut [SourcePatch],
) -> Result<(), DocumentError> {
    if document.format() != super::Format::Markdown {
        return Ok(());
    }
    let projection = document.projection();
    for index in 0..patches.len() {
        let patch = &patches[index];
        if !patch.range.is_empty() || patch.part != super::SourcePartId::PRIMARY {
            continue;
        }
        // A point inside an HTML grid cannot be a top-level blank
        // paragraph. A compact grid may occupy a single very long line.
        let at = patch.range.start;
        let tables = projection.tables();
        let index_after = tables.partition_point(|table| table.source_range.start < at);
        if index_after > 0 {
            let grid = &tables[index_after - 1];
            if grid.html.is_some() && at < grid.source_range.end {
                continue;
            }
        }
        let inserted = document.encoding().decode_region(&patch.replacement, 0)?;
        if inserted
            .text
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'\t'))
        {
            continue;
        }
        let Ok(line) = document.physical_line_index_at_source(at) else {
            continue;
        };
        let (_, content) = document.physical_line_ranges(line)?;
        if content.is_empty() || at < content.start || content.end < at {
            continue;
        }
        // Check the paragraph before decoding the line. Many insertions
        // may share a long, nonempty reference definition.
        // A document of blank lines has no visible contributor to map from.
        let empty_document = projection.text_tree().byte_len() == 0;
        let empty_top_level = [true, false]
            .into_iter()
            .filter_map(|downstream| projection.nearest_text_boundary_for_source(at, downstream))
            .chain(empty_document.then_some(0))
            .any(|offset| {
                projection
                    .blocks_for_region(&(offset..offset))
                    .iter()
                    .any(|block| {
                        block.range.is_empty()
                            && block.range.start == offset
                            && block.kind == BlockKind::Paragraph
                            && block.quote_depth == 0
                            && block.containers.is_empty()
                            && !block.markdown_html
                    })
            });
        if !empty_top_level {
            continue;
        }
        let Some(bytes) = document.state().source.bytes_in(content.clone()) else {
            continue;
        };
        let decoded = document.encoding().decode_region(&bytes, content.start)?;
        if !decoded
            .text
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'\t'))
            || projection
                .provenance_contained_in_source(&content)
                .iter()
                .any(|span| !span.formatted.is_empty())
            || patches.iter().enumerate().any(|(other, patch)| {
                other != index
                    && patch.range.start <= content.end
                    && content.start <= patch.range.end
            })
        {
            continue;
        }
        patches[index].range = content;
    }
    Ok(())
}
