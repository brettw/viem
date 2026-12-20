//! Fenced paragraph assignment shared by Markdown's two presentations.
use super::*;

/// Code must never absorb an empty inline element. Keep a trailing run of
/// tags after the closing fence. An element inside the body cannot move to
/// that boundary, so decline conversion instead of erasing it. Parse inline
/// tokens so escaped tags and literal examples in code spans stay literal.
pub(super) fn fence_suffix(
    input: &crate::document::line_endings::NormalizedText,
    body_end: usize,
) -> Result<Option<usize>, DocumentError> {
    use crate::document::markdown_syntax::{inlines, InlineKind};
    let raw = &input.text;
    if !raw.contains('<') { return Ok(None); }
    let inline = inlines(raw, 0..raw.len(), "");
    let mut suffix = None;
    for tag in inline.values().filter(|item| matches!(item.kind, InlineKind::Html)) {
        if raw[tag.range.clone()].starts_with("</") { continue; }
        let at = input.source_at(tag.range.start);
        if at >= body_end {
            suffix.get_or_insert(at);
        } else if inline.get(&tag.range.end).is_some_and(|next|
            matches!(next.kind, InlineKind::Html) && raw[next.range.clone()].starts_with("</"))
        {
            return Err(DocumentError::UnsupportedFormatting);
        }
    }
    Ok(suffix)
}

