//! Source-local list continuation. Labels are source syntax and paragraph
//! decorations; the formatted intention contains only the new paragraph break.
use super::replacement::PatchComposition;
use super::*;
use crate::document::markdown_blocks::ListPrefix;
use crate::document::{edit_boundary, BlockKind, ContainerKind};

pub(super) fn quote_inside_item(block: &crate::document::Block) -> bool {
    block
        .containers
        .iter()
        .rposition(|member| member.container.kind == ContainerKind::ListItem)
        .is_some_and(|item| {
            block.containers[item + 1..]
                .iter()
                .any(|member| member.container.kind == ContainerKind::Quote)
        })
}

impl Document {
    pub(super) fn markdown_continuation_prefix(
        &self,
        block: &crate::document::Block,
        at: usize,
    ) -> Result<String, ModelTransactionError> {
        if block.list_level().is_some() {
            Ok(self.markdown_list_continuation_context(at)?.2)
        } else {
            Ok("> ".repeat(block.quote_depth))
        }
    }

    /// Resolve continuation syntax from the owning item, including separator
    /// paragraphs whose own physical row has no marker or indentation.
    pub(super) fn markdown_list_continuation_context(
        &self,
        at: usize,
    ) -> Result<
        (
            crate::document::Block,
            crate::document::encoding::DecodedText,
            String,
        ),
        ModelTransactionError,
    > {
        let block =
            edit_boundary::paragraph_at(self, at)?.ok_or(DocumentError::AmbiguousProjection)?;
        self.markdown_list_continuation_at_depth(at, &block, block.quote_depth)
    }

    /// The owning item's continuation prefix for a paragraph at `quote_depth`,
    /// which may differ from that of the paragraph at `at`.
    pub(super) fn markdown_list_continuation_at_depth(
        &self,
        at: usize,
        block: &crate::document::Block,
        quote_depth: usize,
    ) -> Result<
        (
            crate::document::Block,
            crate::document::encoding::DecodedText,
            String,
        ),
        ModelTransactionError,
    > {
        let blocks = self.projection().list_indentation_blocks();
        let index = blocks
            .index_touching_point(at)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let level = block
            .list_level()
            .ok_or(DocumentError::UnsupportedFormatting)?;
        let key = u16::from(level) + 1;
        let owner_index = blocks
            .find_navigation(0..index + 1, true, |summary| {
                summary.minimum < key || summary.minimum_start <= key
            })
            .ok_or(DocumentError::AmbiguousProjection)?;
        let owner = blocks.get(owner_index).filter(|owner| {
            matches!(owner.kind, BlockKind::ListItem { level: owner_level, item_start: true, .. } if owner_level == level)
        }).ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = self.markdown_body_prefix(&owner)?;
        let mut continuation = ListPrefix::parse(&decoded.text, !owner.range.is_empty())
            .ok_or(DocumentError::AmbiguousProjection)?
            .continuation;
        // Later paragraphs can enter or leave quotes inside this item.
        // Keep the item's indentation while matching the current quote owner,
        // rather than inheriting the first paragraph's inner quote scopes.
        if quote_depth > owner.quote_depth {
            continuation.push_str(&"> ".repeat(quote_depth - owner.quote_depth));
        } else {
            for _ in quote_depth..owner.quote_depth {
                let quote = continuation
                    .rfind('>')
                    .ok_or(DocumentError::AmbiguousProjection)?;
                continuation.truncate(quote);
            }
        }
        // A continuation already spells the indentation of this exact
        // owner. Keep tabs and quote spacing, even when the first item
        // marker would generate an equivalent number of spaces.
        if quote_depth == block.quote_depth
            && !block.range.is_empty()
            && matches!(
                block.kind,
                BlockKind::ListItem {
                    item_start: false,
                    ..
                }
            )
        {
            let start = self.insertion_site(
                block,
                block.range.start,
                BoundaryAffinity::Downstream,
                InsertionKind::Block,
            )?;
            let (_, line) =
                self.physical_line_ranges(self.physical_line_index_at_source(start)?)?;
            let bytes = self.source_bytes_in(line.start..start)?;
            let prefix = self.encoding().decode_region(&bytes, line.start)?.text;
            if !prefix.is_empty() && prefix.chars().all(|c| matches!(c, ' ' | '\t' | '>')) {
                continuation = prefix;
            }
        }
        Ok((owner, decoded, continuation))
    }

    /// Whether the caret can create another paragraph in its existing item.
    /// Literal views, code bodies and table cells keep their own break actions.
    pub fn can_insert_list_paragraph(&self, at: usize) -> bool {
        self.format() == Format::Markdown
            && self.text_point(at).is_ok()
            && self.projection().table_cell_at(at).is_none()
            && edit_boundary::paragraph_at(self, at)
                .ok()
                .flatten()
                .is_some_and(|block| {
                    block.list_level().is_some()
                        && !block.style.is_code_block()
                        && !block.markdown_html
                        && !block.thematic_break
                })
    }

