use super::*;

/// Protect block syntax at the start of every line after the first in a
/// multiline formatted insertion. The first line's context comes from its
/// source prefix in `escape_markdown_source_text`.
/// How a removed code span's shown text is spelled as prose.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeRemovalSpelling {
    /// Escapes the local simplifier cannot prove unnecessary.
    Simplified,
    /// As `Simplified`, with every bracket escaped: a definition outside the
    /// simplifier's paragraph can resolve a label.
    SimplifiedBrackets,
    /// Every Markdown punctuation character escaped.
    Escaped,
}

impl Document {
    pub(super) fn prepare_persisted_style_intent(
        &self,
        intent: PersistedStyleIntent,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.require_modifiable()?;
        if matches!(&intent, PersistedStyleIntent::AssignCharacterStyle { style, .. } if style.is_internal_in(crate::document::StyleNamespace::Character))
            || matches!(&intent, PersistedStyleIntent::AssignBlockStyle { style, .. } if style.is_internal_in(crate::document::StyleNamespace::Block))
        {
            return Err(DocumentError::UnsupportedFormatting.into());
        }

        if self.format().is_markdown() {
            if let PersistedStyleIntent::AssignCharacterStyle { range, style } = &intent {
                if style.is_comment() {
                    self.validate_style_text_range(*range)?;
                    return self
                        .prepare_comment_choice(range.start().offset()..range.end().offset());
                }
                if style.0 == "Code" || style.0.is_empty() {
                    self.validate_style_text_range(*range)?;
                    return self.prepare_markdown_named_character(
                        range.start().offset()..range.end().offset(),
                        style,
                    );
                }
            }
            if let PersistedStyleIntent::AssignBlockStyle { range, style } = &intent {
                self.validate_style_text_range(*range)?;
                return self.prepare_markdown_paragraph_style(
                    range.start().offset()..range.end().offset(),
                    style.clone(),
                );
            }
        }
        let range = match intent {
            PersistedStyleIntent::AssignBlockStyle { range, .. }
            | PersistedStyleIntent::AssignCharacterStyle { range, .. } => range,
        };
        self.validate_style_text_range(range)?;
        Err(ModelTransactionError::Style(
            StyleTransactionError::Unsupported {
                format: self.format(),
                reason: if self.format() == Format::PlainText {
                    UnsupportedEditReason::PlainTextHasNoRichStyleStorage
                } else {
                    UnsupportedEditReason::FormatHasNoNamedStyleStorage
                },
            },
        ))
    }

    pub(in crate::document) fn validate_style_text_range(
        &self,
        range: TextRange,
    ) -> Result<(), ModelTransactionError> {
        for point in [range.start(), range.end()] {
            if point.document() != self.id {
                return Err(PositionError::WrongDocument {
                    expected: self.id,
                    actual: point.document(),
                }
                .into());
            }
            if point.revision() != self.revision() {
                return Err(PositionError::WrongSnapshot {
                    expected: self.revision(),
                    actual: point.revision(),
                }
                .into());
            }
            self.text_point(point.offset())?;
        }
        Ok(())
    }

    pub(super) fn prepare_configuration_style_intent(
        &self,
        intent: ConfigurationStyleIntent,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let after_revision = Revision(self.next_revision);
        let style_sheet_revision = after_revision
            .0
            .checked_add(1)
            .map(StyleSheetRevision)
            .ok_or(StyleError::StyleSheetRevisionExhausted)?;
        let before_sheet = self.projection().style_sheet();
        let before_assignment = self.projection().document_style();
        let mut style_sheet = before_sheet.clone();
        let mut document_style = before_assignment.clone();
        let mut configured_projection = self.projection().clone();

        let changed = match &intent {
            ConfigurationStyleIntent::EditDefinition(edit) => {
                let has_assignment = if edit.is_block() {
                    self.projection()
                        .has_block_style_assignment(edit.style_id())
                } else {
                    self.projection()
                        .has_character_style_assignment(edit.style_id())
                };
                let deleting = matches!(
                    edit,
                    StyleDefinitionEdit::DeleteBlock(_) | StyleDefinitionEdit::DeleteCharacter(_)
                );
                if deleting {
                    style_sheet
                        .rebase_definition_references_for_delete(edit, style_sheet_revision)?;
                    configured_projection.reassign_deleted_style(edit.style_id(), edit.is_block());
                    if document_style.style == *edit.style_id() {
                        document_style.style = style_sheet.base_paragraph.clone();
                    }
                }
                style_sheet.apply_configuration_edit(
                    edit,
                    style_sheet_revision,
                    has_assignment && !deleting,
                )?
            }
            ConfigurationStyleIntent::AssignDocumentStyle(style) => {
                if document_style.style == *style {
                    false
                } else {
                    document_style.style.clone_from(style);
                    style_sheet.set_configuration_revision(style_sheet_revision);
                    true
                }
            }
            ConfigurationStyleIntent::SetDocumentCanvas(properties) => {
                let before = document_style.direct_canvas.clone();
                document_style.direct_canvas.merge_declarations(properties);
                let changed = before != document_style.direct_canvas;
                if changed {
                    style_sheet.set_configuration_revision(style_sheet_revision);
                }
                changed
            }
            ConfigurationStyleIntent::ClearDocumentCanvas(properties) => {
                let before = document_style.direct_canvas.clone();
                clear_block_properties(
                    &mut document_style.direct_canvas,
                    properties,
                    StylePropertyTarget::DocumentCanvas,
                )?;
                let changed = before != document_style.direct_canvas;
                if changed {
                    style_sheet.set_configuration_revision(style_sheet_revision);
                }
                changed
            }
            ConfigurationStyleIntent::SetDocumentDefaultCharacter(properties) => {
                let before = document_style.direct_default_character.clone();
                merge_character_properties(
                    &mut document_style.direct_default_character,
                    properties,
                );
                let changed = before != document_style.direct_default_character;
                if changed {
                    style_sheet.set_configuration_revision(style_sheet_revision);
                }
                changed
            }
            ConfigurationStyleIntent::ClearDocumentDefaultCharacter(properties) => {
                let before = document_style.direct_default_character.clone();
                clear_character_properties(
                    &mut document_style.direct_default_character,
                    properties,
                    StylePropertyTarget::Character,
                )?;
                let changed = before != document_style.direct_default_character;
                if changed {
                    style_sheet.set_configuration_revision(style_sheet_revision);
                }
                changed
            }
        };
        if !changed {
            return Ok(self.no_op_prepared());
        }

        validate_projection_style_configuration(
            &configured_projection,
            &style_sheet,
            &document_style,
        )?;
        let style_change = configuration_style_change_summary(
            self.projection(),
            before_sheet,
            &style_sheet,
            before_assignment,
            &document_style,
            &intent,
        )?;

        let mut candidate = self.state().clone();
        candidate.revision = after_revision;
        candidate.projection = configured_projection;
        candidate.projection.install_configuration_styles(
            after_revision,
            style_sheet,
            document_style,
        );
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::ConfigurationStyle,
                source_patches: Vec::new(),
                formatted_splices: Vec::new(),
                projection_work: ProjectionWorkStatistics::none(),
                style_change: Some(style_change),
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            self.next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }

