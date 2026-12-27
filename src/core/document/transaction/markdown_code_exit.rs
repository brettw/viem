//! Leave a literal code owner after its configured number of final blank rows.
//! The retained body and authored fence stay byte-exact.
use super::*;

impl Document {
    fn code_block_exit_tail(
        &self,
        at: usize,
        blank_lines: Option<usize>,
    ) -> Result<Option<(super::super::Block, Range<usize>)>, DocumentError> {
        if self.format() != Format::Markdown {
            return Ok(None);
        }
        let Some(block) = super::super::edit_boundary::paragraph_at(self, at)? else {
            return Ok(None);
        };
        if at != block.range.end
            || block.markdown_html
            || !super::super::edit_boundary::is_code_paragraph(self, &block)?
        {
            return Ok(None);
        }
        let lines = self.hard_line_snapshot();
        let current = lines
            .line_at_offset(at)
            .map_err(|_| DocumentError::AmbiguousProjection)?;
        let mut first_blank = at;
        for distance in 0..blank_lines.unwrap_or(block.code_kind.exit_blank_lines()) {
            let Some(line) = current
                .index()
                .checked_sub(distance)
                .and_then(|index| lines.line(index))
            else {
                return Ok(None);
            };
            let range = line.content_range();
            if range.start < block.range.start {
                return Ok(None);
            }
            first_blank = range.start;
            let mut offset = range.start;
            while offset < range.end {
                let bytes = self.projection().text_tree().byte_chunk_at(offset);
                let length = bytes.len().min(range.end - offset);
                if length == 0 {
                    return Err(DocumentError::AmbiguousProjection);
                }
                if !bytes[..length]
                    .iter()
                    .all(|byte| matches!(byte, b' ' | b'\t'))
                {
                    return Ok(None);
                }
                offset += length;
            }
        }
        // Consume the separator before these rows too, leaving the retained
        // final code line intact. Each row must belong to this code owner.
        let tail = first_blank.saturating_sub(1).max(block.range.start)..at;
        Ok(Some((block, tail)))
    }

    pub(crate) fn code_block_exit_request(
        &self,
        at: usize,
    ) -> Result<Option<ModelRequest>, DocumentError> {
        Ok(self
            .code_block_exit_tail(at, None)?
            .map(|_| ModelRequest::ExitCodeBlock {
                document: self.id(),
                revision: self.revision(),
                at,
            }))
    }

    pub(super) fn prepare_code_block_exit(
        &self,
        at: usize,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let exit = self
            .code_block_exit_tail(at, None)?
            .ok_or(DocumentError::UnsupportedFormatting)?;
        self.prepare_code_block_exit_tail(exit)
    }

    /// Removing code treatment at a caret on the final blank row of a code
    /// owner with other rows ends the owner before that row, as Enter's exit
    /// does, instead of turning the whole body into prose.
    pub(super) fn prepare_code_block_final_row_exit(
        &self,
        range: &Range<usize>,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if !range.is_empty() {
            return Ok(None);
        }
        let Some(exit) = self.code_block_exit_tail(range.start, Some(1))? else {
            return Ok(None);
        };
        if exit.1.start <= exit.0.range.start {
            return Ok(None);
        }
        self.prepare_code_block_exit_tail(exit).map(Some)
    }

    fn prepare_code_block_exit_tail(
        &self,
        (block, tail): (super::super::Block, Range<usize>),
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let fence = super::super::markdown_code::fenced_source(self, &block)?
            .ok_or(DocumentError::UnsupportedFormatting)?;
        let source_tail = self
            .projection()
            .source_range(tail.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let ending = self.file_format().spelling();
        let continuation = if block.list_level().is_some() {
            fence.body_prefix.clone()
        } else {
            fence.body_prefix[..super::super::markdown_quotes::prefix(&fence.body_prefix)]
                .to_owned()
        };
        let separator = if continuation.is_empty() {
            ending.repeat(2)
        } else {
            format!(
                "{ending}{}{ending}{continuation}<span></span>",
                continuation.trim_end_matches([' ', '\t'])
            )
        };
        let (after, syntax) = if let Some(end) = fence.closing_content_end {
            (end, separator)
        } else {
            // An unclosed fence at EOF gains only its missing closer. Keep the
            // original marker kind and width and the retained body bytes.
            let marker = (fence.delimiter as char).to_string().repeat(fence.width);
            (
                fence.body.end,
                format!("{ending}{}{marker}{separator}", fence.body_prefix),
            )
        };
        let patches = vec![
            SourcePatch::primary(source_tail, Vec::new()),
            SourcePatch::primary(after..after, self.encoding().encode_fragment(&syntax)?),
        ];
        let cursor = tail.start + 1;
        let mut prepared = self.prepare_exit_split(tail.clone(), patches)?;
        self.record_structural_placeholders(&mut prepared)?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let blocks = candidate
            .projection
            .blocks_for_region(&(tail.start..cursor));
        let retained = blocks
            .iter()
            .find(|b| b.range.start == block.range.start && b.range.end == tail.start);
        let paragraph = blocks.iter().find(|b| b.range == (cursor..cursor));
        if !retained.is_some_and(|b| {
            b.style == block.style
                && b.code_language == block.code_language
                && b.code_kind == block.code_kind
                && b.quote_depth == block.quote_depth
                && b.list_level() == block.list_level()
        }) || !paragraph.is_some_and(|b| {
            !b.style.is_code_block()
                && b.quote_depth == block.quote_depth
                && b.list_level() == block.list_level()
                && b.list_item_owner() == retained.and_then(|retained| retained.list_item_owner())
                && b.containers
                    .iter()
                    .all(|member| member.container.kind != super::super::ContainerKind::CodeBlock)
        }) {
            return Err(DocumentError::VerificationFailed.into());
        }
        self.prepared_text_point(&prepared, cursor)?;
        Ok(prepared)
    }

    /// Replace the formatted `tail` with one paragraph break through the
    /// explicit structural `patches`.
    pub(super) fn prepare_exit_split(
        &self,
        tail: Range<usize>,
        patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if !(tail.len() == 1
            && self
                .projection()
                .text_tree()
                .byte_chunk_at(tail.start)
                .first()
                == Some(&b'\n'))
        {
            return self.prepare_text_edits_with_patch_policy(
                vec![TextEdit::new(tail, "\n")],
                Some(patches),
                true,
            );
        }
        // A single internal break becomes a paragraph boundary. Its flat
        // text stays the same while its hard-line ownership changes. Verify
        // this structural intention explicitly, retaining an identity caret map.
        let mut prepared = self.prepare_reprojected_source_patches(patches)?;
        let PreparedPublication::State(candidate) = &prepared.publication else {
            return Err(DocumentError::VerificationFailed.into());
        };
        let old = self.projection().text_tree();
        let new = candidate.projection.text_tree();
        if let Some((before, after)) = old.changed_extent(new) {
            if old
                .slice(before)
                .map_err(DocumentError::FormattedTextStorage)?
                != new
                    .slice(after)
                    .map_err(DocumentError::FormattedTextStorage)?
            {
                return Err(DocumentError::VerificationFailed.into());
            }
        }
        prepared.text_position_map = PositionMap::for_text_snapshots(
            self.id(),
            self.revision(),
            candidate.revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        prepared.summary.formatted_splices.clear();
        Ok(prepared)
    }
}