    pub(super) fn prepare_list_paragraph(
        &self,
        at: usize,
        affinity: BoundaryAffinity,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.text_point(at)?;
        if !self.can_insert_list_paragraph(at) {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        let folded_source = if self
            .projection()
            .text_tree()
            .slice(at..at.saturating_add(1))
            .as_deref()
            == Ok(" ")
            && !self
                .projection()
                .style_spans_for_region(&(at..at + 1))
                .iter()
                .any(|span| {
                    span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
                }) {
            if let Some(source) = self.projection().source_range(at..at + 1) {
                let bytes = self
                    .state()
                    .source
                    .bytes_in(source.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let decoded = self.encoding().decode_region(&bytes, source.start)?;
                (!normalize(&decoded, self.file_format()).endings.is_empty()).then_some(source)
            } else {
                None
            }
        } else {
            None
        };
        let folded_prefix_end = if let Some(source) = &folded_source {
            let next = self
                .projection()
                .source_insertion_point(at + 1, true)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let row = self
                .state()
                .source_hard_lines
                .line_at_offset(next)
                .and_then(|index| self.state().source_hard_lines.get(index))
                .ok_or(DocumentError::AmbiguousProjection)?;
            let bytes = self
                .state()
                .source
                .bytes_in(row.start..next)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = self.encoding().decode_region(&bytes, row.start)?;
            // Folded-space provenance can stop before an inner quote marker.
            // The new separator already carries that container prefix; consume
            // only its old structural spelling, leaving inline openers intact.
            let prefix = crate::document::markdown_quotes::container_prefix(&decoded.text);
            Some(
                source.end.max(
                    decoded
                        .source_boundary(prefix)
                        .ok_or(DocumentError::AmbiguousProjection)?,
                ),
            )
        } else {
            None
        };
        let block =
            edit_boundary::paragraph_at(self, at)?.ok_or(DocumentError::AmbiguousProjection)?;
        let (owner, decoded, continuation) = self.markdown_list_continuation_context(at)?;
        let source_at = self.insertion_site(&block, at, affinity, InsertionKind::Block)?;
        let mut separator = markdown_split::paragraph_separator(&block, at, &continuation);
        if at == block.range.start {
            separator.insert_str(0, "<span></span>");
            if block.range.is_empty()
                && owner.id == block.id
                && !decoded.text.ends_with([' ', '\t'])
            {
                separator.insert(0, ' ');
            }
        }
        if at == block.range.end {
            // Blank indented lines alone are trivia, and cannot preserve an
            // editable continuation on save/reopen. This passive empty inline
            // body gives the paragraph an exact source-backed owner.
            if !block.range.is_empty() || self.markdown_inline_suffix(source_at)?.is_none() {
                separator.push_str("<span></span>");
            }
        }
        // A folded ending contributes one visible space. Replace that exact
        // source run with the new separator instead of first deleting it in a
        // scratch document, which would require an unrelated full reprojection.
        let edit = TextEdit::new(at..at + usize::from(folded_source.is_some()), "\n");
        let source = folded_source.clone().unwrap_or(source_at..source_at);
        let mut patches = markdown_split::separator_patches(self, &edit.range, source, &separator)?;
        if let (Some(folded), Some(end)) = (&folded_source, folded_prefix_end) {
            let patch = patches
                .iter_mut()
                .find(|patch| patch.range.start <= folded.start && folded.end <= patch.range.end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            patch.range.end = patch.range.end.max(end);
        }
        if block.range.is_empty() && block.kind == BlockKind::Paragraph {
            self.preserve_empty_list_body_prefix(source_at, &continuation, &mut patches)?;
        }
        if at == block.range.start && folded_source.is_none() {
            patches.extend(self.separate_from_preceding_prose(&block, source_at, &continuation)?);
        }
        self.preserve_markdown_edit_boundaries(
            std::slice::from_ref(&edit),
            std::iter::once(&edit.range),
            &mut patches,
        )?;
        let replaced = edit.range.clone();
        let prepared = self.prepare_text_edits_with_patches(vec![edit], Some(patches))?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let before = candidate
            .projection
            .blocks_for_region(&(at..at))
            .into_iter()
            .find(|paragraph| paragraph.range.start <= at && at <= paragraph.range.end)
            .ok_or(DocumentError::VerificationFailed)?;
        let after = candidate
            .projection
            .blocks_for_region(&(at + 1..at + 1))
            .into_iter()
            .find(|paragraph| paragraph.range.start == at + 1)
            .ok_or(DocumentError::VerificationFailed)?;
        let BlockKind::ListItem {
            ordered,
            ordinal,
            level,
            ..
        } = owner.kind
        else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let mut retained_kind = block.kind.clone();
        if matches!(retained_kind, BlockKind::Paragraph) {
            retained_kind = owner.kind.clone();
            if let BlockKind::ListItem {
                item_start,
                container_start,
                ..
            } = &mut retained_kind
            {
                *item_start = false;
                *container_start = false;
            }
        }
        if !matches!(after.kind, BlockKind::ListItem {
            ordered: next_ordered, ordinal: next_ordinal, level: next_level, item_start: false, ..
        } if next_ordered == ordered && next_ordinal == ordinal && next_level == level)
            || before.kind != retained_kind
            || before.list_item_owner() != after.list_item_owner()
            || before.quote_depth != block.quote_depth
            || after.quote_depth != block.quote_depth
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        if !replaced.is_empty() {
            markdown_split::verify_survivors(self, &prepared, &replaced)?;
        }
        Ok(prepared)
    }

    /// A block that interrupts item prose (an ATX heading, quote or fence)
    /// may start on the row after that prose. A paragraph inserted before it
    /// would instead continue the prose lazily, so separate it with a blank
    /// row carrying the container's quote markers. Item first rows are left
    /// alone: a blank row between items would only loosen the list.
    pub(super) fn separate_from_preceding_prose(
        &self,
        block: &crate::document::Block,
        source_at: usize,
        continuation: &str,
    ) -> Result<Option<SourcePatch>, ModelTransactionError> {
        if matches!(
            block.kind,
            BlockKind::ListItem {
                item_start: true,
                ..
            }
        ) {
            return Ok(None);
        }
        let lines = &self.state().source_hard_lines;
        let Some(index) = lines.line_at_offset(source_at) else {
            return Ok(None);
        };
        let (Some(row), Some(previous)) = (
            lines.get(index),
            index.checked_sub(1).and_then(|i| lines.get(i)),
        ) else {
            return Ok(None);
        };
        let decode = |range: std::ops::Range<usize>| -> Result<String, DocumentError> {
            let bytes = self
                .state()
                .source
                .bytes_in(range.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
            Ok(self.encoding().decode_region(&bytes, range.start)?.text)
        };
        // Only prose continues lazily; headings, code, HTML and rules end
        // at their own row.
        let start = block.range.start;
        let prose = start > 0
            && self
                .projection()
                .blocks_for_region(&(start - 1..start - 1))
                .iter()
                .any(|prior| {
                    prior.range.end + 1 == start
                        && !prior.range.is_empty()
                        && prior.heading_level().is_none()
                        && !prior.style.is_code_block()
                        && !prior.markdown_html
                        && !prior.thematic_break
                });
        if !prose {
            return Ok(None);
        }
        let lead = decode(row.start..source_at)?;
        let lead_prefix = super::super::markdown_quotes::container_prefix(&lead);
        let above = decode(previous.clone())?;
        let above = above.trim_end_matches(['\r', '\n']);
        let above_prefix = super::super::markdown_quotes::container_prefix(above);
        // A deeper quote marker interrupts the prose by itself.
        let quotes = |prefix: &str| prefix.matches('>').count();
        if lead_prefix != lead.len()
            || above[above_prefix..].trim().is_empty()
            || quotes(&lead) > quotes(&above[..above_prefix])
        {
            return Ok(None);
        }
        let blank = format!("{}\n", continuation.trim_end_matches([' ', '\t']));
        let spelling = super::super::spell_logical_breaks(&blank, self.file_format());
        Ok(Some(SourcePatch::primary(
            row.start..row.start,
            self.encoding().encode_fragment(&spelling)?,
        )))
    }

    /// A separator caret can follow existing blank-row indentation. Reusing
    /// that prefix avoids doubling it when the empty body gains inline syntax.
    fn preserve_empty_list_body_prefix(
        &self,
        source_at: usize,
        continuation: &str,
        patches: &mut [SourcePatch],
    ) -> Result<(), ModelTransactionError> {
        let line = self
            .state()
            .source_hard_lines
            .line_at_offset(source_at)
            .and_then(|index| self.state().source_hard_lines.get(index))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let bytes = self
            .state()
            .source
            .bytes_in(line.start..source_at)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = self.encoding().decode_region(&bytes, line.start)?;
        if decoded.text == continuation {
            return Ok(());
        }
        if !decoded
            .text
            .chars()
            .all(|ch| matches!(ch, ' ' | '\t' | '>'))
        {
            return Err(DocumentError::AmbiguousProjection.into());
        }
        // Equivalent tab spelling already supplies the required columns.
        // Preserve it instead of rewriting untouched blank-row trivia.
        let expanded = |prefix: &str| {
            let mut result = String::new();
            for ch in prefix.chars() {
                if ch == '\t' {
                    for _ in 0..4 - result.len() % 4 {
                        result.push(' ');
                    }
                } else {
                    result.push(ch);
                }
            }
            result
        };
        if expanded(&decoded.text) == expanded(continuation) {
            return Ok(());
        }
        let patch = patches
            .iter_mut()
            .find(|patch| patch.range.start == source_at)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let mut replacement = self.encoding().encode_fragment(continuation)?;
        replacement.extend_from_slice(&patch.replacement);
        patch.range.start = line.start;
        patch.replacement = replacement;
        Ok(())
    }

    /// Removing an item's label releases its continuation paragraphs too.
    /// Their source indentation belongs to the item, not to the visible body.
    pub(super) fn prepare_markdown_list_as_prose(
        &self,
        range: &std::ops::Range<usize>,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if !self.format().is_markdown() {
            return Ok(None);
        }
        // Only the lists around the edit, without a whole-store copy.
        let window = self.projection().list_window(range);
        let structure = &window.structure;
        let blocks = &window.blocks;
        let block_indices = blocks
            .iter()
            .enumerate()
            .map(|(index, block)| (block.id, index))
            .collect::<std::collections::HashMap<_, _>>();
        let list_indices = structure
            .lists
            .iter()
            .enumerate()
            .map(|(index, list)| (list.id, index))
            .collect::<std::collections::HashMap<_, _>>();
        let selected = structure
            .lists
            .iter()
            .flat_map(|list| &list.items)
            .filter(|item| {
                block_indices.get(&item.paragraph_id).is_some_and(|index| {
                    let first = &blocks[*index];
                    if range.is_empty() {
                        first.range.start <= range.start && range.start <= first.range.end
                    } else {
                        first.range.start < range.end && range.start < first.range.end
                    }
                })
            })
            .collect::<Vec<_>>();
        if selected.is_empty() {
            return Ok(None);
        }
        if self.format() == Format::Markdown
            && !selected.iter().any(|item| {
                item.paragraph_ids.len() > 1
                    || !item.child_lists.is_empty()
                    || self
                        .projection()
                        .source_range(blocks[block_indices[&item.paragraph_id]].range.clone())
                        .is_some_and(|source| {
                            self.state().source_hard_lines.line_at_offset(source.start)
                                != self
                                    .state()
                                    .source_hard_lines
                                    .line_at_offset(source.end.saturating_sub(1).max(source.start))
                        })
            })
        {
            return Ok(None);
        }
        let mut patches = Vec::new();
        for item in selected {
            let first = &blocks[block_indices[&item.paragraph_id]];
            let mut ids = item.paragraph_ids.clone();
            let mut children = item.child_lists.clone();
            while let Some(id) = children.pop() {
                if let Some(index) = list_indices.get(&id) {
                    let list = &structure.lists[*index];
                    for child in &list.items {
                        ids.extend_from_slice(&child.paragraph_ids);
                        children.extend_from_slice(&child.child_lists);
                    }
                }
            }
            let last_index = ids
                .iter()
                .filter_map(|id| block_indices.get(id))
                .max()
                .unwrap();
            let last = &blocks[*last_index];
            let source_at = self.markdown_body_start(first)?;
            let source_end = if last.range.is_empty() {
                Some(self.markdown_body_start(last)?)
            } else {
                self.projection()
                    .source_range(last.range.clone())
                    .map(|source| source.end.saturating_sub(1))
            }
            .ok_or(DocumentError::AmbiguousProjection)?;
            let lines = &self.state().source_hard_lines;
            let begin = lines
                .line_at_offset(source_at)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let end = lines
                .line_at_offset(source_end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let mut code_sources = Vec::new();
            for id in &ids {
                if let Some(code) = crate::document::markdown_indented_code::source_block(
                    self,
                    &blocks[block_indices[id]],
                )? {
                    code_sources.push(code.source);
                }
            }
            let mut item_indent = 0;
            for index in begin..=end {
                let line = lines.get(index).ok_or(DocumentError::AmbiguousProjection)?;
                let bytes = self
                    .state()
                    .source
                    .bytes_in(line.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let decoded = self.encoding().decode_region(&bytes, line.start)?;
                let quote = super::super::markdown_quotes::prefix(&decoded.text);
                let body = &decoded.text[quote..];
                let mut replacement = String::new();
                let remove = if index == begin {
                    let prefix = super::super::markdown_blocks::marker_prefix_length(body)
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    item_indent = body[..prefix].bytes().fold(0, |column, byte| {
                        column + if byte == b'\t' { 4 - column % 4 } else { 1 }
                    });
                    prefix
                } else if code_sources
                    .iter()
                    .any(|code| code.start <= line.start && line.start <= code.end)
                    && body
                        .bytes()
                        .take_while(|byte| matches!(byte, b' ' | b'\t'))
                        .any(|byte| byte == b'\t')
                {
                    // Moving a tab to another column changes its width. Rewrite
                    // the indentation as spaces to retain every residual column.
                    let mut columns: usize = 0;
                    let count = body
                        .bytes()
                        .take_while(|byte| matches!(byte, b' ' | b'\t'))
                        .inspect(|byte| columns += if *byte == b'\t' { 4 - columns % 4 } else { 1 })
                        .count();
                    replacement = " ".repeat(columns.saturating_sub(item_indent));
                    count
                } else {
                    let mut column = 0;
                    body.bytes()
                        .take_while(|byte| {
                            if column >= item_indent || !matches!(byte, b' ' | b'\t') {
                                return false;
                            }
                            column += if *byte == b'\t' { 4 - column % 4 } else { 1 };
                            true
                        })
                        .count()
                };
                if remove > 0 {
                    let start = line.start
                        + self
                            .encoding()
                            .encode_fragment(&decoded.text[..quote])?
                            .len();
                    let count = self.encoding().encode_fragment(&body[..remove])?.len();
                    patches.push(SourcePatch::primary(
                        start..start + count,
                        self.encoding().encode_fragment(&replacement)?,
                    ));
                }
            }
            patches.extend(super::markdown_block_styles::support_patches(
                self,
                &(first.range.start..last.range.end),
                false,
                true,
            )?);
        }
        if patches.is_empty() {
            return Ok(None);
        }
        patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
        patches.dedup();
        let mut combined: Vec<SourcePatch> = Vec::new();
        for patch in patches {
            if let Some(previous) = combined.last_mut().filter(|previous| {
                previous.replacement.is_empty()
                    && patch.replacement.is_empty()
                    && patch.range.start <= previous.range.end
            }) {
                // A selected parent removes child indentation; a selected
                // child additionally removes its own label at the same source.
                previous.range.end = previous.range.end.max(patch.range.end);
            } else {
                combined.push(patch);
            }
        }
        let edits = Vec::new();
        Ok(Some(
            self.prepare_text_edits_with_patches(edits, Some(combined))?,
        ))
    }

    pub(in crate::document) fn markdown_source_separator_count(
        &self,
        boundary: std::ops::Range<usize>,
    ) -> Result<usize, DocumentError> {
        let spans = self.projection().provenance_for_region(&boundary);
        let first = spans
            .iter()
            .find(|span| !span.formatted.is_empty())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let last = spans
            .iter()
            .rev()
            .find(|span| !span.formatted.is_empty())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let bytes = self
            .state()
            .source
            .bytes_in(first.source.start..last.source.end)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = self.encoding().decode_region(&bytes, first.source.start)?;
        Ok(super::normalize(&decoded, self.file_format()).endings.len())
    }

    pub(super) fn prepare_markdown_list_enter(
        &self,
        at: usize,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if self.projection().table_cell_at(at).is_some() {
            return self.prepare_text_edits(vec![TextEdit::new(at..at, "\n")]);
        }
        let block =
            edit_boundary::paragraph_at(self, at)?.ok_or(DocumentError::InternalInconsistency)?;
        if block.markdown_html {
            return self.prepare_passive_html_break(at);
        }
        if block.list_level().is_some() && !self.is_trailing_blank_list_paragraph(&block)? {
            let mut prepared = self.prepare_markdown_list_split(at, false)?;
            self.record_interruption_separator(&mut prepared, at)?;
            Ok(prepared)
        } else {
            self.prepare_markdown_paragraph_enter(at, &block)
        }
    }

    pub(super) fn prepare_empty_list_item_join(
        &self,
        at: usize,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let block = edit_boundary::paragraph_at(self, at)?
            .filter(|block| self.projection().can_join_empty_item_to_previous(block))
            .ok_or(DocumentError::UnsupportedFormatting)?;
        let blocks = self.projection().list_indentation_blocks();
        let index = blocks
            .index_touching_point(at)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let level = block
            .list_level()
            .ok_or(DocumentError::AmbiguousProjection)?;
        let key = u16::from(level) + 1;
        let boundary = |summary: super::super::range_index::NavigationSummary| {
            summary.minimum < key || summary.minimum_start <= key
        };
        let sibling = blocks
            .find_navigation(0..index, true, boundary)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let previous = blocks
            .get(sibling)
            .filter(|previous| previous.list_level() == Some(level))
            .ok_or(DocumentError::AmbiguousProjection)?;

        // Remove just the separator and marker. Authored invisible spans
        // stay at the join, while a generated empty body goes with its item.
        let body = self.markdown_body_start(&block)?;
        let row = self.physical_line_index_at_source(body)?;
        let (_, line) = self.physical_line_ranges(row)?;
        let prior_row = row
            .checked_sub(1)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let (_, above) = self.physical_line_ranges(prior_row)?;
        let mut patches = vec![SourcePatch::primary(above.end..body, Vec::new())];
        if let Some(placeholder) = self.state().source.placeholder_in(body..line.end) {
            patches.push(SourcePatch::primary(placeholder, Vec::new()));
        }

        // The two markers can have different widths, notably at 9 -> 10.
        // Shift only the transferred rows, before renumbering later siblings.
        let width = |owner: &crate::document::Block| -> Result<usize, DocumentError> {
            let prefix = self.markdown_body_prefix(owner)?;
            let markers = ListPrefix::parse(&prefix.text, !owner.range.is_empty())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let quote = super::super::markdown_quotes::prefix(&markers.continuation);
            Ok(markdown_numbering::columns(&markers.continuation[quote..]))
        };
        let current = width(&block)?;
        let delta = width(&previous)? as isize - current as isize;
        if delta != 0 {
            let end = blocks
                .find_navigation(index + 1..blocks.len(), false, boundary)
                .unwrap_or(blocks.len());
            let last = blocks
                .get(end - 1)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let extent = self
                .projection()
                .paragraph_source_extent(&last)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let last_row =
                self.physical_line_index_at_source(extent.end.saturating_sub(1).max(extent.start))?;
            let mut indents = BTreeMap::new();
            Self::resize_list_indents(
                self.state(),
                row + 1..=last_row,
                current,
                delta,
                &mut indents,
            )?;
            Self::append_indent_patches(self.state(), indents, &mut patches)?;
        }
        let start = at
            .checked_sub(1)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let prepared = self.prepare_text_edits_with_patch_policy(
            vec![TextEdit::new(start..at, "")],
            Some(patches),
            true,
        )?;

        // A change of owner can leave every displayed character unchanged.
        // Check the new boundary against the sibling in the same projection.
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let joined = candidate.projection.list_indentation_blocks();
        let owner = joined
            .get(sibling)
            .and_then(|before| before.list_item_owner())
            .ok_or(DocumentError::VerificationFailed)?;
        if !joined.get(index).is_some_and(|next| {
            next.range.start == at
                && next
                    .containers
                    .iter()
                    .any(|member| member.container.id == owner)
        }) {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok(prepared)
    }

    /// Resolve Enter at a leaf boundary before dispatching to quote or
    /// list editing. Opening a line beside the leaf has a different style.
    pub(super) fn prepare_markdown_enter_at_block_start(
        &self,
        at: usize,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        let Some(block) = edit_boundary::paragraph_at(self, at)? else {
            return Ok(None);
        };
        if let Some(level) = block.heading_split_level(at) {
            return self.prepare_heading_start_split(&block, level).map(Some);
        }
        // Enter on an empty nested item lifts it one level.
        if !block.range.is_empty()
            || !matches!(
                block.kind,
                BlockKind::ListItem {
                    level: 1..,
                    item_start: true,
                    ..
                }
            )
        {
            return Ok(None);
        }
        self.prepare_list_indent(at..at, true).map(Some)
    }

    fn prepare_heading_start_split(
        &self,
        block: &crate::document::Block,
        level: u8,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        // Insert before the complete heading, leaving its inline anchors,
        // closing hashes or Setext underline attached to the original text.
        let at = block.range.start;
        let site = self.insertion_site(
            block,
            at,
            BoundaryAffinity::Downstream,
            InsertionKind::Block,
        )?;
        let (_, row) = self.physical_line_ranges(self.physical_line_index_at_source(site)?)?;
        let start = row.start.max(self.projection().source_content_start());
        let bytes = self.source_bytes_in(start..site)?;
        let prefix = self.encoding().decode_region(&bytes, start)?.text;
        let sibling = matches!(
            block.kind,
            BlockKind::ListItem {
                item_start: true,
                ..
            }
        );
        let mut syntax = format!("{} ", "#".repeat(usize::from(level)));
        if sibling {
            // A shared row can open multiple items. Repeat only the innermost
            // marker, retaining its width until the numbering pass can move
            // all its descendants together (including across 9 -> 10).
            let markers =
                ListPrefix::parse(&prefix, true).ok_or(DocumentError::AmbiguousProjection)?;
            syntax.push('\n');
            syntax.push_str(markers.parent());
            syntax.push_str(&prefix[markers.marker.start..]);
        } else {
            syntax.push_str(&markdown_split::paragraph_separator(block, at, &prefix));
        }
        let edit = TextEdit::new(at..at, "\n");
        let patches = markdown_split::separator_patches(self, &edit.range, site..site, &syntax)?;
        let prepared = self.prepare_text_edits_with_patches(vec![edit], Some(patches))?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let blocks = candidate.projection.blocks_for_region(&(at..at + 1));
        let upper = blocks
            .iter()
            .find(|b| b.range == (at..at))
            .ok_or(DocumentError::VerificationFailed)?;
        let lower = blocks
            .iter()
            .find(|b| b.range.start == at + 1)
            .ok_or(DocumentError::VerificationFailed)?;
        if upper.style != block.style
            || lower.style != block.style
            || !upper
                .containers
                .iter()
                .map(|m| m.container.kind)
                .eq(block.containers.iter().map(|m| m.container.kind))
            || (upper.list_item_owner() != lower.list_item_owner()) != sibling
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok(prepared)
    }

    /// An empty first item of a nested list needs a blank line to interrupt
    /// its parent's paragraph. When a split creates that item and its blank
    /// line, record the line as the transient list separator: the first text
    /// typed into the item retires it in the same transaction, so the parent
    /// list keeps its tightness. An authored blank line is never recorded.
    fn record_interruption_separator(
        &self,
        prepared: &mut PreparedModelTransaction,
        at: usize,
    ) -> Result<(), DocumentError> {
        if self.format() != Format::Markdown {
            return Ok(());
        }
        if let Some(origin) = edit_boundary::paragraph_at(self, at)? {
            if interruption_separator(self.state(), origin.range.start).is_some() {
                return Ok(());
            }
        }
        let PreparedPublication::State(candidate) = &mut prepared.publication else {
            return Ok(());
        };
        for item in [at, at + 1] {
            let empty = candidate
                .projection
                .blocks_for_region(&(item..item))
                .iter()
                .any(|block| block.range == (item..item));
            if let Some(separator) = interruption_separator(candidate, item).filter(|_| empty) {
                std::sync::Arc::make_mut(candidate).transient_list_separator = Some(separator);
                break;
            }
        }
        Ok(())
    }

    /// An empty paragraph spelled only by blank lines after a list's last
    /// item: exiting an item leaves it, and the parser still assigns it to
    /// that item. It is an independent paragraph, not an item continuation.
    pub(super) fn is_trailing_blank_list_paragraph(
        &self,
        block: &crate::document::Block,
    ) -> Result<bool, DocumentError> {
        if !block.range.is_empty() || block.kind != BlockKind::Paragraph {
            return Ok(false);
        }
        let projection = self.projection();
        let next = block.range.end + 1;
        if next <= projection.text_tree().byte_len()
            && projection
                .blocks_for_region(&(next..next))
                .iter()
                .any(|following| {
                    following.range.start == next
                        && following.list_level().is_some()
                        && !matches!(
                            following.kind,
                            BlockKind::ListItem {
                                container_start: true,
                                level: 0,
                                ..
                            }
                        )
                })
        {
            return Ok(false);
        }
        let source = self.markdown_body_start(block)?;
        let lines = &self.state().source_hard_lines;
        let Some(line) = lines
            .line_at_offset(source)
            .and_then(|index| lines.get(index))
        else {
            return Ok(false);
        };
        let bytes = self
            .state()
            .source
            .bytes_in(line.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        Ok(self
            .encoding()
            .decode_region(&bytes, line.start)?
            .text
            .trim()
            .is_empty())
    }

    /// Passive HTML owns its element boundaries, which Markdown paragraph
    /// syntax cannot split. Enter and line opens add a break inside the
    /// element in every container, as they already do at the top level.
    pub(super) fn prepare_passive_html_break(
        &self,
        at: usize,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_text_edits_with_patches(vec![TextEdit::new(at..at, "\n")], None)
    }

    fn prepare_markdown_paragraph_enter(
        &self,
        at: usize,
        block: &crate::document::Block,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let following_override = (at < block.range.end).then(|| block.style.clone());
        self.prepare_open_paragraph_with_following(at, at, true, following_override)
    }

    pub(super) fn prepare_open_line(
        &self,
        at: usize,
        origin: usize,
        after: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&(at..at))?;
        self.validate_range(&(origin..origin))?;
        if let Some((prepared, _)) = self.prepare_literal_terminal_break(at, "")? {
            return Ok(prepared);
        }
        if self.format().is_markdown() {
            // Table cells and code (including front matter) take Enter's
            // in-owner hard break: a new row inside the cell or a literal line
            // inside the code, never a following paragraph outside it.
            let code = edit_boundary::paragraph_at(self, origin)?
                .map(|block| edit_boundary::is_code_paragraph(self, &block))
                .transpose()?
                .unwrap_or(false);
            let in_cell = self.projection().table_cell_at(origin).is_some();
            if in_cell {
                let side = if after {
                    BoundaryAffinity::Upstream
                } else {
                    BoundaryAffinity::Downstream
                };
                if let Some(prepared) = self.prepare_markdown_cell_break(at, side, true)? {
                    return Ok(prepared);
                }
            }
            if code || in_cell {
                let payload = FormattedTextPayload::new(&self.hard_line_snapshot(), "\n", vec![0])
                    .map_err(|_| DocumentError::InternalInconsistency)?;
                return self.prepare_formatted_payload_edits(vec![FormattedPayloadEdit::new(
                    at..at,
                    payload,
                )]);
            }
            let mut prepared = self.prepare_open_paragraph(at, origin, after)?;
            self.record_interruption_separator(&mut prepared, at)?;
            return Ok(prepared);
        }
        self.prepare_text_edits_with_patches(vec![TextEdit::new(at..at, "\n")], None)
    }

    /// A line-open is one paragraph intention: split in the native format,
    /// then assign the originating paragraph's following style to the new side.
    /// Scratch composition keeps both steps one verified, local source edit.
    fn prepare_open_paragraph(
        &self,
        at: usize,
        origin: usize,
        after: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_open_paragraph_with_following(at, origin, after, None)
    }

    fn prepare_open_paragraph_with_following(
        &self,
        at: usize,
        origin: usize,
        after: bool,
        following_override: Option<StyleId>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let block =
            edit_boundary::paragraph_at(self, at)?.ok_or(DocumentError::InternalInconsistency)?;
        if self.format() == Format::Markdown && block.markdown_html {
            return self.prepare_passive_html_break(at);
        }
        if self.format() == Format::Markdown
            && matches!(
                block.kind,
                BlockKind::ListItem {
                    ordered: true,
                    ordinal: 999_999_999..,
                    ..
                }
            )
        {
            // Once the generated decimal spelling becomes literal, the
            // retained body takes its parsed paragraph treatment. Applying an
            // old generated list style to it would recreate the retired list.
            return self.prepare_markdown_list_split(at, true);
        }
        let heading_start = if self.format() == Format::Markdown
            && at == block.range.start
            && block.quote_depth == 0
        {
            match block.kind {
                BlockKind::Heading(level) => Some(level),
                _ => None,
            }
        } else {
            None
        };
        let support = if heading_start.is_some() {
            Vec::new()
        } else {
            self.markdown_structural_support(&[TextEdit::new(at..at, "\n")], None)?
        };
        if !support.is_empty() {
            return self.prepare_markdown_supporting_patches(support, |doc| {
                doc.prepare_open_paragraph_with_following(at, origin, after, following_override)
            });
        }
        if !block.range.is_empty()
            && block.list_level().is_some()
            && block.heading_level().is_some()
        {
            return self.prepare_list_paragraph(at, BoundaryAffinity::Downstream);
        }
        let origin = edit_boundary::paragraph_at(self, origin)?
            .ok_or(DocumentError::InternalInconsistency)?;
        // Raw separator paragraphs acquire the generated item style when an
        // explicit empty body is materialized, without changing their owner.
        let materialized_style =
            |paragraph: &crate::document::Block| -> Result<StyleId, DocumentError> {
                if paragraph.range.is_empty()
                    && paragraph.kind == BlockKind::Paragraph
                    && paragraph.list_level().is_some()
                    && !self.is_trailing_blank_list_paragraph(paragraph)?
                {
                    if let Some(level) = paragraph.list_level() {
                        if let Some(ordered) =
                            paragraph.containers.iter().rev().find_map(|member| {
                                if let ContainerKind::List { ordered } = member.container.kind {
                                    Some(ordered)
                                } else {
                                    None
                                }
                            })
                        {
                            return Ok(self
                                .projection()
                                .style_sheet()
                                .list_style_id(ordered, level));
                        }
                    }
                }
                Ok(paragraph.style.clone())
            };
        let retained_style = materialized_style(&block)?;
        let origin_style = materialized_style(&origin)?;
        let next = following_override.unwrap_or_else(|| {
            self.projection()
                .style_sheet()
                .next_paragraph_style(&origin_style)
                .cloned()
                .unwrap_or_else(|_| origin_style.clone())
        });
        let mut scratch = self.scratch_document();
        let mut sources = PatchComposition::new(self.source_byte_len());
        let split = if let Some(level) = heading_start {
            let start = scratch.insertion_site(
                &block,
                at,
                BoundaryAffinity::Downstream,
                InsertionKind::Block,
            )?;
            // Opening before a heading must precede its complete source
            // owner. Inserting after its prefix would expose the retained
            // closing hashes or leave a Setext underline on the wrong body.
            let syntax = if after {
                format!("{} \n\n", "#".repeat(level as usize))
            } else {
                let line = scratch.physical_line_index_at_source(start)?;
                let adjacent = line
                    .checked_sub(1)
                    .map(|prev| scratch.physical_line_ranges(prev))
                    .transpose()?
                    .is_some_and(|(_, content)| !content.is_empty());
                if adjacent {
                    "\n<span></span>\n\n"
                } else {
                    "<span></span>\n\n"
                }
                .to_owned()
            };
            let patches =
                markdown_split::separator_patches(&scratch, &(at..at), start..start, &syntax)?;
            scratch
                .prepare_text_edits_with_patches(vec![TextEdit::new(at..at, "\n")], Some(patches))?
        } else if block.range.is_empty()
            && block.kind == BlockKind::Paragraph
            && block.list_level().is_some()
            && !self.is_trailing_blank_list_paragraph(&block)?
        {
            scratch.prepare_list_paragraph(at, BoundaryAffinity::Downstream)?
        } else if matches!(block.kind, BlockKind::ListItem { .. }) {
            if self.format() == Format::Markdown {
                scratch.prepare_markdown_list_split(at, true)?
            } else {
                scratch.prepare_structural_list_enter(at)?
            }
        } else if self.format() == Format::Markdown
            && (block.style.is_block_quote() || block.quote_depth > 0)
        {
            scratch
                .prepare_markdown_quote_enter(at)?
                .ok_or(DocumentError::AmbiguousProjection)?
        } else {
            scratch.prepare_text_edits_with_patches(vec![TextEdit::new(at..at, "\n")], None)?
        };
        let before = split
            .text_position_map()
            .map_text_point(
                scratch.text_point(at)?,
                Association::BeforeInsertion,
                BoundaryAffinity::Downstream,
                DeletionRecovery::PreferFollowingThenPreceding,
            )?
            .value()
            .ok_or(DocumentError::AmbiguousProjection)?
            .offset();
        let inserted = split
            .summary()
            .formatted_splices()
            .iter()
            .find(|splice| splice.old_range() == (at..at))
            .ok_or(DocumentError::VerificationFailed)?
            .inserted_len();
        let following = before + inserted;
        let split_splices = split.summary().formatted_splices().to_vec();
        record_open_paragraph_step(&mut scratch, split, &mut sources)?;
        // The opposite side retains the original paragraph's style even when
        // an adapter's ordinary split defaults a heading to body text.
        for (point, style) in if after {
            [(before, retained_style.clone()), (following, next.clone())]
        } else {
            [(following, retained_style.clone()), (before, next.clone())]
        } {
            let actual = scratch
                .projection()
                .blocks_for_region(&(point..point))
                .into_iter()
                .find(|block| block.range.start <= point && point <= block.range.end)
                .ok_or(DocumentError::VerificationFailed)?;
            // Image is derived from the retained object, not an authored
            // paragraph assignment for the empty side of a split.
            let style = if style.is_image() {
                if actual.style.is_image() {
                    actual.style.clone()
                } else {
                    scratch.projection().style_sheet().base_paragraph.clone()
                }
            } else {
                style
            };
            if actual.style != style {
                let styled = scratch.prepare_markdown_paragraph_style(actual.range, style)?;
                if let PreparedPublication::State(candidate) = &styled.publication {
                    if !candidate.projection.same_text(scratch.projection()) {
                        return Err(DocumentError::VerificationFailed.into());
                    }
                }
                record_open_paragraph_step(&mut scratch, styled, &mut sources)?;
            }
        }
        let patches = sources.source_patches();
        // Keep the authored break distinct from adjacent support replacements.
        // Coalescing them makes BeforeInsertion cross the break for O when an
        // old collapsed space is replaced by NBSP at that same boundary.
        let mut delta = 0isize;
        let edits = split_splices
            .iter()
            .map(|splice| {
                let range = splice.old_range();
                let start = range
                    .start
                    .checked_add_signed(delta)
                    .ok_or(DocumentError::InternalInconsistency)?;
                let replacement = scratch
                    .projection()
                    .text_tree()
                    .slice(start..start + splice.inserted_len())
                    .map_err(DocumentError::FormattedTextStorage)?;
                delta += splice.inserted_len() as isize - range.len() as isize;
                Ok(TextEdit::new(range, replacement))
            })
            .collect::<Result<Vec<_>, DocumentError>>()?;
        let prepared = self.prepare_text_edits_with_patches(edits.clone(), Some(patches))?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        // Both results retain the untouched blocks and styles as the same
        // shifted structure, so compare the edited extent with its complete
        // neighboring blocks, and the totals, rather than the whole document.
        let (actual_projection, expected_projection) =
            (&candidate.projection, scratch.projection());
        let delta = edits
            .iter()
            .map(|edit| edit.replacement.len() as isize - edit.range.len() as isize)
            .sum::<isize>();
        let changed = edits.first().map_or(at, |edit| edit.range.start)
            ..edits
                .last()
                .map_or(at, |edit| edit.range.end)
                .checked_add_signed(delta)
                .ok_or(DocumentError::InternalInconsistency)?;
        let length = actual_projection.text_tree().byte_len();
        let around = changed.start.saturating_sub(1)..changed.end.saturating_add(1).min(length);
        let actual = actual_projection.blocks_for_region(&around);
        let expected = expected_projection.blocks_for_region(&around);
        let extent = actual
            .first()
            .map_or(around.start, |block| block.range.start.min(around.start))
            ..actual
                .last()
                .map_or(around.end, |block| block.range.end.max(around.end));
        if length != expected_projection.text_tree().byte_len()
            || actual_projection.block_count() != expected_projection.block_count()
            || actual_projection.style_span_count() != expected_projection.style_span_count()
            || actual.len() != expected.len()
            || actual.iter().zip(&expected).any(|(a, b)| {
                a.range != b.range
                    || a.kind != b.kind
                    || a.style != b.style
                    || a.direct_paragraph != b.direct_paragraph
                    || a.direct_default_character != b.direct_default_character
            })
            || actual_projection.style_spans_touching(&extent)
                != expected_projection.style_spans_touching(&extent)
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        Ok(prepared)
    }

    fn prepare_markdown_list_split(
        &self,
        at: usize,
        force_new_item: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let block = self
            .projection()
            .blocks_for_region(&(at..at))
            .into_iter()
            .find(|block| block.range.start <= at && at <= block.range.end)
            .ok_or(DocumentError::InternalInconsistency)?;
        // An opening before a continuation belongs to the same item. A
        // heading is also a leaf inside the item. Its following paragraph
        // inherits the container while the heading stays on its own text.
        if !block.range.is_empty()
            && (block.heading_level().is_some()
                || at == block.range.start
                    && matches!(
                        block.kind,
                        BlockKind::ListItem {
                            item_start: false,
                            ..
                        }
                    ))
        {
            return self.prepare_list_paragraph(at, BoundaryAffinity::Downstream);
        }
        let window = self.projection().list_window(&(at..at));
        let lists = &window.structure;
        let item = lists
            .lists
            .iter()
            .flat_map(|list| &list.items)
            .find(|item| item.paragraph_ids.contains(&block.id))
            .ok_or(DocumentError::AmbiguousProjection)?;
        if block.range.is_empty()
            && !force_new_item
            && matches!(
                block.kind,
                BlockKind::ListItem {
                    item_start: true,
                    ..
                }
            )
            && item.paragraph_ids.len() == 1
            && item.child_lists.is_empty()
        {
            return self.prepare_list_style(block.range.clone(), None);
        }
        let first_id = item.paragraph_id;
        let first_paragraph = window
            .blocks
            .iter()
            .find(|candidate| candidate.id == first_id)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let BlockKind::ListItem {
            ordered, ordinal, ..
        } = first_paragraph.kind
        else {
            return Err(DocumentError::UnsupportedFormatting.into());
        };
        let decoded = self.markdown_body_prefix(first_paragraph)?;
        let markers = ListPrefix::parse(&decoded.text, !first_paragraph.range.is_empty())
            .ok_or(DocumentError::AmbiguousProjection)?;
        // Keep the marker width until the numbering pass can resize the
        // transferred continuation indentation with it (for example 9 -> 10).
        let next = ordinal.saturating_add(1);
        let provisional = if ordered
            && next <= 999_999_999
            && next.ilog10() > ordinal.max(1).ilog10()
            && at == block.range.end
            && !block.range.is_empty()
            && self.projection().has_following_item_content(&block)
        {
            ordinal
        } else {
            next
        };
        let mut prefix = markers.sibling(ordered, provisional);
        let mut new_first_task = None;
        if first_paragraph.task_checkbox.is_some() {
            if at == first_paragraph.range.start && !first_paragraph.range.is_empty() {
                // Opening before a task creates the unchecked empty side.
                // Its retained body keeps the authored checked spelling.
                let (start, original, marker) = self.checkbox_source_prefix(first_paragraph)?;
                prefix.push_str(&original[marker..marker + 3]);
                prefix.push(' ');
                let state = start
                    + self
                        .encoding()
                        .encode_fragment(&original[..marker + 1])?
                        .len();
                let space = self.encoding().encode_fragment(" ")?;
                new_first_task = Some(SourcePatch::primary(state..state + space.len(), space));
            } else {
                prefix.push_str("[ ] ");
            }
        }
        let mut separator = format!("\n{prefix}");
        let source_at = self.insertion_site(
            &block,
            at,
            BoundaryAffinity::Downstream,
            InsertionKind::Split,
        )?;
        let edit = TextEdit::new(at..at, "\n");
        let mut range = source_at..source_at;
        let needs_body = at == block.range.end
            && !block.range.is_empty()
            && super::markdown_list_structure::needs_body_before_descendants(self, &block, &[])?;
        if quote_inside_item(&block)
            || at == block.range.start && markers.needs_empty_body
            || needs_body
        {
            // A bare marker cannot keep the rest of its item
            // across a blank line. Bare quotes and rules also need a body.
            // Materialize either empty side of the split without changing
            // its list or quote ownership or adding visible content.
            if at == block.range.start && block.id == first_paragraph.id {
                separator.insert_str(0, "<span></span>");
            }
            if at == block.range.end {
                separator.push_str("<span></span>");
            }
        }
        let mut materializes_empty_body =
            block.range.is_empty() && block.kind == BlockKind::Paragraph;
        if at == block.range.start && block.id != first_paragraph.id {
            if matches!(block.kind, BlockKind::Paragraph) {
                // An editable raw separator has no source body to retain.
                // Keep its body before appending the new item's marker.
                separator.insert_str(0, "<span></span>");
            } else if block.range.is_empty() {
                // Keep an existing passive empty body with the old item.
                // A physically blank quoted continuation needs such a body
                // too; otherwise its old paragraph disappears on the split.
                let current = self
                    .state()
                    .source_hard_lines
                    .line_at_offset(source_at)
                    .and_then(|line| self.state().source_hard_lines.get(line))
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let bytes = self
                    .state()
                    .source
                    .bytes_in(current.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let decoded = self.encoding().decode_region(&bytes, current.start)?;
                let end = decoded.text.trim_end_matches(['\r', '\n']).len();
                let at = decoded
                    .source_boundary(end)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                range = at..at;
                if crate::document::markdown_quotes::container_prefix(&decoded.text[..end]) == end {
                    materializes_empty_body = true;
                    separator.insert_str(0, "<span></span>");
                }
            } else {
                separator.insert_str(0, "<span></span>");
            }
        }
        let mut patches = markdown_split::separator_patches(self, &edit.range, range, &separator)?;
        if let Some(patch) = new_first_task {
            patches.push(patch);
        }
        if materializes_empty_body {
            let (_, _, continuation) = self.markdown_list_continuation_context(at)?;
            let body_at = patches[0].range.start;
            self.preserve_empty_list_body_prefix(body_at, &continuation, &mut patches)?;
        }
        self.preserve_markdown_edit_boundaries(
            std::slice::from_ref(&edit),
            std::iter::once(&edit.range),
            &mut patches,
        )?;
        if ordered && ordinal >= 999_999_999 {
            // The next decimal spelling is ordinary CommonMark text. Its
            // visible marker and continuation ownership are intentionally
            // determined by the same source parser used on reopen.
            return self.prepare_reprojected_source_patches(patches);
        }
        self.prepare_text_edits_with_patches(vec![edit], Some(patches))
    }
}

fn record_open_paragraph_step(
    scratch: &mut Document,
    prepared: PreparedModelTransaction,
    sources: &mut PatchComposition,
) -> Result<(), ModelTransactionError> {
    for patch in prepared.summary.source_patches.iter().rev() {
        sources.splice(patch.range(), patch.replacement());
    }
    scratch.commit_model_transaction(prepared)?;
    Ok(())
}

/// The single blank source line between a parent item's paragraph and the
/// first item of its nested list starting at `item`.
fn interruption_separator(state: &DocumentState, item: usize) -> Option<std::ops::Range<usize>> {
    let projection = &state.projection;
    let block = projection
        .blocks_for_region(&(item..item))
        .into_iter()
        .filter(|block| block.range.start <= item && item <= block.range.end)
        .max_by_key(|block| block.range.start)?;
    let BlockKind::ListItem {
        level: level @ 1..,
        item_start: true,
        container_start: true,
        ..
    } = block.kind
    else {
        return None;
    };
    if block.range.start != item || item == 0 {
        return None;
    }
    let parent = projection
        .blocks_for_region(&(item - 1..item - 1))
        .into_iter()
        .find(|parent| parent.range.end + 1 == item)?;
    if parent.range.is_empty()
        || parent.list_level() != Some(level - 1)
        || parent.quote_depth != block.quote_depth
    {
        return None;
    }
    let parent_source = projection.source_range(parent.range.clone())?;
    let item_source = projection.source_insertion_point(item, true)?;
    let lines = &state.source_hard_lines;
    let parent_line =
        lines.line_at_offset(parent_source.end.saturating_sub(1).max(parent_source.start))?;
    if lines.line_at_offset(item_source)? != parent_line + 2 {
        return None;
    }
    let blank = lines.get(parent_line + 1)?;
    let bytes = state.source.bytes_in(blank.clone())?;
    let text = state.encoding.decode_region(&bytes, blank.start).ok()?.text;
    text.bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'>' | b'\r' | b'\n'))
        .then_some(blank)
}
