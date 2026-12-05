//! Supporting fence conversion for edits an indented block cannot represent,
//! such as an empty body or an authored blank first/last code line.
use super::*;

impl Document {
    pub(super) fn prepare_with_fenced_indented_code(
        &self,
        blocks: &[super::super::Block],
        operation: impl FnOnce(&Document) -> Result<PreparedModelTransaction, ModelTransactionError>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let mut patches = Vec::new();
        for block in blocks {
            let Some(code) = super::super::markdown_indented_code::source_block(self, block)?
            else {
                continue;
            };
            let body = self
                .projection()
                .text_tree()
                .slice(block.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let bytes = self
                .state()
                .source
                .bytes_in(code.source.start..code.lines[0].content_start)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let prefix = self
                .encoding()
                .decode_region(&bytes, code.source.start)?
                .text;
            let quote = super::super::markdown_quotes::prefix(&prefix);
            let marker =
                super::super::markdown_blocks::marker_prefix_length(&prefix[quote..]).unwrap_or(0);
            // Keep list/quote ownership while replacing only code indentation.
            let rest = format!("{}{}", &prefix[..quote], " ".repeat(code.container_indent));
            let first = if marker > 0 {
                prefix[..quote + marker].to_owned()
            } else {
                rest.clone()
            };
            let fence = "`".repeat(
                body.split(|c| c != '`')
                    .map(str::len)
                    .max()
                    .unwrap_or(0)
                    .max(2)
                    + 1,
            );
            let ending = self.file_format().spelling();
            let syntax = format!(
                "{first}{fence}{ending}{rest}{}{ending}{rest}{fence}",
                body.replace('\n', &format!("{ending}{rest}"))
            );
            patches.push(SourcePatch::primary(
                code.source,
                self.encoding().encode_fragment(&syntax)?,
            ));
        }
        self.prepare_markdown_supporting_patches(patches, operation)
    }

    /// Rewrite the closed, unlabelled fence at `start` back to indented code
    /// once nothing needs it: its body starts and ends with text. This undoes
    /// a supporting fence an edit added for a blank first or last row. It
    /// declines when the indented spelling would display differently.
    pub(crate) fn prepare_indented_code_restoration(
        &self,
        start: usize,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if self.format() != Format::Markdown {
            return Ok(None);
        }
        let Some(block) = super::super::edit_boundary::paragraph_at(self, start)? else { return Ok(None) };
        if block.range.start != start || !block.style.is_code_block() || block.is_front_matter()
            || block.markdown_html || block.code_language.as_deref().is_some_and(|language| !language.is_empty()) {
            return Ok(None);
        }
        let Some(fence) = super::super::markdown_code::fenced_source(self, &block)? else { return Ok(None) };
        let Some(end) = fence.closing_content_end else { return Ok(None) };
        let body = self.projection().text_tree().slice(block.range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let blank = |line: &str| line.trim_matches([' ', '\t']).is_empty();
        if body.split('\n').next().is_none_or(blank) || body.split('\n').next_back().is_none_or(blank) {
            return Ok(None);
        }
        let bytes = self.state().source.bytes_in(fence.opening.start..fence.opening_marker)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let opening_prefix = self.encoding().decode_region(&bytes, fence.opening.start)?.text;
        let ending = self.file_format().spelling();
        let mut syntax = String::new();
        for (index, line) in body.split('\n').enumerate() {
            if index > 0 {
                syntax.push_str(ending);
            }
            let prefix = if index == 0 { opening_prefix.as_str() } else { fence.body_prefix.as_str() };
            if line.is_empty() {
                syntax.push_str(prefix.trim_end_matches([' ', '\t']));
            } else {
                syntax.push_str(prefix);
                syntax.push_str("    ");
                syntax.push_str(line);
            }
        }
        let patches = vec![SourcePatch::primary(fence.opening.start..end, self.encoding().encode_fragment(&syntax)?)];
        // The rewrite is optional cleanup: a candidate that fails to reproject
        // the same code block simply keeps the fence.
        let Ok(mut prepared) = self.prepare_reprojected_source_patches(patches) else { return Ok(None) };
        let PreparedPublication::State(candidate) = &prepared.publication else { return Ok(None) };
        let old = self.projection().text_tree();
        let new = candidate.projection.text_tree();
        if let Some((before, after)) = old.changed_extent(new) {
            if old.slice(before).map_err(DocumentError::FormattedTextStorage)?
                != new.slice(after).map_err(DocumentError::FormattedTextStorage)? {
                return Ok(None);
            }
        }
        let same = candidate.projection.blocks_for_region(&block.range).iter().any(|restored|
            restored.range == block.range && restored.style == block.style && restored.kind == block.kind
                && restored.quote_depth == block.quote_depth && restored.list_level() == block.list_level()
                && restored.code_language == block.code_language);
        if !same {
            return Ok(None);
        }
        prepared.text_position_map = PositionMap::for_text_snapshots(
            self.id(), self.revision(), candidate.revision,
            self.projection(), &candidate.projection, Vec::new(),
        )?;
        prepared.summary.formatted_splices.clear();
        Ok(Some(prepared))
    }

    pub(super) fn prepare_indented_code_text_edits(
        &self,
        edits: &[TextEdit],
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        let blocks = self.indented_code_requiring_fences(edits)?;
        if blocks.is_empty() {
            return Ok(None);
        }
        self.prepare_with_fenced_indented_code(&blocks, |doc| {
            doc.prepare_text_edits(edits.to_vec())
        })
        .map(Some)
    }

    pub(super) fn indented_code_requiring_fences(
        &self,
        edits: &[TextEdit],
    ) -> Result<Vec<super::super::Block>, ModelTransactionError> {
        if self.format() != Format::Markdown {
            return Ok(Vec::new());
        }
        let mut blocks = Vec::new();
        for edit in edits {
            for block in self.projection().blocks_for_region(&edit.range) {
                if !block.style.is_code_block()
                    || blocks
                        .iter()
                        .any(|old: &super::super::Block| old.id == block.id)
                {
                    continue;
                }
                let contained =
                    block.range.start <= edit.range.start && edit.range.end <= block.range.end;
                let body = self
                    .projection()
                    .text_tree()
                    .slice(block.range.clone())
                    .map_err(DocumentError::FormattedTextStorage)?;
                let mut after = body.clone();
                if contained {
                    after.replace_range(
                        edit.range.start - block.range.start..edit.range.end - block.range.start,
                        &edit.replacement,
                    );
                }
                let needs_fence = !contained
                    || after.is_empty()
                    || after
                        .split('\n')
                        .next()
                        .unwrap()
                        .trim_matches([' ', '\t'])
                        .is_empty()
                    || after
                        .split('\n')
                        .next_back()
                        .unwrap()
                        .trim_matches([' ', '\t'])
                        .is_empty();
                if let Some(code) =
                    super::super::markdown_indented_code::source_block(self, &block)?
                {
                    let leading = |text: &str| text.bytes()
                        .take_while(|byte| matches!(byte, b' ' | b'\t')).count();
                    let changes_container = contained
                        && block.kind == super::super::BlockKind::Paragraph
                        && block.range.start > 0
                        && body[..leading(&body)] != after[..leading(&after)]
                        && self.indented_code_can_enter_previous_item(&block, &code, &after)?;
                    if needs_fence || changes_container || code.lines.iter().any(|line| line.padding > 0) {
                        blocks.push(block);
                    }
                }
            }
        }
        Ok(blocks)
    }

    /// Increasing the first code row's indentation can pull an outside code
    /// block into the preceding list item. A fence retains both literal body
    /// whitespace and the existing container boundary in that case.
    fn indented_code_can_enter_previous_item(
        &self,
        block: &super::super::Block,
        code: &super::super::markdown_indented_code::CodeBlock,
        after: &str,
    ) -> Result<bool, DocumentError> {
        let Some(previous) = self.projection()
            .blocks_for_region(&(block.range.start - 1..block.range.start))
            .into_iter().filter(|previous| previous.range.end < block.range.start)
            .max_by_key(|previous| previous.range.start)
            .filter(|previous| previous.quote_depth == block.quote_depth
                && matches!(previous.kind, super::super::BlockKind::ListItem { .. }))
        else { return Ok(false); };
        let at = super::super::source_edit::insertion_point(self.projection(), previous.range.start, None)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let row = self.state().source_hard_lines.line_at_offset(at)
            .and_then(|index| self.state().source_hard_lines.get(index))
            .ok_or(DocumentError::AmbiguousProjection)?;
        if at - row.start > 1024 { return Ok(false); }
        let bytes = self.state().source.bytes_in(row.start..at)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let prefix = self.encoding().decode_region(&bytes, row.start)?.text;
        let prefix = &prefix[super::super::markdown_quotes::prefix(&prefix)..];
        let Some((_, content_indent)) = super::super::markdown_blocks::marker_prefix_geometry(prefix)
        else { return Ok(false); };
        if code.lines[0].content_start - code.source.start > 1024 { return Ok(false); }
        let bytes = self.state().source.bytes_in(code.source.start..code.lines[0].content_start)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let prefix = self.encoding().decode_region(&bytes, code.source.start)?.text;
        let prefix = &prefix[super::super::markdown_quotes::prefix(&prefix)..];
        let columns = prefix.bytes().chain(after.bytes())
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .fold(0, |column, byte| column + if byte == b'\t' { 4 - column % 4 } else { 1 });
        Ok(columns >= content_indent)
    }
}
