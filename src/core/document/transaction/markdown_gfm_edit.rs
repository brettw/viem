//! Local supporting syntax for structural edits of alternate Markdown spellings.
use super::replacement::PatchComposition;
use super::*;
impl Document {
    pub(super) fn markdown_empty_heading_insertion_patches(
        &self,
        edit: &TextEdit,
    ) -> Result<Option<Vec<SourcePatch>>, DocumentError> {
        if self.format() != Format::Markdown
            || !edit.range.is_empty()
            || edit.replacement.is_empty()
            || edit.replacement.contains('\n')
            || !self
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| {
                    block.range == edit.range
                        && (matches!(block.kind, super::super::BlockKind::Heading(_))
                            || matches!(block.kind, super::super::BlockKind::ListItem { .. })
                                && block.style.is_heading())
                })
        {
            return Ok(None);
        }
        let at =
            super::super::source_edit::insertion_point(self.projection(), edit.range.start, None)
                .ok_or(DocumentError::AmbiguousProjection)?;
        let line = self
            .state()
            .source_hard_lines
            .line_at_offset(at)
            .and_then(|index| self.state().source_hard_lines.get(index))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let prefix_bytes = self
            .state()
            .source
            .bytes_in(line.start..at)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let prefix = self
            .encoding()
            .decode_region(&prefix_bytes, line.start)?
            .text;
        let hash = self.encoding().encode_fragment("#")?;
        let closing_hash = self
            .state()
            .source
            .bytes_in(at..(at + hash.len()).min(line.end))
            .is_some_and(|bytes| bytes == hash);
        let mut syntax = self.escape_markdown_source_text(at, &edit.replacement)?;
        if prefix.ends_with('#') {
            syntax.insert(0, ' ');
        }
        // The same authored space can delimit both empty body and closing
        // sequence. New text needs its own separation from the closing hashes.
        if closing_hash {
            syntax.push(' ');
        }
        if syntax == edit.replacement {
            return Ok(None);
        }
        Ok(Some(vec![SourcePatch::primary(
            at..at,
            self.encoding().encode_fragment(&syntax)?,
        )]))
    }

    pub(super) fn markdown_rule_text_patches(
        &self,
        edit: &TextEdit,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        if self.format() != Format::Markdown
            || !edit.range.is_empty()
            || !self
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| block.thematic_break && block.range == edit.range)
        {
            return Ok(None);
        }
        // HTML rules retain their entire tag as an empty formatted contributor;
        // Markdown rules retain only a caret seed. Their projected block owner
        // also records whether replacement prose needs literal HTML spelling.
        if let Some(source) = self
            .projection()
            .provenance_touching(&edit.range)
            .into_iter()
            .find(|span| span.formatted == edit.range && !span.source.is_empty())
            .map(|span| span.source)
        {
            let html_block = self
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| {
                    block.thematic_break && block.markdown_html && block.range == edit.range
                });
            let mut replacement = String::new();
            if html_block {
                for text in edit.replacement.split('\n') {
                    replacement.push_str("<p>");
                    replacement.push_str(&super::markdown_html_edit::literal_html(
                        text,
                        self.encoding(),
                    ));
                    replacement.push_str("</p>");
                }
            } else {
                let ending = self.file_format().spelling();
                if edit.range.start > 0 {
                    replacement.push_str(ending);
                    replacement.push_str(ending);
                }
                for (index, text) in edit.replacement.split('\n').enumerate() {
                    if index > 0 {
                        replacement.push_str(ending);
                        replacement.push_str(ending);
                    }
                    replacement.push_str(&self.escape_markdown_source_text(source.start, text)?);
                }
                if edit.range.end < self.text_len() {
                    replacement.push_str(ending);
                    replacement.push_str(ending);
                }
            }
            return Ok(Some(vec![SourcePatch::primary(
                source,
                self.encoding().encode_fragment(&replacement)?,
            )]));
        }
        let at = self
            .projection()
            .source_insertion_point(edit.range.start, true)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let index = self
            .state()
            .source_hard_lines
            .line_at_offset(at)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let line = self
            .state()
            .source_hard_lines
            .get(index)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let bytes = self
            .state()
            .source
            .bytes_in(line.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let decoded = self.encoding().decode_region(&bytes, line.start)?;
        let normalized = normalize(&decoded, self.file_format());
        let raw = normalized.text.trim_end_matches('\n');
        let quote = super::super::markdown_quotes::prefix(raw);
        let list = super::super::markdown_blocks::marker_prefix_length(&raw[quote..]).unwrap_or(0);
        let prefix = &raw[..quote + list];
        let blank = |index| -> Result<bool, ModelTransactionError> {
            let Some(row) = self.state().source_hard_lines.get(index) else {
                return Ok(true);
            };
            let bytes = self
                .state()
                .source
                .bytes_in(row.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
            let text = self.encoding().decode_region(&bytes, row.start)?.text;
            Ok(text[super::super::markdown_quotes::prefix(&text)..]
                .trim()
                .is_empty())
        };
        let ending = self.file_format().spelling();
        let mut syntax = String::new();
        if index > 0 && !blank(index - 1)? {
            syntax.push_str(&raw[..quote]);
            syntax.push_str(ending);
        }
        syntax.push_str(prefix);
        for (index, text) in edit.replacement.split('\n').enumerate() {
            if index > 0 {
                syntax.push_str(ending);
                syntax.push_str(&raw[..quote]);
                syntax.push_str(ending);
                syntax.push_str(&raw[..quote]);
            }
            let mut body = self.escape_markdown_source_text(
                line.start + self.encoding().encode_fragment(prefix)?.len(),
                text,
            )?;
            let end = body.trim_end_matches([' ', '\t']).len();
            let trailing = body[end..]
                .bytes()
                .map(|byte| if byte == b' ' { "&#32;" } else { "&#9;" })
                .collect::<String>();
            body.truncate(end);
            body.push_str(&trailing);
            syntax.push_str(&body);
        }
        if !blank(index + 1)? {
            syntax.push_str(ending);
            syntax.push_str(&raw[..quote]);
        }
        let source_end = normalized
            .endings
            .first()
            .map_or(line.end, |ending| ending.source.start);
        Ok(Some(vec![SourcePatch::primary(
            line.start..source_end,
            self.encoding().encode_fragment(&syntax)?,
        )]))
    }

    pub(super) fn prepare_markdown_supporting_patches(
        &self,
        patches: Vec<SourcePatch>,
        operation: impl FnOnce(&Document) -> Result<PreparedModelTransaction, ModelTransactionError>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let mut scratch = self.scratch_document();
        let mut composition = PatchComposition::new(self.source_byte_len());
        let conversion = scratch.prepare_text_edits_with_patches(Vec::new(), Some(patches))?;
        for patch in conversion.summary.source_patches.iter().rev() {
            composition.splice(patch.range(), patch.replacement());
        }
        scratch.commit_model_transaction(conversion)?;
        if !scratch.projection().same_text(self.projection()) {
            return Err(DocumentError::VerificationFailed.into());
        }
        let prepared = operation(&scratch)?;
        let edits = prepared
            .summary
            .formatted_splices()
            .iter()
            .map(|splice| {
                let range = splice.old_range();
                let new = prepared
                    .text_position_map()
                    .map_text_point(
                        scratch.text_point(range.start)?,
                        Association::BeforeInsertion,
                        BoundaryAffinity::Downstream,
                        DeletionRecovery::PreferFollowingThenPreceding,
                    )?
                    .value()
                    .ok_or(DocumentError::AmbiguousProjection)?
                    .offset();
                let PreparedPublication::State(candidate) = &prepared.publication else {
                    return Err(DocumentError::VerificationFailed.into());
                };
                Ok(TextEdit::new(
                    range,
                    candidate
                        .projection
                        .text_tree()
                        .slice(new..new + splice.inserted_len())
                        .map_err(DocumentError::FormattedTextStorage)?,
                ))
            })
            .collect::<Result<Vec<_>, ModelTransactionError>>()?;
        for patch in prepared.summary.source_patches.iter().rev() {
            composition.splice(patch.range(), patch.replacement());
        }
        let caret = prepared.insertion_caret;
        scratch.commit_model_transaction(prepared)?;
        let mut result =
            self.prepare_text_edits_with_patches(edits, Some(composition.source_patches()))?;
        result.insertion_caret = caret;
        Ok(result)
    }

    pub(super) fn markdown_structural_support(
        &self,
        edits: &[TextEdit],
        selected_rows: Option<&Range<usize>>,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        if self.format() != Format::Markdown {
            return Ok(Vec::new());
        }
        let mut patches = self.markdown_autolink_support(edits)?;
        patches.extend(self.unclosed_comment_boundary_support(edits)?);
        patches.extend(markdown_block_styles::carriage_return_row_support(
            self, edits,
        )?);
        let mut seen = std::collections::BTreeSet::new();
        // Bounded reads: the flat document text would be materialized and
        // then retained by this state for as long as history keeps it.
        let text = self.projection().text_tree();
        for edit in edits {
            // A selection can enclose whole grids with both endpoints in
            // prose, bypassing the cell-specific translation of either edge.
            if !edit.range.is_empty() {
                let tables = self.projection().tables();
                self.require_editable_tables(
                    tables.partition_point_end(edit.range.start)
                        ..tables.partition_point_start(edit.range.end),
                )?;
            }
            if !edit.replacement.contains('\n')
                && !text
                    .slice(edit.range.clone())
                    .map_err(DocumentError::FormattedTextStorage)?
                    .contains('\n')
                && !self
                    .projection()
                    .blocks_for_region(&edit.range)
                    .iter()
                    .any(|block| {
                        matches!(block.kind, super::super::BlockKind::Heading(_))
                            && !block.range.is_empty()
                            && edit.range.start <= block.range.start
                            && block.range.end <= edit.range.end
                    })
            {
                continue;
            }
            let range =
                edit.range.start.saturating_sub(2)..(edit.range.end + 1).min(text.byte_len());
            for block in self.projection().blocks_for_region(&range) {
                // Whole-row removal retires selected owners. Unlike a join,
                // it must not normalize a surviving rule or Setext heading
                // merely because that owner touches the selected boundary.
                if selected_rows.is_some_and(|rows| {
                    !(if block.range.is_empty() {
                        rows.contains(&block.range.start) || *rows == block.range
                    } else {
                        rows.start < block.range.end && block.range.start < rows.end
                    })
                }) {
                    continue;
                }
                if !seen.insert(block.id) {
                    continue;
                }
                if block.thematic_break {
                    // A rule keeps its own row when an insertion beside it,
                    // such as a paragraph break opened after it, adds rows.
                    if block.range == edit.range || edit.range.is_empty() {
                        continue;
                    }
                    if let Some(support) =
                        self.markdown_rule_text_patches(&TextEdit::new(block.range.clone(), ""))?
                    {
                        patches.extend(support);
                    }
                    continue;
                }
                let super::super::BlockKind::Heading(level) = block.kind else {
                    continue;
                };
                let Some(source) = self.projection().source_range(block.range.clone()) else {
                    continue;
                };
                let Some(line) = self.state().source_hard_lines.line_at_offset(source.end) else {
                    continue;
                };
                let Some(underline) = self.state().source_hard_lines.get(line + 1) else {
                    continue;
                };
                let bytes = self
                    .state()
                    .source
                    .bytes_in(underline.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let decoded = self.encoding().decode_region(&bytes, underline.start)?;
                let normalized = normalize(&decoded, self.file_format());
                let text = normalized.text.trim_end_matches('\n');
                let body = text.trim();
                if body.is_empty()
                    || !body
                        .bytes()
                        .all(|b| b == if level == 1 { b'=' } else { b'-' })
                {
                    continue;
                }
                patches.extend(markdown_block_styles::support_patches(
                    self,
                    &block.range,
                    true,
                    false,
                )?);
                let end = normalized
                    .endings
                    .first()
                    .map_or(underline.end, |ending| ending.source.start);
                patches.push(SourcePatch::primary(
                    source.start..source.start,
                    self.encoding()
                        .encode_fragment(&format!("{} ", "#".repeat(level as usize)))?,
                ));
                // A native ATX boundary uses the same paired separator spelling
                // as other editable paragraphs, including when Setext needed only one.
                let following = self
                    .state()
                    .source_hard_lines
                    .get(line + 2)
                    .and_then(|range| {
                        self.state()
                            .source
                            .bytes_in(range.clone())
                            .map(|bytes| (range, bytes))
                    });
                let pad = if let Some((range, bytes)) = following {
                    !self
                        .encoding()
                        .decode_region(&bytes, range.start)?
                        .text
                        .trim()
                        .is_empty()
                } else {
                    false
                };
                patches.push(SourcePatch::primary(
                    source.end..end,
                    if pad {
                        self.encoding()
                            .encode_fragment(self.file_format().spelling())?
                    } else {
                        Vec::new()
                    },
                ));
            }
        }
        Ok(patches)
    }
    pub(super) fn repair_markdown_authored_spaces(
        &self,
        edits: &[TextEdit],
        patches: &mut Vec<SourcePatch>,
    ) -> Result<(), ModelTransactionError> {
        let mut targets = Vec::new();
        for edit in edits {
            let count = edit
                .replacement
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            if count == 0 {
                continue;
            }
            if let Some(block) = self
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .find(|block| {
                    (matches!(block.kind, super::super::BlockKind::Heading(_))
                        || matches!(block.kind, super::super::BlockKind::ListItem { .. })
                            && block.style.is_heading())
                        && block.range.start == edit.range.start
                })
            {
                if let Some(at) = self
                    .projection()
                    .source_insertion_point(block.range.start, true)
                {
                    if let Some(row) = self
                        .state()
                        .source_hard_lines
                        .line_at_offset(at)
                        .and_then(|i| self.state().source_hard_lines.get(i))
                    {
                        targets.push((row.start, count));
                    }
                }
            }
        }
        if targets.is_empty() {
            return Ok(());
        }
        let mut ordered = patches.clone();
        validate_source_patches(&mut ordered)?;
        let candidate = apply_source_patches(&self.state().source, &ordered)?;
        let mut support = Vec::new();
        for (at, count) in targets {
            let at = rebase_source_boundary(at, &ordered, Association::BeforeInsertion)?;
            let bytes = candidate
                .bytes_in(at..(at + 1024).min(candidate.len()))
                .ok_or(DocumentError::AmbiguousProjection)?;
            let decoded = self.encoding().decode_region(&bytes, at)?;
            let text = &decoded.text;
            let mut body = 0;
            loop {
                body += super::super::markdown_quotes::prefix(&text[body..]);
                let Some(marker) =
                    super::super::markdown_blocks::marker_prefix_length(&text[body..])
                else {
                    break;
                };
                body += marker;
            }
            let indent = text[body..].bytes().take_while(|b| *b == b' ').count();
            let hashes = text[body + indent..]
                .bytes()
                .take_while(|b| *b == b'#')
                .count();
            let heading = (1..=6).contains(&hashes);
            let prefix = if heading {
                body + indent + hashes
            } else {
                body
            };
            let spaces = text[prefix..]
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            let required = usize::from(heading);
            if spaces <= required {
                continue;
            }
            let count = count.min(spaces - required);
            let start = at
                + self
                    .encoding()
                    .encode_fragment(&text[..prefix + spaces - count])?
                    .len();
            let end = at
                + self
                    .encoding()
                    .encode_fragment(&text[..prefix + spaces])?
                    .len();
            support.push((
                start..end,
                self.encoding().encode_fragment(
                    &text[prefix + spaces - count..prefix + spaces]
                        .bytes()
                        .map(|b| if b == b' ' { "&#32;" } else { "&#9;" })
                        .collect::<String>(),
                )?,
            ));
        }
        let mut composition = PatchComposition::new(self.source_byte_len());
        for patch in ordered.iter().rev() {
            composition.splice(patch.range.clone(), &patch.replacement);
        }
        support.sort_by_key(|(range, _)| range.start);
        for (range, bytes) in support.into_iter().rev() {
            composition.splice(range, &bytes);
        }
        *patches = composition
            .patches()
            .into_iter()
            .map(|(range, bytes)| SourcePatch::primary(range, bytes))
            .collect();
        Ok(())
    }

    pub(super) fn repair_markdown_reference_spaces(
        &self,
        edits: &[TextEdit],
        patches: &mut Vec<SourcePatch>,
    ) -> Result<(), ModelTransactionError> {
        let mut references = Vec::new();
        let mut definitions = Vec::new();
        for edit in edits {
            // Joining at the end of a definition can make newly authored
            // whitespace part of its literal spelling as well.
            let region = edit.range.start.saturating_sub(1)
                ..self
                    .next_grapheme_boundary(edit.range.end)
                    .unwrap_or(edit.range.end);
            for span in self.projection().style_spans_for_region(&region) {
                if span.application != StyleApplication::Automatic("Markdown reference".into()) {
                    continue;
                }
                if self
                    .projection()
                    .inline_references_for_region(&span.range)
                    .iter()
                    .any(|r| r.range == span.range)
                {
                    continue;
                }
                if let Some(source) = self.projection().source_range(span.range.clone()) {
                    if self.text()[span.range.clone()]
                        .trim_start()
                        .starts_with('[')
                        && self.text()[span.range].contains("]:")
                    {
                        definitions.push(source.clone());
                    }
                    references.push(source);
                }
            }
        }
        let entity = self.encoding().encode_fragment("&#32;")?;
        let space = self.encoding().encode_fragment(" ")?;
        let mut targets = Vec::new();
        for (index, patch) in patches.iter().enumerate() {
            if !references
                .iter()
                .any(|range| range.start <= patch.range.start && patch.range.start <= range.end)
            {
                continue;
            }
            let authored = self
                .encoding()
                .decode_region(&patch.replacement, patch.range.start)?
                .text;
            let literal = if patch.replacement == entity {
                " ".to_owned()
            } else {
                authored
            };
            if !literal.is_empty() && literal.chars().all(|ch| matches!(ch, ' ' | '\t')) {
                let protected = self.encoding().encode_fragment(
                    &literal
                        .chars()
                        .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                        .collect::<String>(),
                )?;
                targets.push((index, literal, protected));
            }
        }
        if targets.is_empty() {
            return Ok(());
        }
        let mut ordered = patches.clone();
        validate_source_patches(&mut ordered)?;
        let candidate = apply_source_patches(&self.state().source, &ordered)?;
        let input = normalize(
            &self.encoding().decode(&candidate.bytes())?,
            self.file_format(),
        );
        let projected = super::super::projection::project(
            &input,
            Format::Markdown,
            self.revision(),
            0,
            candidate.len(),
        );
        let mapper = super::super::rich_text::Builder::new(&input, self.revision());
        let (_, candidate_definitions) = super::super::markdown_syntax::definitions(
            &input.text,
            super::super::markdown_syntax::ParseContext::Document,
        );
        let candidate_definitions = candidate_definitions
            .into_iter()
            .map(|range| mapper.source_range(range))
            .collect::<Vec<_>>();
        let mut protect = Vec::new();
        let mut retired = Vec::new();
        for (index, literal_text, protected) in targets {
            let patch = &patches[index];
            let start =
                rebase_source_boundary(patch.range.start, &ordered, Association::BeforeInsertion)?;
            let range = start..start + patch.replacement.len();
            if patch.replacement == entity {
                // Definition text is deliberately literal. An entity is
                // needed only after its edited definition has become prose.
                let literal = candidate_definitions.iter().any(|definition| {
                    definition.start <= range.start && range.end <= definition.end
                });
                if !literal {
                    continue;
                }
                if definitions.iter().any(|definition| {
                    definition.start <= patch.range.start && patch.range.end <= definition.end
                }) {
                    patches[index].replacement = space.clone();
                    continue;
                }
            } else if projected
                .provenance_contained_in_source(&range)
                .iter()
                .any(|span| {
                    span.source.start <= range.start
                        && range.end <= span.source.end
                        && projected
                            .text_tree()
                            .slice(span.formatted.clone())
                            .as_deref()
                            == Ok(literal_text.as_str())
                })
            {
                continue;
            }
            protect.push((index, protected));
            // A trailing replacement can leave a valid shortened definition
            // whose trailing space is trivia. Retire that one definition so
            // the protected space has ordinary prose entity semantics.
            for definition in &definitions {
                let at = rebase_source_boundary(
                    definition.start,
                    &ordered,
                    Association::BeforeInsertion,
                )?;
                if candidate_definitions
                    .iter()
                    .any(|candidate| candidate.start <= at && at < candidate.end)
                    && !ordered.iter().any(|patch| {
                        patch.range.start <= definition.start && definition.start < patch.range.end
                    })
                {
                    retired.push(definition.start);
                }
            }
        }
        for (index, replacement) in protect {
            patches[index].replacement = replacement;
        }
        retired.sort_unstable();
        retired.dedup();
        for at in retired {
            patches.push(SourcePatch::primary(
                at..at,
                self.encoding().encode_fragment("\\")?,
            ));
        }
        Ok(())
    }
}