impl Document {
    pub(super) fn prepare_markdown_code_style(
        &self,
        range: &Range<usize>,
        enabled: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(range)?;
        let blocks = structural_style::selected_blocks(self, range);
        if !enabled && blocks.iter().any(|block| !block.code_kind.treatment_removable(block.range.is_empty())) {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        if !enabled && self.format() == Format::Markdown {
            let mut indented = Vec::new();
            for block in &blocks {
                if super::super::markdown_indented_code::source_block(self, block)?.is_some() {
                    indented.push(block.clone());
                }
            }
            if !indented.is_empty() {
                return self.prepare_with_fenced_indented_code(&indented, |doc| {
                    doc.prepare_markdown_code_style(range, enabled)
                });
            }
        }
        if enabled && self.format() == Format::Markdown && blocks.len() > 1 {
            if let Some(prepared) = self.prepare_merged_code_style(&blocks)? {
                return Ok(prepared);
            }
        }
        let mut patches = Vec::new();
        let mut targets = Vec::new();
        let mut retained = Vec::new();
        for block in blocks {
            let is_code = block.style.is_code_block()
                || super::super::markdown_quotes::is_fenced_block(self, &block)?;
            if is_code == enabled {
                continue;
            }
            let visible = self
                .projection()
                .text_tree()
                .slice(block.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let (source, raw, keep_suffix) = self.markdown_paragraph_source(&block, !enabled)?;
            let (body_range, body_syntax, opening, closing) = if enabled {
                // Removing a nested item's own treatment leaves its leaf in
                // the parent item. Keep that parent's continuation prefix on
                // every fence/body row instead of releasing the leaf again.
                let continuation;
                let container = if block.list_level().is_some() {
                    continuation = self.markdown_list_continuation_context(block.range.start)?.2;
                    continuation.as_str()
                } else {
                    &raw[..super::super::markdown_quotes::prefix(raw.lines().next().unwrap_or(""))]
                };
                let body = &visible;
                // A fence must be longer than every possible closing run in
                // its literal body, including pasted backtick-only lines.
                let width = body
                    .split(|ch| ch != '`')
                    .map(str::len)
                    .max()
                    .unwrap_or(0)
                    .max(2)
                    + 1;
                let fence = "`".repeat(width);
                let language = self.projection().default_code_language(block.range.start).unwrap_or_default();
                let body = quote_lines(body, container);
                let mut closing = format!("\n{container}{fence}");
                if keep_suffix {
                    closing.push('\n');
                    closing.push_str(container);
                    retained.push(TextEdit::new(block.range.end..block.range.end, "\n"));
                }
                (
                    0..raw.len(),
                    body,
                    format!("{container}{fence}{language}\n"),
                    closing,
                )
            } else if let Some(code) =
                super::super::markdown_indented_code::source_block(self, &block)?
            {
                let prefix_bytes = self.state().source
                    .bytes_in(code.source.start..code.lines[0].content_start)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let prefix = self.encoding().decode_region(&prefix_bytes, code.source.start)?.text;
                let quote = super::super::markdown_quotes::prefix(&prefix);
                let marker = super::super::markdown_blocks::marker_prefix_length(&prefix[quote..])
                    .unwrap_or(0);
                let continuation = format!("{}{}", &prefix[..quote], " ".repeat(code.container_indent));
                let first = if marker > 0 { &prefix[..quote + marker] } else { &continuation };
                let mut lines = Vec::new();
                for line in code.lines {
                    let bytes = self
                        .state()
                        .source
                        .bytes_in(line.content_start..line.source.end)
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    lines.push(format!(
                        "{}{}",
                        " ".repeat(line.padding),
                        self.encoding()
                            .decode_region(&bytes, line.content_start)?
                            .text
                    ));
                }
                let prose = prose_from_code(&lines.join("\n")).split('\n').enumerate()
                    .map(|(index, line)| format!("{}{line}", if index == 0 { first } else { &continuation }))
                    .collect::<Vec<_>>().join("\n");
                (
                    0..raw.len(),
                    prose,
                    String::new(),
                    String::new(),
                )
            } else {
                let first_end = raw.find('\n').unwrap_or(raw.len());
                let opening = &raw[..first_end];
                let quote = super::super::markdown_quotes::container_prefix(opening);
                let fence = super::super::markdown_code::fenced_source(self, &block)?
                    .ok_or(DocumentError::UnsupportedFormatting)?;
                let last_start = raw.rfind('\n').map_or(raw.len(), |at| at + 1);
                let closed = fence.closing_content_end.is_some();
                let body_end = if closed { last_start - 1 } else { raw.len() };
                let prose = prose_from_code(&visible);
                let prose = if matches!(block.kind, super::super::BlockKind::ListItem { .. }) {
                    let continuation = fence.body_prefix;
                    prose.split('\n').enumerate().map(|(index, line)| {
                        format!("{}{line}", if index == 0 { &opening[..quote] } else { &continuation })
                    }).collect::<Vec<_>>().join("\n")
                } else {
                    quote_lines(&prose, &opening[..quote])
                };
                (
                    (first_end + 1).min(body_end)..body_end,
                    prose,
                    String::new(),
                    String::new(),
                )
            };
            let encode = |text: &str| {
                self.encoding()
                    .encode_fragment(&text.replace('\n', self.file_format().spelling()))
            };
            let body_start = source.start + encode(&raw[..body_range.start])?.len();
            let body_end = source.start + encode(&raw[..body_range.end])?.len();
            if body_start != source.start || !opening.is_empty() {
                patches.push(SourcePatch::primary(
                    source.start..body_start,
                    encode(&opening)?,
                ));
            }
            if raw[body_range] != body_syntax {
                patches.push(SourcePatch::primary(
                    body_start..body_end,
                    encode(&body_syntax)?,
                ));
            }
            if body_end != source.end || !closing.is_empty() {
                patches.push(SourcePatch::primary(
                    body_end..source.end,
                    encode(&closing)?,
                ));
            }
            targets.push(block.range);
        }
        if !enabled {
            if let (Some(first), Some(last)) = (targets.first(), targets.last()) {
                patches.extend(markdown_block_styles::code_removal_patches(
                    self,
                    &(first.start..last.end),
                )?);
            }
        }
        patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
        patches.dedup();
        let mut combined: Vec<SourcePatch> = Vec::new();
        for patch in patches {
            if let Some(previous) = combined.last_mut().filter(|previous| {
                previous.range.is_empty() && previous.range.start == patch.range.start
            }) {
                previous.range.end = patch.range.end;
                previous.replacement.extend(patch.replacement);
            } else {
                combined.push(patch);
            }
        }
        let empty_removal = !enabled && targets.len() == 1 && targets[0].is_empty();
        let added = retained.len();
        let mut prepared = if added != 0 {
            self.prepare_text_edits_with_patch_policy(retained, Some(combined), true)?
        } else if empty_removal {
            // An empty owner's removal keeps formatted text unchanged. Its
            // explicit syntax patches still need a bounded verification band;
            // an unqualified source-only edit would rebuild the whole file.
            self.prepare_text_edits_with_patch_policy(
                vec![TextEdit::new(targets[0].clone(), "")], Some(combined), true,
            )?
        } else {
            self.prepare_text_edits_with_patches(Vec::new(), Some(combined))?
        };
        if prepared.is_no_op() {
            return Ok(prepared);
        }
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        // The authored empty edit already verified exact text equality over
        // its dependency band. Check owner count without materializing every
        // paragraph; the target's resulting treatment is checked below.
        if (!empty_removal && added == 0 && candidate.projection.text() != self.text())
            || candidate.projection.block_count() != self.projection().block_count() + added
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        // Text verification alone cannot detect a paragraph being swallowed
        // by its neighbor. Verify every assigned block through the change map.
        for range in targets {
            let retained_list = (!enabled).then(|| self.projection().blocks_for_region(&range)
                .into_iter().find(|block| block.range == range)
                .and_then(|block| match block.kind {
                    super::super::BlockKind::ListItem { ordered, level, .. } => Some((
                        block.kind.clone(), block.quote_depth,
                        self.projection().style_sheet().list_style_id(ordered, level))),
                    _ => None,
                })).flatten();
            let at = prepared
                .text_position_map()
                .map_text_point(
                    self.text_point(range.start)?,
                    Association::BeforeInsertion,
                    BoundaryAffinity::Downstream,
                    DeletionRecovery::PreferFollowingThenPreceding,
                )?
                .value()
                .ok_or(DocumentError::AmbiguousProjection)?
                .offset();
            let expected = if enabled { "Code Block" } else { "Paragraph" };
            if !candidate
                .projection
                .blocks_for_region(&(at..at))
                .iter()
                .any(|block| {
                    block.range.start == at
                        && (block.style.0 == expected
                            || retained_list.as_ref().is_some_and(|(kind, quote, style)|
                                block.kind == *kind && block.quote_depth == *quote && block.style == *style))
                })
            {
                return Err(DocumentError::VerificationFailed.into());
            }
        }
        prepared.summary.kind = ModelChangeKind::SemanticStyle;
        Ok(prepared)
    }

    /// Several selected prose paragraphs become one fenced block whose lines
    /// are their visible text, so Preview shows the same text. `None` keeps
    /// one block per paragraph: selections reaching into lists, other
    /// containers, code, rules, HTML or source lines that are neither part of
    /// a selected paragraph nor blank.
    fn prepare_merged_code_style(
        &self,
        blocks: &[super::super::Block],
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        let (Some(first), Some(last)) = (blocks.first(), blocks.last()) else { return Ok(None) };
        let lines = &self.state().source_hard_lines;
        let mut covered = std::collections::BTreeSet::new();
        let mut sources = Vec::new();
        let mut container: Option<String> = None;
        for block in blocks {
            if !matches!(block.kind, super::super::BlockKind::Paragraph | super::super::BlockKind::Heading(_))
                || block.style.is_code_block() || block.thematic_break || block.markdown_html
                || block.task_checkbox.is_some() || block.quote_depth != first.quote_depth
                || block.containers.iter().any(|member| member.container.alert.is_some())
                || super::super::markdown_quotes::is_fenced_block(self, block)?
            {
                return Ok(None);
            }
            let (source, raw, keep_suffix) = self.markdown_paragraph_source(block, false)?;
            if keep_suffix { return Ok(None); }
            let opening = raw.lines().next().unwrap_or("");
            let prefix = &opening[..super::super::markdown_quotes::prefix(opening)];
            if container.get_or_insert_with(|| prefix.to_owned()) != prefix
                || matches!(block.kind, super::super::BlockKind::Heading(_)) && !opening[prefix.len()..].starts_with('#')
            {
                return Ok(None);
            }
            let start = lines.line_at_offset(source.start).ok_or(DocumentError::AmbiguousProjection)?;
            let end = lines.line_at_offset(source.end.saturating_sub(1).max(source.start))
                .ok_or(DocumentError::AmbiguousProjection)?;
            covered.extend(start..=end);
            sources.push(source);
        }
        let container = container.unwrap_or_default();
        let source = sources[0].start..sources[sources.len() - 1].end;
        let first_line = *covered.first().ok_or(DocumentError::AmbiguousProjection)?;
        let last_line = *covered.last().ok_or(DocumentError::AmbiguousProjection)?;
        for index in (first_line..=last_line).filter(|index| !covered.contains(index)) {
            let line = lines.get(index).ok_or(DocumentError::AmbiguousProjection)?;
            let bytes = self.state().source.bytes_in(line.clone()).ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = self.encoding().decode_region(&bytes, line.start)?;
            if decoded.text.trim_end() != container.trim_end() {
                return Ok(None);
            }
        }
        let visible = first.range.start..last.range.end;
        let body = self.projection().text_tree().slice(visible.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let width = body.split(|ch| ch != '`').map(str::len).max().unwrap_or(0).max(2) + 1;
        let fence = "`".repeat(width);
        let language = self.projection().default_code_language(first.range.start).unwrap_or_default();
        let syntax = format!("{container}{fence}{language}\n{}\n{container}{fence}", quote_lines(&body, &container));
        let patch = SourcePatch::primary(source, self.encoding()
            .encode_fragment(&syntax.replace('\n', self.file_format().spelling()))?);
        // Paragraph separators become code line endings: the same text with
        // different hard-line ownership, so the edit names the whole body.
        let mut prepared = self.prepare_text_edits_with_patch_policy(
            vec![TextEdit::new(visible.clone(), body.as_str())], Some(vec![patch]), true)?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        if candidate.projection.text() != self.text()
            || !candidate.projection.blocks_for_region(&(visible.start..visible.start)).iter()
                .any(|block| block.range == visible && block.style.is_code_block())
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        prepared.summary.kind = ModelChangeKind::SemanticStyle;
        Ok(Some(prepared))
    }

    fn markdown_paragraph_source(
        &self,
        block: &super::super::Block,
        code: bool,
    ) -> Result<(Range<usize>, String, bool), DocumentError> {
        let projection = self.projection();
        let body = projection
            .source_range(block.range.clone())
            .or_else(|| {
                projection
                    .source_insertion_point(block.range.start, true)
                    .map(|at| at..at)
            })
            .ok_or(DocumentError::AmbiguousProjection)?;
        let lines = &self.state().source_hard_lines;
        let first = lines
            .line_at_offset(body.start)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let last = lines
            .line_at_offset(body.end.saturating_sub(1).max(body.start))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let mut source = if code {
            let fence = super::super::markdown_code::fenced_source(self, block)?
                .ok_or(DocumentError::UnsupportedFormatting)?;
            fence.opening.start..fence.closing_content_end.unwrap_or(body.end)
        } else {
            let start = lines
                .get(first)
                .ok_or(DocumentError::AmbiguousProjection)?
                .start;
            start..self.physical_line_ranges(last)?.1.end
        };
        let bytes = self
            .state()
            .source
            .bytes_in(source.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = self.encoding().decode_region(&bytes, source.start)?;
        let mut input = normalize(&decoded, self.file_format());
        if !code {
            let end = if body.is_empty() { self.markdown_block_prefix_at(&body)? } else { body.end };
            if let Some(end) = fence_suffix(&input, end)? {
                source.end = end;
                input.text.truncate(input.normalized_at(end));
                return Ok((source, input.text, true));
            }
        }
        Ok((source, input.text, false))
    }
}

fn prose_from_code(body: &str) -> String {
    let separator = if body.split('\n').any(str::is_empty) {
        "<br>"
    } else {
        "  \n"
    };
    body.split('\n')
        .enumerate()
        .map(|(index, line)| {
            let mut prose = String::new();
            let start = line.len() - line.trim_start_matches([' ', '\t']).len();
            let end = line.trim_end_matches([' ', '\t']).len();
            let prefix = super::super::projection::markdown_block_prefix(line, 0, line.len())
                .0
                .max(super::super::markdown_quotes::prefix(line))
                .max(
                    super::super::projection::markdown_fence(line)
                        .map_or(0, |(_, width)| start + width),
                );
            // Text inside an extended autolink stays literal; its body
            // follows the separator and any protected indentation.
            let mut preceding = if index > 0 { separator.trim_end_matches('\n').to_owned() } else { String::new() };
            preceding.push_str(&"&#32;".repeat(start));
            let literal = super::super::markdown_syntax::autolink_literal_ranges(Some(&preceding), &line[start..]);
            for (offset, character) in line.char_indices() {
                if (offset < start || offset >= end) && matches!(character, ' ' | '\t') {
                    prose.push_str(if character == ' ' { "&#32;" } else { "&#9;" });
                    continue;
                }
                if literal.iter().any(|range| range.contains(&(offset - start))) {
                    prose.push(character);
                    continue;
                }
                if matches!(character, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '&')
                    || offset < prefix && character.is_ascii_punctuation()
                {
                    prose.push('\\');
                }
                prose.push(character);
            }
            prose
        })
        .collect::<Vec<_>>()
        .join(separator)
}

fn quote_lines(body: &str, prefix: &str) -> String {
    if prefix.is_empty() {
        return body.to_owned();
    }
    body.split('\n')
        .map(|line| format!("{prefix}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}