    pub(super) fn prepare_markdown_paragraph_style(
        &self,
        range: Range<usize>,
        style: StyleId,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        if !self.can_set_paragraph_style(range.clone(), &style) {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        if self.format().is_markdown() {
            if let Some(prepared) = self.prepare_exclusive_structural_style(
                range.clone(),
                structural_style::Assignment::Paragraph(style.clone()),
            )? {
                return Ok(prepared);
            }
        }
        self.prepare_markdown_paragraph_style_raw(range, style)
    }

    /// Resolve and decode the source hard line backing one projected hard line.
    ///
    /// Markdown's projection hides syntax, so a projected line maps through an
    /// insertion point rather than by index; every other format keeps them in
    /// step. Paragraph-style and list-style rewriting both need this and must
    /// agree on which source line they are about to edit.
    fn decoded_source_hard_line(
        &self,
        line: &Range<usize>,
        index: usize,
    ) -> Result<(Range<usize>, super::super::DecodedText), DocumentError> {
        let source_index = if self.format().is_markdown() {
            let source_at = self
                .projection()
                .source_insertion_point(line.start, true)
                .ok_or(DocumentError::AmbiguousProjection)?;
            self.state()
                .source_hard_lines
                .line_at_offset(source_at)
                .ok_or(DocumentError::AmbiguousProjection)?
        } else {
            index
        };
        let source_line = self
            .state()
            .source_hard_lines
            .get(source_index)
            .ok_or(DocumentError::InternalInconsistency)?;
        let bytes = self
            .state()
            .source
            .bytes_in(source_line.clone())
            .ok_or(DocumentError::InternalInconsistency)?;
        let decoded = self
            .state()
            .encoding
            .decode_region(&bytes, source_line.start)?;
        Ok((source_line, decoded))
    }

    /// Patches that remove the hidden GFM task markers of the blocks that
    /// `range` selects.
    fn task_marker_removal_patches(
        &self,
        range: &Range<usize>,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        Ok(structural_style::selected_blocks(self, range)
            .iter()
            .filter(|block| block.task_checkbox.is_some())
            .map(|block| self.remove_checkbox_source_patches(block))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect())
    }

    /// Supporting patches that keep the text of the headings among `blocks`
    /// unchanged when their treatment changes.
    fn heading_identity_support(
        &self,
        blocks: &[super::super::Block],
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        let identity = blocks
            .iter()
            .filter(|block| matches!(block.kind, super::super::BlockKind::Heading(_)))
            .map(|block| {
                TextEdit::new(
                    block.range.clone(),
                    self.text()[block.range.clone()].to_owned(),
                )
            })
            .collect::<Vec<_>>();
        self.markdown_structural_support(&identity, None)
    }

    pub(super) fn prepare_markdown_paragraph_style_raw(
        &self,
        mut range: Range<usize>,
        style: StyleId,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        if !self.format().is_markdown() || !style.supports_markdown_paragraph_assignment() {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        // Alert styles name a quote treatment, as Block quote does; choosing
        // Block quote in an alert keeps the quote and removes the marker.
        if let Some(kind) = super::super::AlertKind::from_style(&style) {
            return self.prepare_markdown_alert(range, Some(kind));
        }
        if style.is_block_quote()
            && structural_style::selected_blocks(self, &range)
                .iter()
                .any(|block| {
                    block
                        .containers
                        .first()
                        .is_some_and(|member| member.container.alert.is_some())
                })
        {
            return self.prepare_markdown_alert(range, None);
        }
        // A heading, code block, or list reset no longer owns a GFM task
        // marker. Remove that hidden syntax in the same transaction before
        // changing its leaf treatment. Wrapping the item in a quote retains it.
        if !style.is_block_quote() {
            let patches = self.task_marker_removal_patches(&range)?;
            if !patches.is_empty() {
                return self.prepare_markdown_supporting_patches(patches, |document| {
                    document.prepare_markdown_paragraph_style_raw(range.clone(), style.clone())
                });
            }
        }
        if style.is_code_block() {
            return self.prepare_markdown_code_style(&range, true);
        }
        if self.format() == Format::Markdown {
            let selected = structural_style::selected_blocks(self, &range);
            if !selected.is_empty()
                && selected.iter().all(|block| {
                    block.style == style
                        && (style != self.projection().style_sheet().base_paragraph
                            || block.quote_depth == 0
                                && matches!(block.kind, super::super::BlockKind::Paragraph)
                                && !block.thematic_break)
                })
            {
                return Ok(self.no_op_prepared());
            }
            let support = self.heading_identity_support(&selected)?;
            if !support.is_empty() {
                return self.prepare_markdown_supporting_patches(support, |scratch| {
                    scratch.prepare_markdown_paragraph_style_raw(range.clone(), style.clone())
                });
            }
        }
        if self.format() == Format::Markdown {
            let selected = self
                .projection()
                .blocks_for_region(&range)
                .into_iter()
                .filter(|block| {
                    if range.is_empty() {
                        block.range.start <= range.start && range.start <= block.range.end
                    } else {
                        block.range.start < range.end && range.start < block.range.end
                    }
                })
                .collect::<Vec<_>>();
            if let (Some(first), Some(last)) = (selected.first(), selected.last()) {
                range = first.range.start..last.range.end;
            }
        }
        if style == self.projection().style_sheet().base_paragraph
            && !structural_style::selected_blocks(self, &range)
                .iter()
                .any(|block| block.style.0.starts_with("Heading"))
        {
            if let Some(prepared) = self.prepare_markdown_list_as_prose(&range)? {
                return Ok(prepared);
            }
            if structural_style::selected_blocks(self, &range)
                .iter()
                .any(|block| matches!(block.kind, super::super::BlockKind::ListItem { .. }))
            {
                return self.prepare_list_style_raw(range, None);
            }
        }
        if style.is_block_quote()
            || style.0 == "Paragraph"
                && self
                    .projection()
                    .blocks_for_region(&range)
                    .iter()
                    .any(|block| {
                        (block.style.is_block_quote() || block.quote_depth > 0)
                            && matches!(block.kind, super::super::BlockKind::Paragraph)
                            && !block.style.is_code_block()
                    })
        {
            return self.prepare_markdown_quote_style(range, style.is_block_quote());
        }
        let level = if style.0 == "Paragraph" {
            0
        } else {
            style
                .0
                .strip_prefix("Heading")
                .and_then(|level| level.parse::<u8>().ok())
                .filter(|level| (1..=6).contains(level))
                .ok_or(DocumentError::UnsupportedFormatting)?
        };
        let first = self
            .projection()
            .hard_line_at_offset(range.start)
            .ok_or(DocumentError::InternalInconsistency)?;
        let prefix = if level == 0 {
            String::new()
        } else {
            format!("{} ", "#".repeat(usize::from(level)))
        };
        let mut edits = Vec::new();
        let mut patches = if self.format().is_markdown() {
            markdown_block_styles::support_patches(
                self,
                &range,
                self.format() == Format::Markdown && level > 0,
                level == 0,
            )?
        } else {
            Vec::new()
        };
        if self.format() == Format::Markdown && level > 0 {
            patches.extend(markdown_block_styles::protect_structured_body(
                self, &range, true,
            )?);
        }
        let mut styled_source_lines = BTreeSet::new();
        for index in first..self.projection().hard_line_count() {
            let line = self
                .projection()
                .hard_line_range(index)
                .ok_or(DocumentError::InternalInconsistency)?;
            if index != first && line.start >= range.end {
                break;
            }
            let (source_line, decoded) = self.decoded_source_hard_line(&line, index)?;
            if !styled_source_lines.insert(source_line.start) {
                continue;
            }
            let mut container_prefix = super::super::markdown_quotes::prefix(&decoded.text);
            let in_list = self
                .projection()
                .blocks_for_region(&line)
                .iter()
                .any(|block| matches!(block.kind, super::super::BlockKind::ListItem { .. }));
            if in_list {
                container_prefix = super::super::markdown_quotes::container_prefix(&decoded.text);
            }
            let body = &decoded.text[container_prefix..];
            let (old_prefix, _) =
                super::super::projection::markdown_block_prefix(body, 0, body.len());
            let old_prefix =
                super::super::markdown_blocks::marker_prefix_length(body).unwrap_or(old_prefix);
            // The parsed heading owner also admits a tab delimiter and a bare
            // opening marker. Keep those valid empty headings editable without
            // interpreting a literal prose prefix as structural syntax.
            let old_prefix = if self
                .projection()
                .blocks_for_region(&line)
                .iter()
                .any(|block| block.style.0.starts_with("Heading"))
            {
                let indent = body.bytes().take_while(|byte| *byte == b' ').count();
                let hashes = body[indent..]
                    .bytes()
                    .take_while(|byte| *byte == b'#')
                    .count();
                let end = indent + hashes;
                if indent <= 3
                    && (1..=6).contains(&hashes)
                    && body
                        .as_bytes()
                        .get(end)
                        .is_none_or(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    end + usize::from(
                        body.as_bytes()
                            .get(end)
                            .is_some_and(|byte| matches!(byte, b' ' | b'\t')),
                    )
                } else {
                    old_prefix
                }
            } else {
                old_prefix
            };
            if level == 0 && self.format() == Format::Markdown {
                let tail = body.trim_end_matches(['\r', '\n', ' ', '\t']);
                let hashes = tail.bytes().rev().take_while(|byte| *byte == b'#').count();
                if hashes > 0 {
                    let before = &tail[..tail.len() - hashes];
                    if before.ends_with([' ', '\t']) {
                        // An empty heading can share the space between its
                        // opening and closing hashes. The prefix patch owns
                        // that space; removing it twice would overlap patches.
                        let closing_start =
                            before.trim_end_matches([' ', '\t']).len().max(old_prefix);
                        let start = decoded
                            .source_boundary(container_prefix + closing_start)
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        let end = decoded
                            .source_boundary(
                                container_prefix + body.trim_end_matches(['\r', '\n']).len(),
                            )
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        if !self
                            .projection()
                            .provenance_contained_in_source(&(start..end))
                            .iter()
                            .any(|span| !span.formatted.is_empty())
                        {
                            patches.push(SourcePatch::primary(start..end, Vec::new()));
                        }
                    }
                }
            }
            if body[..old_prefix] == prefix {
                continue;
            }
            let source_start = source_line.start
                + self
                    .encoding()
                    .encode_fragment(&decoded.text[..container_prefix])?
                    .len();
            let removed_bytes = self.encoding().encode_fragment(&body[..old_prefix])?.len();
            let inserted_prefix = if in_list
                && container_prefix > 0
                && !decoded.text[..container_prefix].ends_with([' ', '\t'])
                && !prefix.is_empty()
            {
                format!(" {prefix}")
            } else {
                prefix.clone()
            };
            patches.push(SourcePatch::primary(
                source_start..source_start + removed_bytes,
                self.state().encoding.encode_fragment(&inserted_prefix)?,
            ));
            // Block prefixes are hidden syntax: the visible row is unchanged.
            edits.push(TextEdit::new(line.start..line.start, String::new()));
        }
        if self.format() == Format::Markdown && level > 0 {
            self.prepare_markdown_heading_patches(patches, &range, &style)
        } else {
            self.prepare_text_edits_with_patches(edits, Some(patches))
        }
    }

    pub(super) fn prepare_list_style(
        &self,
        range: Range<usize>,
        style: Option<super::super::ListStyle>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        if let Some(prepared) = self.prepare_task_list_style(&range, style)? {
            return Ok(prepared);
        }
        if style.is_none()
            && self.format().is_markdown()
            && structural_style::selected_blocks(self, &range)
                .iter()
                .all(|block| !matches!(block.kind, super::super::BlockKind::ListItem { .. }))
        {
            return Ok(self.no_op_prepared());
        }
        if let Some(prepared) = self.prepare_exclusive_structural_style(
            range.clone(),
            structural_style::Assignment::List(style),
        )? {
            return Ok(prepared);
        }
        self.prepare_list_style_raw(range, style)
    }

    pub(super) fn prepare_list_style_raw(
        &self,
        range: Range<usize>,
        style: Option<super::super::ListStyle>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        // Raw assignments are also used by contextual Paragraph resets and
        // code-style normalization, so marker removal belongs at this boundary.
        if style.is_none() && self.format().is_markdown() {
            let patches = self.task_marker_removal_patches(&range)?;
            if !patches.is_empty() {
                return self.prepare_markdown_supporting_patches(patches, |document| {
                    document.prepare_list_style_raw(range.clone(), style)
                });
            }
        }
        if self.format() == Format::Markdown && style.is_some() {
            let support =
                self.heading_identity_support(&structural_style::selected_blocks(self, &range))?;
            if !support.is_empty() {
                return self.prepare_markdown_supporting_patches(support, |scratch| {
                    scratch.prepare_list_style_raw(range.clone(), style)
                });
            }
        }
        if style.is_none() {
            if let Some(prepared) = self.prepare_markdown_list_as_prose(&range)? {
                return Ok(prepared);
            }
        }

        if !matches!(self.format(), Format::PlainText | Format::Markdown) {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        let first = self
            .projection()
            .hard_line_at_offset(range.start)
            .ok_or(DocumentError::InternalInconsistency)?;
        let mut edits = Vec::new();
        let mut patches = if self.format().is_markdown() {
            markdown_block_styles::support_patches(
                self,
                &range,
                self.format() == Format::Markdown && style.is_some(),
                style.is_none(),
            )?
        } else {
            Vec::new()
        };
        if self.format() == Format::Markdown && style.is_some() {
            patches.extend(self.table_separator_patches(&range)?);
        }
        let mut ordinal = 1usize;
        let mut wrapped_code = BTreeSet::new();
        if self.format() == Format::Markdown && style.is_some() {
            patches.extend(markdown_block_styles::protect_structured_body(
                self, &range, false,
            )?);
        }
        for index in first..self.projection().hard_line_count() {
            let line = self
                .projection()
                .hard_line_range(index)
                .ok_or(DocumentError::InternalInconsistency)?;
            if index != first && line.start >= range.end {
                break;
            }
            if self.format() == Format::Markdown {
                if let Some(style) = style {
                    if self.wrap_code_line_in_list(
                        &line,
                        style,
                        &mut ordinal,
                        &mut wrapped_code,
                        &mut patches,
                    )? {
                        continue;
                    }
                }
            }
            let visible = self
                .projection()
                .text_tree()
                .slice(line.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let visible_body = visible.as_str();
            let (visible_prefix, visible_kind) = super::super::projection::markdown_block_prefix(
                visible_body,
                0,
                visible_body.len(),
            );
            let indent = visible_body
                .bytes()
                .take_while(|byte| *byte == b' ')
                .count();
            let already_list = self
                .projection()
                .blocks_for_region(&line)
                .iter()
                .any(|block| {
                    block.range.start <= line.start
                        && line.end <= block.range.end
                        && matches!(block.kind, super::super::BlockKind::ListItem { .. })
                });
            let remove_visible = if self.format() == Format::Markdown {
                0
            } else if matches!(visible_kind, super::super::BlockKind::ListItem { .. }) {
                visible_prefix
            } else if style.is_some() {
                indent
            } else {
                0
            };
            let prefix = match style {
                Some(_) if self.format() == Format::Markdown => String::new(),
                Some(super::super::ListStyle::Bullet) => format!("{}- ", " ".repeat(indent)),
                Some(super::super::ListStyle::Numbered) => {
                    format!("{}{ordinal}. ", " ".repeat(indent))
                }
                Some(super::super::ListStyle::Task) => {
                    return Err(DocumentError::UnsupportedFormatting.into())
                }
                None => {
                    if remove_visible > 0 && self.format() != Format::Markdown {
                        " ".repeat(indent)
                    } else {
                        String::new()
                    }
                }
            };
            ordinal += 1;
            if self.format() != Format::Markdown && visible_body[..remove_visible] == prefix {
                continue;
            }
            let (source_line, decoded) = self.decoded_source_hard_line(&line, index)?;
            let source_container = if self.format().is_markdown() {
                super::super::markdown_quotes::prefix(&decoded.text)
            } else {
                0
            };
            let source_body = &decoded.text[source_container..];
            let (source_prefix, source_kind) =
                super::super::projection::markdown_block_prefix(source_body, 0, source_body.len());
            let complete_marker = super::super::markdown_blocks::marker_prefix_length(source_body);
            let visible_indentation =
                self.format() == Format::Markdown && !already_list && indent > 0;
            let remove_source = if let Some(prefix) = complete_marker {
                prefix
            } else if matches!(source_kind, super::super::BlockKind::ListItem { .. }) {
                source_prefix
            } else if style.is_some() && !visible_indentation {
                source_body.bytes().take_while(|byte| *byte == b' ').count()
            } else {
                0
            };
            // Five or more columns after a marker leave all but one of them
            // as visible text. A paragraph would trim that leading whitespace
            // or read it as indentation, so removal spells it as references.
            let visible_leading = if self.format() == Format::Markdown
                && style.is_none()
                && complete_marker.is_some()
                && !self
                    .projection()
                    .blocks_for_region(&line)
                    .iter()
                    .any(|block| block.style.is_code_block())
            {
                source_body[remove_source..]
                    .bytes()
                    .take_while(|byte| matches!(byte, b' ' | b'\t'))
                    .count()
            } else {
                0
            };
            let removed_bytes = self
                .state()
                .encoding
                .encode_fragment(&source_body[..remove_source + visible_leading])?
                .len();
            let source_prefix = if self.format() == Format::Markdown {
                let indent = if visible_indentation {
                    0
                } else {
                    source_body.bytes().take_while(|byte| *byte == b' ').count()
                };
                match style {
                    Some(super::super::ListStyle::Bullet) => format!("{}- ", " ".repeat(indent)),
                    Some(super::super::ListStyle::Numbered) => {
                        format!("{}{}. ", " ".repeat(indent), ordinal - 1)
                    }
                    Some(super::super::ListStyle::Task) => {
                        return Err(DocumentError::UnsupportedFormatting.into())
                    }
                    None if index == first
                        && line.is_empty()
                        && complete_marker.is_some()
                        && source_body[remove_source..]
                            .bytes()
                            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                        && self
                            .projection()
                            .blocks_for_region(&line)
                            .iter()
                            .any(|block| {
                                block.containers.iter().any(|member| {
                                    matches!(
                                        member.container.kind,
                                        super::super::ContainerKind::List { .. }
                                    ) && !member.starts_here
                                })
                            }) =>
                    {
                        // Bare blank rows after an item still belong to that
                        // list. Give the exited paragraph an explicit body so
                        // it immediately loses its list owner and indentation,
                        // including when another list item follows it.
                        format!("{}<span></span>", " ".repeat(indent))
                    }
                    None => {
                        " ".repeat(indent)
                            + &source_body[remove_source..remove_source + visible_leading]
                                .bytes()
                                .map(|byte| if byte == b' ' { "&#32;" } else { "&#9;" })
                                .collect::<String>()
                    }
                }
            } else {
                prefix.clone()
            };
            if source_body[..remove_source] == source_prefix {
                continue;
            }
            let source_start = source_line.start
                + self
                    .encoding()
                    .encode_fragment(&decoded.text[..source_container])?
                    .len();
            patches.push(SourcePatch::primary(
                source_start..source_start + removed_bytes,
                self.state().encoding.encode_fragment(&source_prefix)?,
            ));
            edits.push(TextEdit::new(
                line.start..line.start + remove_visible,
                prefix,
            ));
        }
        self.prepare_text_edits_with_patches(edits, Some(merge_adjacent_insertions(patches)))
    }

    /// Line endings that separate selected paragraphs from a pipe table
    /// starting on the next row, so a new list item does not absorb it.
    fn table_separator_patches(
        &self,
        range: &Range<usize>,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        let mut patches = Vec::new();
        for block in structural_style::selected_blocks(self, range) {
            if !matches!(block.kind, super::super::BlockKind::Paragraph) {
                continue;
            }
            let following = block.range.end + 1;
            if let Some(table) = self
                .projection()
                .table_at(following)
                .filter(|table| table.range.start == following)
            {
                let body = self
                    .projection()
                    .source_range(block.range.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let row = self
                    .state()
                    .source_hard_lines
                    .line_at_offset(body.end)
                    .and_then(|index| self.state().source_hard_lines.get(index))
                    .ok_or(DocumentError::AmbiguousProjection)?;
                if row.end == table.source_range.start {
                    patches.push(SourcePatch::primary(
                        row.end..row.end,
                        self.encoding()
                            .encode_fragment(self.file_format().spelling())?,
                    ));
                }
            }
        }
        Ok(patches)
    }

    /// Wraps the code block that owns `line` in a list item, once per block.
    /// Returns whether the line belongs to such a code block.
    fn wrap_code_line_in_list(
        &self,
        line: &Range<usize>,
        style: super::super::ListStyle,
        ordinal: &mut usize,
        wrapped_code: &mut BTreeSet<u64>,
        patches: &mut Vec<SourcePatch>,
    ) -> Result<bool, ModelTransactionError> {
        let Some(block) = self
            .projection()
            .blocks_for_region(line)
            .into_iter()
            .find(|block| {
                block.range.start <= line.start
                    && line.end <= block.range.end
                    && block.style.is_code_block()
                    && !matches!(block.kind, super::super::BlockKind::ListItem { .. })
            })
        else {
            return Ok(false);
        };
        if wrapped_code.insert(block.id) {
            let prefix = match style {
                super::super::ListStyle::Bullet => "- ".to_owned(),
                super::super::ListStyle::Numbered => format!("{}. ", *ordinal),
                super::super::ListStyle::Task => {
                    return Err(DocumentError::UnsupportedFormatting.into())
                }
            };
            for (range, text) in
                super::super::markdown_code::list_wrapper_patches(self, &block, &prefix)?
            {
                patches.push(SourcePatch::primary(
                    range,
                    self.encoding().encode_fragment(&text)?,
                ));
            }
            *ordinal += 1;
        }
        Ok(true)
    }

    pub(super) fn prepare_structural_list_enter(
        &self,
        at: usize,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if self.format() == Format::Markdown {
            if self.projection().table_cell_at(at).is_none()
                && super::super::edit_boundary::paragraph_at(self, at)?
                    .is_some_and(|block| block.markdown_html)
            {
                return self.prepare_passive_html_break(at);
            }
            if let Some(prepared) = self.prepare_markdown_enter_at_block_start(at)? {
                return Ok(prepared);
            }
        }
        if let Some(prepared) = self.prepare_enter_at_folded_ending(at)? {
            return Ok(prepared);
        }
        if let Some(prepared) = self.prepare_markdown_quote_enter(at)? {
            return Ok(prepared);
        }
        if self.format() == Format::Markdown {
            return self.prepare_markdown_list_enter(at);
        }
        Err(DocumentError::UnsupportedFormatting.into())
    }

    pub(super) fn prepare_semantic_style(
        &self,
        range: Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        if self.format() == Format::Markdown
            && !range.is_empty()
            && self
                .projection()
                .table_cell_at(range.start)
                .is_some_and(|(_, _, cell)| range.end <= cell.range.end)
            && (matches!(
                style,
                SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis
            ) || self.raw_table_prose(&range))
        {
            return self.prepare_table_semantic_style(range, style, enabled);
        }

        let code = style == SemanticInlineStyle::Code && enabled;
        if self.format() == Format::Markdown
            && !range.is_empty()
            && (code
                || matches!(
                    style,
                    SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis
                ))
        {
            // Emphasis cannot cross a link label's boundary, so a selection
            // that only partly covers a link is styled on each side of it.
            // Code cannot contain a link at all, so it is split at every
            // link boundary it covers.
            let links = self
                .projection()
                .style_spans_for_region(&range)
                .into_iter()
                .filter(|span| span.application == StyleApplication::Automatic("Link".into()))
                .collect::<Vec<_>>();
            let mut splits = links
                .iter()
                .flat_map(|span| [span.range.start, span.range.end])
                .filter(|at| range.start < *at && *at < range.end)
                .collect::<Vec<_>>();
            splits.retain(|at| {
                code || links.iter().any(|span| {
                    span.range.start == *at && range.end < span.range.end
                        || span.range.end == *at && span.range.start < range.start
                })
            });
            let bodies = if code {
                vec![range.clone()]
            } else {
                self.projection()
                    .blocks_for_region(&range)
                    .into_iter()
                    .map(|block| range.start.max(block.range.start)..range.end.min(block.range.end))
                    .filter(|fragment| !fragment.is_empty())
                    .collect()
            };
            let fragments = bodies
                .into_iter()
                .flat_map(|fragment| {
                    let mut bounds = vec![fragment.start];
                    bounds.extend(
                        splits
                            .iter()
                            .copied()
                            .filter(|at| fragment.start < *at && *at < fragment.end),
                    );
                    bounds.push(fragment.end);
                    bounds.sort_unstable();
                    bounds
                        .windows(2)
                        .map(|pair| pair[0]..pair[1])
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            if fragments.len() > 1 || fragments.first().is_some_and(|fragment| fragment != &range) {
                let mut scratch = self.scratch_document();
                let mut composition = replacement::PatchComposition::new(self.source_byte_len());
                for fragment in fragments.into_iter().rev() {
                    let prepared = scratch.prepare_semantic_style(fragment, style, enabled)?;
                    for patch in prepared.summary.source_patches.iter().rev() {
                        composition.splice(patch.range(), patch.replacement());
                    }
                    scratch.commit_model_transaction(prepared)?;
                }
                // Paragraph separators have no character treatment. Each
                // selected body is verified separately, then published as one
                // source transaction with the same logical selection.
                let unchanged = self
                    .projection()
                    .text_tree()
                    .slice(range.clone())
                    .map_err(DocumentError::FormattedTextStorage)?;
                return self.prepare_text_edits_with_patch_policy(
                    vec![TextEdit::new(range, unchanged)],
                    Some(composition.source_patches()),
                    true,
                );
            }
        }

        let Some(mut source_patches) =
            self.semantic_style_source_patches(&range, style, enabled)?
        else {
            return Ok(self.no_op_prepared());
        };
        let mut uncovered_wrap = false;
        if enabled
            && matches!(
                style,
                SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis
            )
        {
            let coverage =
                semantic_style_coverage(&self.projection().style_spans_for_region(&range), style);
            uncovered_wrap = !coverage.iter().any(|span| ranges_overlap(span, &range));
            if !uncovered_wrap {
                // Author only the uncovered runs. The typing adapter can move
                // an adjacent closing delimiter, or repair it with passive
                // HTML when Markdown's delimiter rules require that.
                let mut scratch = self.scratch_document();
                let mut sources = replacement::PatchComposition::new(self.source_byte_len());
                for uncovered in subtract_style_coverage(&range, &coverage).into_iter().rev() {
                    let prepared = scratch.prepare_typing_markdown_style(uncovered, style, true)?;
                    for patch in prepared.summary.source_patches.iter().rev() {
                        sources.splice(patch.range(), patch.replacement());
                    }
                    scratch.commit_model_transaction(prepared)?;
                }
                source_patches = sources.source_patches();
            }
        }

        let prepared = self.prepare_semantic_style_patches(&range, style, enabled, source_patches);
        if uncovered_wrap
            && matches!(
                prepared,
                Err(ModelTransactionError::Document(
                    DocumentError::VerificationFailed
                ))
            )
        {
            for patches in self.repaired_semantic_style_wraps(&range, style)? {
                match self.prepare_semantic_style_patches(&range, style, enabled, patches) {
                    Err(ModelTransactionError::Document(DocumentError::VerificationFailed)) => {}
                    result => return result,
                }
            }
            return prepared;
        }
        if enabled
            || style != SemanticInlineStyle::Code
            || !matches!(
                prepared,
                Err(ModelTransactionError::Document(
                    DocumentError::VerificationFailed
                ))
            )
        {
            return prepared;
        }
        // Without its delimiters, code text can acquire Markdown meaning, such
        // as a label that a definition elsewhere resolves. Keep the characters
        // it showed: escape them, preferring literal spelling where the local
        // simplifier proves an escape unnecessary. That proof sees no
        // definitions outside its paragraph, so brackets may keep their escapes.
        for spelling in [
            CodeRemovalSpelling::Simplified,
            CodeRemovalSpelling::SimplifiedBrackets,
            CodeRemovalSpelling::Escaped,
        ] {
            let Some(patches) = self.escaped_code_removal_patches(&range, spelling)? else {
                break;
            };
            match self.prepare_semantic_style_patches(&range, style, enabled, patches) {
                Err(ModelTransactionError::Document(DocumentError::VerificationFailed)) => {}
                result => return result,
            }
        }
        prepared
    }

    /// Punctuation at a selection's edges decides whether new markers can
    /// open and close there, and literal `*` or `_` can join them into
    /// different runs. Escape those delimiter characters, or use passive HTML
    /// as for a selection with surrounding whitespace, escaping them there
    /// too only if they would still pair with each other.
    fn repaired_semantic_style_wraps(
        &self,
        range: &Range<usize>,
        style: SemanticInlineStyle,
    ) -> Result<Vec<Vec<SourcePatch>>, ModelTransactionError> {
        let selected = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        // Other mismatches belong to the caller's own repairs, such as
        // spelling a bare link explicitly.
        let punctuation = |edge: Option<char>| edge.is_some_and(|ch| ch.is_ascii_punctuation());
        if !punctuation(selected.chars().next()) && !punctuation(selected.chars().last()) {
            return Ok(Vec::new());
        }
        let Some(source) = self.projection().source_range(range.clone()) else {
            return Ok(Vec::new());
        };
        let bytes = self
            .state()
            .source
            .bytes_in(source.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let authored = self.encoding().decode_region(&bytes, source.start)?.text;
        let encode = |text: &str| self.encoding().encode_fragment(text);
        let delimiter = |edge: Option<char>| matches!(edge, Some('*' | '_'));
        let (first, last) = (authored.chars().next(), authored.chars().last());
        let escape_first = authored == selected && delimiter(first);
        let escape_last =
            (authored == selected && delimiter(last) && authored.chars().nth(1).is_some())
                .then(|| encode(&last.unwrap().to_string()).map(|last| source.end - last.len()))
                .transpose()?;
        let wrap = |opening: &str,
                    closing: &str,
                    escaped: bool|
         -> Result<Vec<SourcePatch>, DocumentError> {
            let first = if escaped && escape_first { "\\" } else { "" };
            let mut patches = vec![SourcePatch::primary(
                source.start..source.start,
                encode(&format!("{opening}{first}"))?,
            )];
            if let Some(at) = escape_last.filter(|_| escaped) {
                patches.push(SourcePatch::primary(at..at, encode("\\")?));
            }
            patches.push(SourcePatch::primary(
                source.end..source.end,
                encode(closing)?,
            ));
            Ok(patches)
        };
        let marker = preferred_markdown_style_marker(style);
        let (opening, closing) = if style == SemanticInlineStyle::Strong {
            ("<strong>", "</strong>")
        } else {
            ("<em>", "</em>")
        };
        if !escape_first && escape_last.is_none() {
            return Ok(vec![wrap(opening, closing, false)?]);
        }
        Ok(vec![
            wrap(marker, marker, true)?,
            wrap(opening, closing, false)?,
            wrap(opening, closing, true)?,
        ])
    }

    /// Replace a code span with its shown text as escaped prose. A span whose
    /// source crosses a line ending shows that ending as a space; rewriting it
    /// on one line would change more source than the treatment owns.
    fn escaped_code_removal_patches(
        &self,
        range: &Range<usize>,
        spelling: CodeRemovalSpelling,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        let source_range = self
            .projection()
            .source_range(range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let Some((opening, closing)) =
            super::super::markdown_code::delimiter_ranges(self, &source_range)?
        else {
            return Ok(None);
        };
        let bytes = self
            .state()
            .source
            .bytes_in(opening.start..closing.end)
            .ok_or(DocumentError::AmbiguousProjection)?;
        if self
            .encoding()
            .decode_region(&bytes, opening.start)?
            .text
            .contains(['\n', '\r'])
        {
            return Ok(None);
        }
        let shown = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let escaped = self.escape_markdown_source_text(opening.start, &shown)?;
        let mut patches = vec![SourcePatch::primary(
            opening.start..closing.end,
            self.encoding().encode_fragment(&escaped)?,
        )];
        if spelling == CodeRemovalSpelling::Escaped {
            return Ok(Some(patches));
        }
        let brackets = if spelling == CodeRemovalSpelling::SimplifiedBrackets {
            BracketEscapes::Keep
        } else {
            BracketEscapes::Simplify
        };
        self.simplify_markdown_edit_spelling(
            &[TextEdit::new(range.clone(), shown.to_string())],
            &mut patches,
            brackets,
        )?;
        Ok(Some(patches))
    }

    fn prepare_semantic_style_patches(
        &self,
        range: &Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
        mut source_patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let range = range.clone();
        validate_source_patches(&mut source_patches)?;
        self.prevent_accidental_front_matter(&mut source_patches)?;
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let unchanged = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let edits = [TextEdit::new(range.clone(), unchanged)];
        let built = self.build_verified_text_edit_candidate(
            source,
            after_revision,
            self.projection().text_tree(),
            FormattedTextSpliceStats::default(),
            &edits,
            &source_patches,
            false,
            None,
        )?;
        let verification_range = if built.work.scope == ProjectionWorkScope::RegionalHardLines {
            self.line_local_projection_region(&edits, &source_patches)?
                .verified()
                .map(|region| region.old_formatted)
        } else {
            None
        };
        let candidate = built.state;
        let before_styles = verification_range
            .as_ref()
            .map(|region| self.projection().style_spans_for_region(region));
        let after_styles = verification_range
            .as_ref()
            .map(|region| candidate.projection.style_spans_for_region(region));
        if !semantic_style_edit_was_exactly_projected(
            before_styles
                .as_deref()
                .unwrap_or_else(|| self.projection().style_spans()),
            after_styles
                .as_deref()
                .unwrap_or_else(|| candidate.projection.style_spans()),
            &range,
            style,
            enabled,
        ) {
            return Err(DocumentError::VerificationFailed.into());
        }
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        let projection_work = built.work;
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::SemanticStyle,
                source_patches,
                formatted_splices: Vec::new(),
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            built.next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }

    /// Cheap, source-aware validation for menu and command presentation. It
    /// performs the exact local capability checks used by preparation without
    /// constructing or projecting a candidate document.
    pub(crate) fn semantic_style_edit_capability(
        &self,
        range: Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
    ) -> Result<(), ModelTransactionError> {
        self.validate_range(&range)?;
        if self.format() == Format::Markdown
            && !range.is_empty()
            && self
                .projection()
                .table_cell_at(range.start)
                .is_some_and(|(_, _, cell)| range.end <= cell.range.end)
            && matches!(
                style,
                SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis
            )
        {
            for fragment in self.table_style_fragments(&range)? {
                let spans = self.projection().style_spans_for_region(&fragment);
                let containing = spans.iter().find(|span| {
                    application_has_semantic_style(&span.application, style)
                        && span.range.start <= fragment.start
                        && fragment.end <= span.range.end
                });
                if enabled == containing.is_some() {
                    continue;
                }
                if !enabled {
                    let source = self
                        .projection()
                        .source_range(containing.unwrap().range.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    self.markdown_style_removal_patches(&source, style)?;
                } else {
                    self.projection()
                        .source_range(fragment.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    if spans.iter().any(|span| {
                        span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
                            && (span.range.start < fragment.start || fragment.end < span.range.end)
                    }) {
                        return Err(DocumentError::UnsupportedFormatting.into());
                    }
                }
            }
            return Ok(());
        }
        self.semantic_style_source_patches(&range, style, enabled)
            .map(|_| ())
    }

    /// Return the minimal source patches for an authorized Markdown semantic
    /// style edit. `None` is an already-satisfied or empty no-op.
    fn semantic_style_source_patches(
        &self,
        range: &Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        self.validate_range(range)?;
        if range.is_empty() {
            return Ok(None);
        }

        if self.state().kind != super::super::ProjectionKind::Preview {
            return Err(DocumentError::UnsupportedFormatting.into());
        }

        let spans = self.projection().style_spans_for_region(range);
        let html_body = self
            .projection()
            .blocks_for_region(range)
            .iter()
            .any(|block| {
                block.markdown_html
                    && block.range.start <= range.start
                    && range.end <= block.range.end
            });
        if !enabled
            && html_body
            && matches!(
                style,
                SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis
            )
            && subtract_style_coverage(range, &semantic_style_coverage(&spans, style)).is_empty()
        {
            let mut patches = Vec::new();
            for run in self.markdown_html_style_source_runs(range)? {
                patches.extend(self.markdown_style_removal_patches(&run, style)?);
            }
            return Ok(Some(patches));
        }
        let matching = spans
            .iter()
            .filter(|span| {
                application_has_semantic_style(&span.application, style)
                    && span.range.start <= range.start
                    && range.end <= span.range.end
            })
            .collect::<Vec<_>>();
        if enabled
            && subtract_style_coverage(range, &semantic_style_coverage(&spans, style)).is_empty()
        {
            return Ok(None);
        }
        if !enabled {
            let exact_count = matching.iter().filter(|span| &span.range == range).count();
            match exact_count {
                1 => {}
                0 => return Err(DocumentError::UnsupportedFormatting.into()),
                _ => return Err(DocumentError::AmbiguousProjection.into()),
            }
        }
        if enabled
            && spans.iter().any(|span| {
                span.range.start < range.end && range.start < span.range.end
                && (!matches!(style, SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis)
                    || span.application == StyleApplication::Semantic(SemanticInlineStyle::Code))
                // Code may style a link's text from inside its label.
                && !(style == SemanticInlineStyle::Code
                    && span.application == StyleApplication::Automatic("Link".into())
                    && span.range.start <= range.start && range.end <= span.range.end)
            })
        {
            return Err(DocumentError::OverlappingFormatting.into());
        }

        let source_range = self
            .projection()
            .source_range(range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let source_patches = if enabled {
            let selected = self
                .projection()
                .text_tree()
                .slice(range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            if self.raw_table_prose(range)
                || matches!(
                    style,
                    SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis
                ) && (selected.trim() != selected || html_body)
            {
                // HTML scopes must be nested inside existing tags. Wrapping
                // each contiguous contributing source run keeps hidden owner
                // boundaries intact, including a selection crossing </ins>.
                let runs = if html_body {
                    self.markdown_html_style_source_runs(range)?
                } else {
                    vec![source_range]
                };
                let (opening, closing) = match style {
                    SemanticInlineStyle::Strong => ("<strong>", "</strong>"),
                    SemanticInlineStyle::Emphasis => ("<em>", "</em>"),
                    SemanticInlineStyle::Code => ("<code>", "</code>"),
                };
                let mut patches = Vec::with_capacity(runs.len() * 2);
                for run in runs {
                    patches.push(SourcePatch::primary(
                        run.start..run.start,
                        self.encoding().encode_fragment(opening)?,
                    ));
                    patches.push(SourcePatch::primary(
                        run.end..run.end,
                        self.encoding().encode_fragment(closing)?,
                    ));
                }
                return Ok(Some(patches));
            }
            if style == SemanticInlineStyle::Code {
                // Code text is literal: escapes and references in selected
                // prose become the characters they show.
                let bytes = self
                    .state()
                    .source
                    .bytes_in(source_range.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let authored = self
                    .encoding()
                    .decode_region(&bytes, source_range.start)?
                    .text;
                if authored != selected && !authored.contains(['\n', '\r']) {
                    let ticks = "`".repeat(
                        selected
                            .split(|ch| ch != '`')
                            .map(str::len)
                            .max()
                            .unwrap_or(0)
                            + 1,
                    );
                    let pad = if selected.starts_with('`')
                        || selected.ends_with('`')
                        || selected.starts_with(' ')
                            && selected.ends_with(' ')
                            && !selected.trim().is_empty()
                    {
                        " "
                    } else {
                        ""
                    };
                    return Ok(Some(vec![SourcePatch::primary(
                        source_range,
                        self.encoding()
                            .encode_fragment(&format!("{ticks}{pad}{selected}{pad}{ticks}"))?,
                    )]));
                }
            }
            let marker_bytes = self
                .state()
                .encoding
                .encode_fragment(preferred_markdown_style_marker(style))?;
            vec![
                SourcePatch::primary(source_range.start..source_range.start, marker_bytes.clone()),
                SourcePatch::primary(source_range.end..source_range.end, marker_bytes.clone()),
            ]
        } else {
            self.markdown_style_removal_patches(&source_range, style)?
        };
        Ok(Some(source_patches))
    }

    fn markdown_html_style_source_runs(
        &self,
        range: &Range<usize>,
    ) -> Result<Vec<Range<usize>>, DocumentError> {
        let mut runs: Vec<Range<usize>> = Vec::new();
        for span in self.projection().provenance_for_region(range) {
            let visible = span.formatted.start.max(range.start)..span.formatted.end.min(range.end);
            if visible.is_empty() {
                continue;
            }
            let source = self
                .projection()
                .source_range(visible)
                .ok_or(DocumentError::AmbiguousProjection)?;
            if let Some(previous) = runs
                .last_mut()
                .filter(|previous| previous.end == source.start)
            {
                previous.end = source.end;
            } else if runs.last() != Some(&source) {
                runs.push(source);
            }
        }
        if runs.is_empty() {
            return Err(DocumentError::AmbiguousProjection);
        }
        Ok(runs)
    }

    /// Locate the exact delimiter spelling which produced one projected
    /// Markdown style span. The formatted range is first mapped through its
    /// source provenance; only the small adjacent source slices are then
    /// inspected. This deliberately does not infer syntax from flattened
    /// formatted text, which cannot distinguish `**` from `__` (or `*` from
    /// `_`) and is not the persistence authority.
    pub(super) fn markdown_style_removal_patches(
        &self,
        source_range: &Range<usize>,
        style: SemanticInlineStyle,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        if style == SemanticInlineStyle::Code {
            if let Some((opening, closing)) =
                super::super::markdown_code::delimiter_ranges(self, source_range)?
            {
                return Ok(vec![
                    SourcePatch::primary(opening, Vec::new()),
                    SourcePatch::primary(closing, Vec::new()),
                ]);
            }
        }
        let mut matches = Vec::new();
        for marker in markdown_style_markers(style) {
            let marker_bytes = self.state().encoding.encode_fragment(marker)?;
            let Some(opening_start) = source_range.start.checked_sub(marker_bytes.len()) else {
                continue;
            };
            let Some(closing_end) = source_range.end.checked_add(marker_bytes.len()) else {
                continue;
            };
            if closing_end > self.state().source.len() {
                continue;
            }
            let opening = opening_start..source_range.start;
            let closing = source_range.end..closing_end;
            let opening_matches = self
                .state()
                .source
                .bytes_in(opening.clone())
                .is_some_and(|bytes| bytes == marker_bytes);
            let closing_matches = self
                .state()
                .source
                .bytes_in(closing.clone())
                .is_some_and(|bytes| bytes == marker_bytes);
            if opening_matches && closing_matches {
                matches.push((opening, closing));
            }
        }

        let tags: &[(&str, &str)] = if style == SemanticInlineStyle::Code {
            &[("<code>", "</code>")]
        } else if style == SemanticInlineStyle::Strong {
            &[("<strong>", "</strong>"), ("<b>", "</b>")]
        } else {
            &[("<em>", "</em>"), ("<i>", "</i>")]
        };
        for (open, close) in tags {
            let a = self.encoding().encode_fragment(open)?;
            let b = self.encoding().encode_fragment(close)?;
            if let Some(start) = source_range.start.checked_sub(a.len()) {
                let opening = start..source_range.start;
                let closing = source_range.end..source_range.end + b.len();
                if self.state().source.bytes_in(opening.clone()).as_ref() == Some(&a)
                    && self.state().source.bytes_in(closing.clone()).as_ref() == Some(&b)
                {
                    matches.push((opening, closing));
                }
            }
        }
        if matches.is_empty() {
            let mut inner = source_range.clone();
            for _ in 0..64 {
                let mut enclosing = None;
                for name in ["strong", "b", "em", "i", "ins", "sup", "sub", "del", "s"] {
                    let opening_bytes = self.encoding().encode_fragment(&format!("<{name}>"))?;
                    let closing_bytes = self.encoding().encode_fragment(&format!("</{name}>"))?;
                    let Some(start) = inner.start.checked_sub(opening_bytes.len()) else {
                        continue;
                    };
                    let opening = start..inner.start;
                    let closing = inner.end..inner.end + closing_bytes.len();
                    if self.state().source.bytes_in(opening.clone()).as_ref()
                        == Some(&opening_bytes)
                        && self.state().source.bytes_in(closing.clone()).as_ref()
                            == Some(&closing_bytes)
                    {
                        enclosing = Some((name, opening, closing));
                        break;
                    }
                }
                let Some((name, opening, closing)) = enclosing else {
                    break;
                };
                let target = match style {
                    SemanticInlineStyle::Strong => matches!(name, "strong" | "b"),
                    SemanticInlineStyle::Emphasis => matches!(name, "em" | "i"),
                    SemanticInlineStyle::Code => false,
                };
                if target {
                    matches.push((opening, closing));
                    break;
                }
                inner = opening.start..closing.end;
            }
        }
        match matches.as_slice() {
            [(opening, closing)] => Ok(vec![
                SourcePatch::primary(opening.clone(), Vec::new()),
                SourcePatch::primary(closing.clone(), Vec::new()),
            ]),
            [] => Err(DocumentError::UnsupportedFormatting.into()),
            _ => Err(DocumentError::AmbiguousProjection.into()),
        }
    }
}

fn invalid_style_property_target(
    property: StyleProperty,
    target: StylePropertyTarget,
) -> ModelTransactionError {
    ModelTransactionError::Style(StyleTransactionError::InvalidPropertyTarget { property, target })
}

fn merge_character_properties(
    target: &mut CharacterProperties,
    declarations: &CharacterProperties,
) {
    // Configuration updates historically leave semantic bold unchanged. Keep
    // that policy separate from ordinary source/style cascade merging.
    let bold = target.bold;
    target.merge_declarations(declarations);
    target.bold = bold;
}

fn clear_character_properties(
    target: &mut CharacterProperties,
    properties: &BTreeSet<StyleProperty>,
    expected: StylePropertyTarget,
) -> Result<(), ModelTransactionError> {
    for property in properties {
        if !target.clear_declaration(*property) {
            return Err(invalid_style_property_target(*property, expected));
        }
    }
    Ok(())
}

fn clear_block_properties(
    target: &mut BlockProperties,
    properties: &BTreeSet<StyleProperty>,
    expected: StylePropertyTarget,
) -> Result<(), ModelTransactionError> {
    for property in properties {
        match property {
            StyleProperty::CanvasBackground => target.background = None,
            StyleProperty::CanvasPaddingTop => target.padding_top = None,
            StyleProperty::CanvasPaddingRight => target.padding_right = None,
            StyleProperty::CanvasPaddingBottom => target.padding_bottom = None,
            StyleProperty::CanvasPaddingLeft => target.padding_left = None,
            _ => return Err(invalid_style_property_target(*property, expected)),
        }
    }
    Ok(())
}

fn validate_projection_style_configuration(
    projection: &FormattedDocument,
    style_sheet: &StyleSheet,
    document_style: &DocumentStyleAssignment,
) -> Result<(), StyleError> {
    style_sheet.resolve_document_assignment(document_style)?;
    for block in projection.blocks() {
        style_sheet.resolve_assigned_paragraph_style(
            document_style,
            &block.style,
            &block.direct_paragraph,
            &block.direct_default_character,
            None,
            &CharacterProperties::default(),
        )?;
    }
    for span in projection.style_spans() {
        if let StyleApplication::Named(style) = &span.application {
            style_sheet
                .character_style(style)
                .ok_or_else(|| StyleError::UnknownStyle(style.clone()))?;
        }
    }
    validate_percentage_font_contexts(projection, style_sheet, document_style, None)
}

/// Only extreme point sizes can overflow or underflow an allowed percentage.
/// Inspect declarations/identities first; ordinary edits do not resolve every
/// character interval merely because the sheet contains a relative size.
fn validate_percentage_font_contexts(
    projection: &FormattedDocument,
    sheet: &StyleSheet,
    document_style: &DocumentStyleAssignment,
    affected: Option<Range<usize>>,
) -> Result<(), StyleError> {
    use super::super::FontSize;
    if !sheet
        .character_styles()
        .any(|style| matches!(style.properties.size, Some(FontSize::Percentage(_))))
    {
        return Ok(());
    }
    let extreme = |size: f32| size > f32::MAX / 10.0 || size < f32::from_bits(10);
    let mut extreme_styles = BTreeSet::new();
    for style in sheet
        .block_styles()
        .filter(|style| style.role == super::super::BlockRole::Paragraph)
    {
        let resolved = sheet.resolve_assigned_paragraph_style(
            document_style,
            &style.id,
            &BlockProperties::default(),
            &CharacterProperties::default(),
            None,
            &CharacterProperties::default(),
        )?;
        if extreme(resolved.character.size) {
            extreme_styles.insert(style.id.clone());
        }
    }
    let could_be_extreme = |style: &StyleId, properties: &CharacterProperties| match properties.size
    {
        Some(FontSize::Points(size)) => extreme(size),
        Some(FontSize::Percentage(_)) => true,
        None => extreme_styles.contains(style),
    };
    let mut ranges = BTreeSet::new();
    let blocks = affected
        .as_ref()
        .map(|range| projection.blocks_for_region(range));
    for block in blocks.as_deref().unwrap_or_else(|| projection.blocks()) {
        if !block.range.is_empty()
            && could_be_extreme(&block.style, &block.direct_default_character)
        {
            ranges.insert((block.range.start, block.range.end));
        }
    }

    for (start, end) in ranges {
        let range = start..end;
        let mut boundaries = BTreeSet::from([start, end]);
        for span in projection.style_spans_for_region(&range) {
            boundaries.extend([span.range.start.max(start), span.range.end.min(end)]);
        }
        for block in projection.blocks_for_region(&range) {
            boundaries.extend([block.range.start.max(start), block.range.end.min(end)]);
        }
        for at in boundaries.into_iter().filter(|at| *at < end) {
            // A hard-line boundary has no font-bearing text of its own.
            if !projection
                .blocks_for_region(&(at..at))
                .iter()
                .any(|block| block.range.contains(&at))
            {
                continue;
            }
            if super::super::rich_text::resolved_character_at_with_style_context(
                projection,
                at,
                sheet,
                document_style,
            )
            .is_none()
            {
                return Err(StyleError::InvalidStylePropertyValue {
                    style: sheet.base_paragraph.clone(),
                    property: StyleProperty::CharacterSize,
                });
            }
        }
    }
    Ok(())
}

fn configuration_style_change_summary(
    projection: &FormattedDocument,
    before_sheet: &StyleSheet,
    after_sheet: &StyleSheet,
    before_assignment: &DocumentStyleAssignment,
    after_assignment: &DocumentStyleAssignment,
    intent: &ConfigurationStyleIntent,
) -> Result<StyleChangeSummary, StyleError> {
    let mut affected_block_styles = BTreeSet::new();
    let mut affected_character_styles = BTreeSet::new();
    let mut changed_properties = BTreeSet::new();
    let root_configuration_changed = !matches!(intent, ConfigurationStyleIntent::EditDefinition(_));

    if let ConfigurationStyleIntent::EditDefinition(edit) = intent {
        if edit.is_block() {
            collect_block_dependents(before_sheet, edit.style_id(), &mut affected_block_styles);
            collect_block_dependents(after_sheet, edit.style_id(), &mut affected_block_styles);
            changed_properties.extend(effective_block_definition_changes(
                before_sheet,
                after_sheet,
                before_assignment,
                after_assignment,
                &affected_block_styles,
            )?);
        } else {
            collect_character_dependents(
                before_sheet,
                edit.style_id(),
                &mut affected_character_styles,
            );
            collect_character_dependents(
                after_sheet,
                edit.style_id(),
                &mut affected_character_styles,
            );
            changed_properties.extend(effective_character_definition_changes(
                before_sheet,
                after_sheet,
                before_assignment,
                after_assignment,
                &affected_character_styles,
            )?);
        }
    } else {
        if matches!(
            intent,
            ConfigurationStyleIntent::AssignDocumentStyle(_)
                | ConfigurationStyleIntent::SetDocumentDefaultCharacter(_)
                | ConfigurationStyleIntent::ClearDocumentDefaultCharacter(_)
        ) {
            affected_block_styles.extend(after_sheet.block_styles().map(|style| style.id.clone()));
        }
        let before = before_sheet.resolve_document_assignment(before_assignment)?;
        let after = after_sheet.resolve_document_assignment(after_assignment)?;
        changed_properties.extend(before.changed_properties(&after));
    }

    let affected_ranges = if root_configuration_changed {
        std::iter::once(0..projection.text_tree().byte_len()).collect()
    } else {
        projection.style_dependency_ranges(&affected_block_styles, &affected_character_styles)
    };
    let invalidation_effects = if affected_ranges.is_empty() {
        BTreeSet::new()
    } else {
        changed_properties
            .iter()
            .map(|property| property.invalidation_effect())
            .collect()
    };

    Ok(StyleChangeSummary {
        before_revision: before_sheet.revision,
        after_revision: after_sheet.revision,
        changed_properties,
        invalidation_effects,
        affected_block_styles: affected_block_styles.into_iter().collect(),
        affected_character_styles: affected_character_styles.into_iter().collect(),
        affected_ranges,
    })
}

fn collect_block_dependents(sheet: &StyleSheet, style: &StyleId, output: &mut BTreeSet<StyleId>) {
    if let Some(dependents) = sheet.dependency_index().block_dependents(style) {
        output.extend(dependents.iter().cloned());
    }
}

fn collect_character_dependents(
    sheet: &StyleSheet,
    style: &StyleId,
    output: &mut BTreeSet<StyleId>,
) {
    if let Some(dependents) = sheet.dependency_index().character_dependents(style) {
        output.extend(dependents.iter().cloned());
    }
}

fn effective_block_definition_changes(
    before_sheet: &StyleSheet,
    after_sheet: &StyleSheet,
    before_assignment: &DocumentStyleAssignment,
    after_assignment: &DocumentStyleAssignment,
    affected: &BTreeSet<StyleId>,
) -> Result<BTreeSet<StyleProperty>, StyleError> {
    let mut changed = BTreeSet::new();
    for id in affected {
        let Some(before) = before_sheet.block_style(id) else {
            continue;
        };
        let after_id = if after_sheet.block_style(id).is_some() {
            id
        } else {
            &after_sheet.base_paragraph
        };
        let after = after_sheet
            .block_style(after_id)
            .ok_or_else(|| StyleError::UnknownStyle(after_id.clone()))?;
        if before.role != after.role {
            changed.extend(before.block.changed_properties(&BlockProperties::default()));
            changed.extend(after.block.changed_properties(&BlockProperties::default()));
            changed.extend(
                before
                    .character
                    .changed_properties(&CharacterProperties::default()),
            );
            changed.extend(
                after
                    .character
                    .changed_properties(&CharacterProperties::default()),
            );
            continue;
        }
        match before.role {
            super::super::BlockRole::Document => {
                let before = before_sheet.resolve_document_style(
                    id,
                    &BlockProperties::default(),
                    &CharacterProperties::default(),
                )?;
                let after = after_sheet.resolve_document_style(
                    after_id,
                    &BlockProperties::default(),
                    &CharacterProperties::default(),
                )?;
                changed.extend(before.changed_properties(&after));
            }
            super::super::BlockRole::Paragraph
            | super::super::BlockRole::Quote
            | super::super::BlockRole::CodeBlock
            | super::super::BlockRole::List
            | super::super::BlockRole::ListItem
            | super::super::BlockRole::Table
            | super::super::BlockRole::Container => {
                let before = before_sheet.resolve_assigned_paragraph_style(
                    before_assignment,
                    id,
                    &BlockProperties::default(),
                    &CharacterProperties::default(),
                    None,
                    &CharacterProperties::default(),
                )?;
                let after = after_sheet.resolve_assigned_paragraph_style(
                    after_assignment,
                    after_id,
                    &BlockProperties::default(),
                    &CharacterProperties::default(),
                    None,
                    &CharacterProperties::default(),
                )?;
                changed.extend(before.changed_properties(&after));
            }
        }
    }
    Ok(changed)
}

fn effective_character_definition_changes(
    before_sheet: &StyleSheet,
    after_sheet: &StyleSheet,
    before_assignment: &DocumentStyleAssignment,
    after_assignment: &DocumentStyleAssignment,
    affected: &BTreeSet<StyleId>,
) -> Result<BTreeSet<StyleProperty>, StyleError> {
    let mut changed = BTreeSet::new();
    for id in affected {
        if before_sheet.character_style(id).is_none() {
            continue;
        }
        let before = before_sheet.resolve_assigned_paragraph_style(
            before_assignment,
            &before_sheet.base_paragraph,
            &BlockProperties::default(),
            &CharacterProperties::default(),
            Some(id),
            &CharacterProperties::default(),
        )?;
        let after_id = after_sheet.character_style(id).map(|_| id);
        // Equal values in Base Paragraph do not imply equal values elsewhere:
        // clearing an explicit 14pt declaration exposes a heading's 24pt size.
        // Compare sparse named chains as well, so declarations that begin or
        // stop masking paragraph context invalidate their dependent ranges.
        // This depends only on style ancestry, never a whole-document traversal.
        changed.extend(
            before_sheet
                .named_character_declarations(Some(id))?
                .changed_properties(&after_sheet.named_character_declarations(after_id)?),
        );
        let after = after_sheet.resolve_assigned_paragraph_style(
            after_assignment,
            &after_sheet.base_paragraph,
            &BlockProperties::default(),
            &CharacterProperties::default(),
            after_id,
            &CharacterProperties::default(),
        )?;
        changed.extend(before.character.changed_properties(&after.character));
    }
    Ok(changed)
}

pub(super) fn markdown_style_markers(style: SemanticInlineStyle) -> &'static [&'static str] {
    match style {
        SemanticInlineStyle::Strong => &["**", "__"],
        SemanticInlineStyle::Emphasis => &["*", "_"],
        SemanticInlineStyle::Code => &["`"],
    }
}

fn preferred_markdown_style_marker(style: SemanticInlineStyle) -> &'static str {
    markdown_style_markers(style)[0]
}

pub(super) fn application_has_semantic_style(
    application: &StyleApplication,
    style: SemanticInlineStyle,
) -> bool {
    match application {
        StyleApplication::Semantic(candidate) => *candidate == style,
        StyleApplication::Direct(properties) => match style {
            SemanticInlineStyle::Strong => properties.bold == Some(true),
            SemanticInlineStyle::Emphasis => {
                properties.slant == Some(super::super::FontSlant::Italic)
            }
            SemanticInlineStyle::Code => false,
        },
        _ => false,
    }
}

fn semantic_style_coverage(spans: &[StyleSpan], style: SemanticInlineStyle) -> Vec<Range<usize>> {
    let mut ranges = spans
        .iter()
        .filter(|span| application_has_semantic_style(&span.application, style))
        .map(|span| span.range.clone())
        .collect::<Vec<_>>();
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut coverage: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(previous) = coverage
            .last_mut()
            .filter(|previous| range.start <= previous.end)
        {
            previous.end = previous.end.max(range.end);
        } else {
            coverage.push(range);
        }
    }
    coverage
}

fn subtract_style_coverage(range: &Range<usize>, coverage: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut uncovered = Vec::new();
    let mut at = range.start;
    for covered in coverage {
        if covered.end <= at {
            continue;
        }
        if range.end <= covered.start {
            break;
        }
        if at < covered.start {
            uncovered.push(at..covered.start);
        }
        at = at.max(covered.end);
    }
    if at < range.end {
        uncovered.push(at..range.end);
    }
    uncovered
}

fn semantic_style_edit_was_exactly_projected(
    before: &[StyleSpan],
    after: &[StyleSpan],
    range: &Range<usize>,
    style: SemanticInlineStyle,
    enabled: bool,
) -> bool {
    let target = StyleSpan {
        range: range.clone(),
        application: StyleApplication::Semantic(style),
    };
    let mut expected = before.to_vec();
    if enabled {
        expected.push(target);
    }

    // Semantic emphasis is a boolean treatment. Extending an existing scope
    // may merge adjacent spans, but must produce exactly the requested coverage
    // and retain every unrelated style span, including nested treatments.
    let expected_coverage = if enabled {
        semantic_style_coverage(&expected, style)
    } else {
        semantic_style_coverage(before, style)
            .into_iter()
            .flat_map(|covered| subtract_style_coverage(&covered, std::slice::from_ref(range)))
            .collect()
    };
    if expected_coverage != semantic_style_coverage(after, style) {
        return false;
    }
    // Passive HTML projects <strong>/<em> as direct properties. Compare
    // their exact coverage with Markdown semantic markers, then retain every
    // other declaration. Adding a nested scope can split an existing direct
    // span, so coalesce equivalent retained spans before comparing them.
    let without_target = |spans: &[StyleSpan]| {
        let mut retained: Vec<StyleSpan> = Vec::new();
        for span in spans {
            let mut span = span.clone();
            if span.application == StyleApplication::Semantic(style) {
                continue;
            }
            if let StyleApplication::Direct(properties) = &mut span.application {
                match style {
                    SemanticInlineStyle::Strong if properties.bold == Some(true) => {
                        properties.bold = None
                    }
                    SemanticInlineStyle::Emphasis
                        if properties.slant == Some(super::super::FontSlant::Italic) =>
                    {
                        properties.slant = None
                    }
                    _ => {}
                }
                if **properties == CharacterProperties::default() {
                    continue;
                }
            }
            if let Some(previous) = retained.iter_mut().find(|previous| {
                previous.application == span.application && previous.range.end == span.range.start
            }) {
                previous.range.end = span.range.end;
            } else {
                retained.push(span);
            }
        }
        retained
    };
    let sorted = |spans: &[StyleSpan]| {
        let mut spans = spans.to_vec();
        spans.sort_by_key(|span| span.range.start);
        spans
    };
    expected = without_target(&sorted(&expected));
    let mut unmatched = without_target(&sorted(after));

    // Named Code is the editable appearance of the semantic code marker.
    // Its assignment is created/removed by the same source delimiters.
    if style == SemanticInlineStyle::Code {
        let named = StyleSpan {
            range: range.clone(),
            application: StyleApplication::Named("Code".into()),
        };
        if enabled {
            expected.push(named);
            expected = without_target(&sorted(&expected));
        } else if let Some(index) = expected.iter().position(|span| span == &named) {
            expected.remove(index);
        }
        if !enabled {
            // Text that is no longer code may be a URL, which Markdown links.
            let link = StyleApplication::Automatic("Link".into());
            unmatched.retain(|span| {
                span.application != link
                    || expected.contains(span)
                    || span.range.start < range.start
                    || range.end < span.range.end
            });
        }
    }
    if expected.len() != unmatched.len() {
        return false;
    }
    expected.into_iter().all(|span| {
        unmatched
            .iter()
            .position(|candidate| candidate == &span)
            .map(|index| {
                unmatched.remove(index);
            })
            .is_some()
    })
}

/// Joins each insertion with the patch that starts where it does, after
/// sorting the patches by range.
fn merge_adjacent_insertions(mut patches: Vec<SourcePatch>) -> Vec<SourcePatch> {
    patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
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
    combined
}
