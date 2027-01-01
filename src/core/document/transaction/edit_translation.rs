//! One structural translation path for keyboard edits, selections, and payloads.
//! Adapters own source syntax; callers retain the original logical edit/map.
use super::*;

impl Document {
    /// Complete displayed rows own their block syntax. A prefix of a code
    /// paragraph owns only those body rows, so surviving code keeps its fence.
    pub(super) fn markdown_complete_row_deletion_patches(
        &self,
        range: &Range<usize>,
        selected_rows: &Range<usize>,
    ) -> Result<Option<Vec<SourcePatch>>, DocumentError> {
        if range.is_empty() {
            return Ok(None);
        }
        let blocks = self.projection().blocks_for_region(range);
        let snapshot = self.hard_line_snapshot();
        let selects_empty_tail = |block: &super::super::Block| {
            block.style.is_code_block()
                && selected_rows.contains(&block.range.end)
                && snapshot
                    .line_at_offset(block.range.end)
                    .is_ok_and(|line| line.content_range().is_empty())
        };
        let selected = blocks
            .iter()
            .filter(|block| {
                if block.range.is_empty() {
                    (selected_rows.contains(&block.range.start) || *selected_rows == block.range)
                        && !block.thematic_break
                        && (block.style.is_code_block()
                            || !block.markdown_html && block.containers.is_empty())
                } else {
                    block.range.start < selected_rows.end
                        && (selected_rows.start < block.range.end || selects_empty_tail(block))
                }
            })
            .collect::<Vec<_>>();
        // An empty passive-HTML row (such as a closing `</details>`) owns tag
        // syntax this adapter does not remove. Decline rather than leave it.
        let skips_html_row = blocks.iter().any(|block| {
            block.range.is_empty()
                && block.markdown_html
                && !block.style.is_code_block()
                && selected_rows.contains(&block.range.start)
        });
        if skips_html_row
            || selected.is_empty()
            || selected.iter().any(|block| {
                matches!(block.kind, super::super::BlockKind::ListItem { .. })
                    && !block.style.is_code_block()
                    || self.projection().table_at(block.range.start).is_some()
            })
        {
            return Ok(None);
        }
        let mut patches = Vec::new();
        for block in selected {
            if block.range.is_empty() && !block.style.is_code_block() {
                let body = self
                    .projection()
                    .paragraph_source_extent(block)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let mut start = self.physical_line_source_range(body.start)?.start;
                let end = if block.range.end < range.end {
                    self.projection()
                        .source_range(block.range.end..block.range.end + 1)
                        .ok_or(DocumentError::AmbiguousProjection)?
                        .end
                } else {
                    body.end
                };
                if range.start + 1 == block.range.start {
                    start = self
                        .projection()
                        .source_range(range.start..block.range.start)
                        .ok_or(DocumentError::AmbiguousProjection)?
                        .start;
                }
                patches.push(SourcePatch::primary(start..end, Vec::new()));
                continue;
            }
            let body = range.start.max(block.range.start)..range.end.min(block.range.end);
            let complete = body == block.range;
            if !complete && !block.style.is_code_block() {
                return Ok(None);
            }
            let html_owner = if block.markdown_html {
                if !complete {
                    return Ok(None);
                }
                let Some((source, formatted)) = self.markdown_html_row_owner(block)? else {
                    return Ok(None);
                };
                // A complete leaf can remove its wrappers only when no other
                // HTML paragraph shares that parsed source owner.
                if formatted != block.range {
                    return Ok(None);
                }
                Some(source)
            } else {
                None
            };
            let fence = if block.style.is_code_block() {
                super::super::markdown_code::fenced_source(self, block)?
            } else {
                None
            };
            // Indented code may need a supporting fence to retain a blank
            // first/last body row. Passive HTML has its own contributor and
            // tag-boundary adapter. Do not bypass either with physical rows.
            if !complete && fence.is_none() {
                return Ok(None);
            }
            let first = snapshot
                .line_at_offset(body.start)
                .map_err(|_| DocumentError::AmbiguousProjection)?;
            let empty_tail = selects_empty_tail(block);
            let last_at = if empty_tail {
                body.end
            } else {
                snapshot
                    .previous_grapheme_boundary(body.end)
                    .unwrap_or(body.start)
                    .max(body.start)
            };
            let last = snapshot
                .line_at_offset(last_at)
                .map_err(|_| DocumentError::AmbiguousProjection)?;
            if first.content_range().start != body.start
                || last.content_range().end != body.end && last.linewise_range().end != body.end
            {
                return Ok(None);
            }
            let source = if complete {
                self.projection().paragraph_source_extent(block)
            } else {
                self.projection().source_range(body.clone())
            }
            .ok_or(DocumentError::AmbiguousProjection)?;
            let first_source = self.physical_line_at_source(source.start)?;
            let last_source_at = if empty_tail {
                self.projection()
                    .source_range(body.end..body.end)
                    .ok_or(DocumentError::AmbiguousProjection)?
                    .start
            } else {
                source.end.saturating_sub(1).max(source.start)
            };
            let last_source = self.physical_line_at_source(last_source_at)?;
            let mut start = first_source.content_range.start;
            let mut end = last_source.content_range.end;
            if complete {
                if let Some(owner) = &html_owner {
                    start = owner.start;
                    end = owner.end;
                } else if let Some(fence) = &fence {
                    start = fence.opening.start;
                    end = fence.closing_content_end.unwrap_or(end);
                }
            }
            if body.end < block.range.end {
                let next_at = if last.linewise_range().end == body.end {
                    body.end
                } else {
                    body.end + 1
                };
                let next = self
                    .projection()
                    .source_insertion_point(next_at, true)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                end = self.physical_line_at_source(next)?.content_range.start;
            } else if !complete && block.style.is_code_block() {
                // The last selected body row does not own the enclosing
                // closing fence or the following paragraph's separator.
                end = last_source.source_range.end;
            } else if range.end > block.range.end {
                let next_at = block.range.end + 1;
                if let Some(grid) = self
                    .projection()
                    .table_at(next_at)
                    .filter(|grid| grid.range.start == next_at)
                    .or_else(|| self.projection().table_prelude_at(next_at))
                {
                    // An HTML grid can start several hidden lines before the
                    // first cell. Preserve its opening and the blank line
                    // separating two tables when the block between them goes.
                    let next = self.physical_line_at_source(grid.source_range.start)?;
                    let previous_grid = range
                        .start
                        .checked_sub(1)
                        .and_then(|at| self.projection().table_at(at))
                        .is_some_and(|table| table.range.end + 1 == range.start);
                    end = if previous_grid
                        && start > 0
                        && !self
                            .physical_line_at_source(start - 1)?
                            .content_text()
                            .trim()
                            .is_empty()
                    {
                        let line = self.physical_line_at_source(end.saturating_sub(1))?;
                        if line.source_range.end < next.source_range.start {
                            line.source_range.end
                        } else {
                            line.content_range.end
                        }
                    } else {
                        next.source_range.start
                    };
                } else if let Some(next) = self
                    .projection()
                    .blocks_for_region(&(next_at..next_at))
                    .into_iter()
                    .find(|next| next.range.start == next_at)
                {
                    let at = self
                        .projection()
                        .source_insertion_point(next.range.start, true)
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    end = self.physical_line_at_source(at)?.content_range.start;
                    if next.markdown_html {
                        let Some((owner, formatted)) = self.markdown_html_row_owner(&next)? else {
                            return Ok(None);
                        };
                        if formatted.start != next.range.start {
                            return Ok(None);
                        }
                        end = self
                            .physical_line_at_source(owner.start)?
                            .content_range
                            .start;
                    } else if let Some(fence) =
                        super::super::markdown_code::fenced_source(self, &next)?
                    {
                        end = fence.opening.start;
                    }
                }
            }
            if range.start < block.range.start && range.start + 1 == block.range.start {
                if let Some(previous) = self
                    .projection()
                    .blocks_for_region(&(range.start..range.start))
                    .into_iter()
                    .find(|previous| previous.range.end == range.start)
                {
                    let source = self
                        .projection()
                        .source_range(previous.range.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    start = self
                        .physical_line_at_source(source.end.saturating_sub(1).max(source.start))?
                        .content_range
                        .end;
                    if previous.markdown_html {
                        let Some((owner, formatted)) = self.markdown_html_row_owner(&previous)?
                        else {
                            return Ok(None);
                        };
                        if formatted.end != previous.range.end {
                            return Ok(None);
                        }
                        start = owner.end;
                    } else if let Some(fence) =
                        super::super::markdown_code::fenced_source(self, &previous)?
                    {
                        start = fence.closing_content_end.unwrap_or(start);
                    }
                }
            }
            patches.push(SourcePatch::primary(start..end, Vec::new()));
        }
        Ok(Some(patches))
    }

    /// An HTML leaf may begin after hidden opening rows or end before hidden
    /// closing rows. Return the parsed source owner and its complete visible
    /// extent so callers can distinguish outer boundaries from shared leaves.
    pub(in crate::document) fn markdown_html_row_owner(
        &self,
        block: &super::super::Block,
    ) -> Result<Option<(Range<usize>, Range<usize>)>, DocumentError> {
        let Some(input) = self
            .guarded_markdown_input(block.range.clone())
            .map_err(compat_document_error)?
        else {
            return Ok(None);
        };
        let syntax = super::super::markdown_syntax::Blocks::parse(
            &super::super::markdown_syntax::grammar_text(&input),
            super::super::markdown_syntax::ParseContext::source_region(
                input.source_at(0),
                self.projection().source_content_start(),
            ),
        )
        .into_source_offsets(&input);
        let source = self
            .projection()
            .source_range(block.range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        if block.style.is_code_block() {
            let at = input.normalized_at(source.start);
            if let Some(owner) =
                super::super::projection::markdown_html_pre_owners(&input.text, &[])
                    .into_iter()
                    .find(|owner| owner.range.start <= at && at <= owner.range.end)
            {
                return Ok(Some((
                    input.source_at(owner.range.start)..input.source_at(owner.range.end),
                    block.range.clone(),
                )));
            }
        }
        let Some(owner) = syntax.blocks.iter().find(|owner| {
            matches!(owner.role, super::super::markdown_syntax::BlockRole::Html)
                && owner.range.start <= source.start
                && source.end <= owner.range.end
        }) else {
            return Ok(None);
        };
        // The final physical ending belongs to the boundary after the HTML
        // owner, rather than to the retained closing tag.
        let content_end = input
            .endings
            .iter()
            .find(|ending| ending.source.end == owner.range.end)
            .map_or(owner.range.end, |ending| ending.source.start);
        let contributors = self
            .projection()
            .provenance_contained_in_source(&(owner.range.start..content_end));
        let Some(start) = contributors.iter().map(|span| span.formatted.start).min() else {
            return Ok(None);
        };
        let Some(end) = contributors.iter().map(|span| span.formatted.end).max() else {
            return Ok(None);
        };
        Ok(Some((owner.range.start..content_end, start..end)))
    }

    /// Text and payload edits share adapter dispatch, mapping, escaping and
    /// encoding. A payload supplies explicit hard-break identity and affinity;
    /// ordinary text treats every inserted LF as a requested logical break.
    pub(in crate::document) fn translate_source_edits<'a>(
        &self,
        edits: impl IntoIterator<Item = (&'a TextEdit, Option<&'a FormattedPayloadEdit>)>,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        let mut patches = Vec::new();
        let mut rich_edits = Vec::new();
        for (edit, payload) in edits {
            if let Some(mut translated) = self.translate_source_edit(edit, payload)? {
                if self.format().is_markdown() && !edit.replacement.contains(['\n', '\r']) {
                    self.repair_markdown_url_boundary(
                        edit,
                        payload.and_then(|edit| edit.boundary_affinity),
                        &mut translated,
                    )?;
                }
                patches.extend(translated);
            } else {
                rich_edits.push((
                    edit.clone(),
                    payload.and_then(|edit| edit.boundary_affinity),
                ));
            }
        }
        patches.extend(super::super::source_edit::rich_text_batch_patches(
            self,
            &rich_edits,
        )?);
        Ok(patches)
    }

    /// `None` defers an ordinary rich edit to contributor-aware batch
    /// translation, where edits sharing one source entity are combined once.
    fn translate_source_edit(
        &self,
        edit: &TextEdit,
        payload: Option<&FormattedPayloadEdit>,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        let affinity = payload.and_then(|edit| edit.boundary_affinity);
        // A complete heading moved as a formatted fragment owns its
        // marker. Leaving that marker behind promotes the next paragraph.
        if self.format().is_markdown()
            && payload.is_some()
            && edit.replacement.is_empty()
            && !edit.range.is_empty()
            && super::super::edit_boundary::paragraph_at(self, edit.range.start)?.is_some_and(
                |block| {
                    block.heading_level().is_some()
                        && block.containers.is_empty()
                        && block.range.start == edit.range.start
                        && block.range.end + 1 == edit.range.end
                },
            )
        {
            if let Some(patches) =
                self.markdown_complete_row_deletion_patches(&edit.range, &edit.range)?
            {
                return Ok(Some(patches));
            }
        }
        if self.format() == Format::Markdown
            && edit.range.is_empty()
            && edit.replacement.ends_with('\n')
            && payload.is_none_or(|payload| {
                payload
                    .payload
                    .break_offsets()
                    .iter()
                    .copied()
                    .eq(edit.replacement.match_indices('\n').map(|(at, _)| at))
            })
        {
            if let Some(block) = self
                .projection()
                .blocks_for_region(&edit.range)
                .into_iter()
                .find(|block| {
                    block.range.start == edit.range.start
                        && block.quote_depth == 0
                        && block.containers.is_empty()
                        && matches!(block.kind, super::super::BlockKind::Heading(_))
                })
            {
                if self
                    .projection()
                    .style_spans_for_region(&edit.range)
                    .is_empty()
                {
                    let super::super::BlockKind::Heading(level) = block.kind else {
                        unreachable!()
                    };
                    let at = self.insertion_site(
                        &block,
                        block.range.start,
                        BoundaryAffinity::Downstream,
                        InsertionKind::Block,
                    )?;
                    let mut syntax = String::new();
                    for paragraph in edit.replacement[..edit.replacement.len() - 1].split('\n') {
                        syntax.push_str(&"#".repeat(level as usize));
                        syntax.push(' ');
                        let leading =
                            paragraph.len() - paragraph.trim_start_matches([' ', '\t']).len();
                        let trailing = paragraph.trim_end_matches([' ', '\t']).len();
                        for character in paragraph[..leading].chars() {
                            syntax.push_str(if character == ' ' { "&#32;" } else { "&#9;" });
                        }
                        if leading < trailing {
                            syntax.push_str(&escape_markdown_insert_in_encoding(
                                &paragraph[leading..trailing],
                                self.encoding(),
                            ));
                        }
                        for character in paragraph[trailing.max(leading)..].chars() {
                            syntax.push_str(if character == ' ' { "&#32;" } else { "&#9;" });
                        }
                        syntax.push_str(&self.file_format().spelling().repeat(2));
                    }
                    // Opening before the heading keeps its complete authored
                    // syntax and gives each inserted paragraph the same role.
                    return Ok(Some(vec![SourcePatch::primary(
                        at..at,
                        self.encoding().encode_fragment(&syntax)?,
                    )]));
                }
            }
        }
        if edit.range.is_empty()
            && affinity == Some(BoundaryAffinity::Downstream)
            && !edit.replacement.contains('\n')
        {
            if let Some(closing) =
                super::super::markdown_code::closing_boundary(self, edit.range.start)?
            {
                let syntax = self.escape_markdown_source_text(closing.end, &edit.replacement)?;
                return Ok(Some(vec![SourcePatch::primary(
                    closing.end..closing.end,
                    self.encoding().encode_fragment(&syntax)?,
                )]));
            }
        }
        if let Some(patches) = self.table_text_patches(edit, affinity)? {
            return Ok(Some(patches));
        }
        if self.format() == Format::Markdown
            && !edit.range.is_empty()
            && edit.replacement.is_empty()
        {
            if let Some(link) = self
                .link_snapshot_at(self.text_point(edit.range.start)?)?
                .filter(|link| link.editable && link.range == edit.range)
            {
                return Ok(Some(vec![SourcePatch::primary(link.source, Vec::new())]));
            }
        }
        if self.format() == Format::Markdown
            && !edit.replacement.contains('\n')
            && super::super::source_edit::complete_contributors(self.projection(), edit)?.range
                != edit.range
        {
            return Ok(None);
        }
        if let Some(patches) = self.markdown_rule_text_patches(edit)? {
            return Ok(Some(patches));
        }
        if self.format() == Format::Markdown && !edit.replacement.contains('\n') {
            let nearby = edit.range.start.saturating_sub(1)
                ..(edit.range.end + 1).min(self.projection().text_tree().byte_len());
            let styles = self.projection().style_spans_for_region(&nearby);
            let literal = styles.iter().any(|span| {
                span.range.start <= edit.range.start && edit.range.end <= span.range.end
                    && matches!(&span.application, StyleApplication::Automatic(id) if matches!(id.0.as_str(), "Markdown reference" | "Comment"))
            });
            let html = self
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| {
                    block.markdown_html
                        && block.range.start <= edit.range.start
                        && edit.range.end <= block.range.end
                });
            if literal || html {
                let range = if edit.range.is_empty() {
                    let at = super::super::source_edit::insertion_point(
                        self.projection(),
                        edit.range.start,
                        None,
                    )
                    .ok_or(DocumentError::AmbiguousProjection)?;
                    at..at
                } else {
                    self.projection()
                        .source_range(edit.range.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?
                };
                let outside_comment = edit.range.is_empty()
                    && styles.iter().any(|span| {
                        span.application == StyleApplication::Automatic("Comment".into())
                            && (span.range.start == edit.range.start
                                || span.range.end == edit.range.start
                                    && self
                                        .projection()
                                        .text_tree()
                                        .slice(span.range.clone())
                                        .is_ok_and(|text| text.ends_with("-->")))
                    });
                // Outside a trailing table comment, or when splitting its
                // delimiter, the insertion is raw HTML. Tabs and edge spaces
                // need references there. The intact body remains literal.
                let at = edit.range.start;
                let table_comment_edge = html
                    && edit.range.is_empty()
                    && styles.iter().any(|span| {
                        span.application == StyleApplication::Automatic("Comment".into())
                            && span.range.start <= at
                            && at <= span.range.end
                            && (at < span.range.start + 4 || at + 3 > span.range.end)
                            && span
                                .range
                                .start
                                .checked_sub(1)
                                .and_then(|before| self.projection().table_at(before))
                                .is_some_and(|grid| {
                                    grid.html.is_some() && grid.range.end + 1 == span.range.start
                                })
                    });
                let replacement = if table_comment_edge {
                    super::markdown_html_edit::literal_html(&edit.replacement, self.encoding())
                } else if outside_comment {
                    self.escape_markdown_source_text(range.start, &edit.replacement)?
                } else if html && !literal {
                    super::markdown_html_edit::literal_html(&edit.replacement, self.encoding())
                } else {
                    edit.replacement.clone()
                };
                return Ok(Some(vec![SourcePatch::primary(
                    range,
                    self.encoding().encode_fragment(&replacement)?,
                )]));
            }
        }
        if let Some(patches) = super::super::markdown_quotes::placeholder_insertion_patches(
            self,
            &edit.range,
            &edit.replacement,
        )? {
            return Ok(Some(patches));
        }
        if let Some(patches) = self.structural_text_patches(edit)? {
            return Ok(Some(patches));
        }
        if let Some(patches) =
            markdown_list_structure::empty_insertion_patches(self, &edit.range, &edit.replacement)?
        {
            return Ok(Some(patches));
        }
        if let Some(patches) = self.markdown_empty_heading_insertion_patches(edit)? {
            return Ok(Some(patches));
        }
        if let Some(payload) = payload {
            if let Some(patches) = markdown_list_structure::insertion_patches(self, payload)? {
                return Ok(Some(patches));
            }
        } else if let Some(patches) = markdown_list_structure::text_insertion_patches(self, edit)? {
            return Ok(Some(patches));
        }
        if let Some(patches) =
            super::super::markdown_code::patches(self, &edit.range, &edit.replacement)?
        {
            return patches
                .into_iter()
                .map(|(range, syntax)| {
                    self.encoding()
                        .encode_fragment(&syntax)
                        .map(|bytes| SourcePatch::primary(range, bytes))
                        .map_err(ModelTransactionError::from)
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Some);
        }
        let breaks = match payload {
            Some(payload) => std::borrow::Cow::Borrowed(payload.payload.break_offsets()),
            None if self.format() == Format::Markdown && edit.replacement.contains('\n') => {
                std::borrow::Cow::Owned(
                    edit.replacement
                        .match_indices('\n')
                        .map(|(at, _)| at)
                        .collect::<Vec<_>>(),
                )
            }
            None => std::borrow::Cow::Borrowed(&[][..]),
        };
        if let Some(patches) =
            self.markdown_retained_break_rewrite_patches(&edit.range, &edit.replacement, &breaks)?
        {
            return Ok(Some(patches));
        }
        if payload.is_none() || breaks.len() == edit.replacement.matches('\n').count() {
            if let Some(patches) = self.markdown_quote_insertion_patches(edit)? {
                return Ok(Some(patches));
            }
            if let Some(patches) = markdown_split::patches(self, &edit.range, &edit.replacement)? {
                return Ok(Some(patches));
            }
        }

        let source_range = if edit.range.is_empty() {
            let at = if self.format() == Format::Markdown && !edit.replacement.contains('\n') {
                // A formatted caret belongs to its visible line even when
                // its upstream side precedes hidden list or fence syntax.
                // Structural breaks retain the adapter's split-boundary rule.
                super::super::source_edit::document_insertion_point(
                    self,
                    edit.range.start,
                    affinity,
                )?
            } else {
                self.projection().source_insertion_point(
                    edit.range.start,
                    affinity != Some(BoundaryAffinity::Upstream),
                )
            }
            .ok_or(DocumentError::AmbiguousProjection)?;
            at..at
        } else {
            self.projection()
                .source_range(edit.range.clone())
                .ok_or(DocumentError::AmbiguousProjection)?
        };
        self.reject_unsafe_opaque_mapping(&edit.range, &source_range)?;
        let line_local = match payload {
            Some(_) => {
                breaks.is_empty()
                    && !(edit.range.is_empty() && affinity == Some(BoundaryAffinity::Upstream))
            }
            None => !edit.replacement.contains('\n'),
        };
        if self.format() == Format::Markdown && line_local {
            if let Some(patches) =
                self.markdown_line_local_text_rewrite_patches(&edit.range, &edit.replacement)?
            {
                return Ok(Some(patches));
            }
        }
        let in_code = self.format() == Format::Markdown
            && match affinity.filter(|_| edit.range.is_empty()) {
                Some(affinity) => self.is_code_at(edit.range.start, affinity)?,
                None => self
                    .projection()
                    .markdown_replacement_begins_in_code(&edit.range),
            };
        let syntax = if let Some(payload) = payload {
            if self.format() == Format::Markdown && !in_code && breaks.is_empty() {
                self.escape_markdown_source_text(source_range.start, &edit.replacement)?
            } else if self.format() == Format::Markdown && !in_code {
                self.markdown_payload_paragraph_syntax(source_range.start, &payload.payload)?
            } else {
                structured_payload_syntax(
                    &payload.payload,
                    self.format(),
                    in_code,
                    self.file_format(),
                    self.encoding(),
                )
            }
        } else {
            let syntax = match self.format() {
                Format::PlainText | Format::Code => edit.replacement.clone(),
                Format::Markdown if in_code && !edit.replacement.contains('`') => {
                    edit.replacement.clone()
                }
                Format::Markdown => self
                    .escape_markdown_source_text(source_range.start, &edit.replacement)?
                    .replace('\n', "\n\n"),
            };
            spell_logical_breaks(&syntax, self.file_format())
        };
        Ok(Some(vec![SourcePatch::primary(
            source_range,
            self.encoding().encode_fragment(&syntax)?,
        )]))
    }

    /// Literal paragraphs of a formatted payload with semantic breaks. Each
    /// break becomes a paragraph separator, and block syntax at the start of
    /// each paragraph stays literal. Whitespace is spelled as before, so
    /// whitespace-only paragraphs keep their dedicated clipboard handling.
    fn markdown_payload_paragraph_syntax(
        &self,
        source_at: usize,
        payload: &FormattedTextPayload,
    ) -> Result<String, DocumentError> {
        let text = payload.text();
        let separator = self.file_format().spelling().repeat(2);
        let ends = payload
            .break_offsets()
            .iter()
            .copied()
            .chain([text.len()])
            .collect::<Vec<_>>();
        let mut syntax = String::with_capacity(text.len() + 16);
        let mut start = 0;
        for (index, end) in ends.iter().copied().enumerate() {
            let segment = &text[start..end];
            if index == 0 {
                // Only a leading block marker needs the insertion point's
                // line context; other text keeps ordinary prose escaping.
                let body = segment.trim_start_matches([' ', '\t']);
                let digits = body.bytes().take_while(u8::is_ascii_digit).count();
                let marker = segment.len() - body.len() <= 3
                    && (body.starts_with(['-', '+', '='])
                        || (1..=9).contains(&digits)
                            && matches!(body.as_bytes().get(digits), Some(b'.' | b')')));
                syntax.push_str(&if marker {
                    self.escape_markdown_source_text(source_at, segment)?
                } else {
                    escape_markdown_prose_in_encoding(
                        self.autolink_prefix(source_at)?.as_deref(),
                        segment,
                        self.encoding(),
                    )
                });
            } else {
                syntax.push_str(&separator);
                super::protect_markdown_line_start(
                    &escape_markdown_prose_in_encoding(Some(""), segment, self.encoding()),
                    &mut syntax,
                );
            }
            start = end + 1;
        }
        Ok(syntax)
    }

    pub(super) fn preserve_markdown_edit_boundaries<'a>(
        &self,
        edits: &[TextEdit],
        paragraph_break_ranges: impl Iterator<Item = &'a Range<usize>>,
        patches: &mut Vec<SourcePatch>,
    ) -> Result<(), ModelTransactionError> {
        if self.format() == Format::Markdown {
            self.remove_deleted_reference_uses(edits, patches);
            if self.preserve_edited_reference_content(edits, patches)? {
                markdown_block_styles::preserve_deleted_boundary_spaces(self, edits, patches)?;
                markdown_block_styles::preserve_edited_paragraph_boundaries(self, edits, patches)?;
                markdown_block_styles::preserve_split_literals(self, edits, patches)?;
                markdown_block_styles::preserve_split_boundaries(
                    self,
                    paragraph_break_ranges,
                    patches,
                )?;
                markdown_block_styles::preserve_retained_literals(self, edits, patches)?;
                self.repair_markdown_reference_spaces(edits, patches)?;
                return Ok(());
            }
            if edits.iter().all(|edit| {
                self.projection()
                    .table_at(edit.range.start)
                    .is_some_and(|table| edit.range == table.range)
            }) {
                return Ok(());
            }
            if edits.iter().all(|edit| {
                self.projection()
                    .table_cell_at(edit.range.start)
                    .is_some_and(|(_, _, cell)| edit.range.end <= cell.range.end)
            }) {
                super::super::markdown_code::preserve_edited_inline_delimiters(
                    self, edits, patches,
                )?;
                markdown_split::remove_empty_emphasis(self, edits, patches)?;
                markdown_split::repair_flanking(self, edits, patches)?;
                return Ok(());
            }
            let mut is_definition = self.reference_definition_checks();
            if edits.iter().all(|edit| {
                !edit.replacement.contains('\n')
                    && self.projection().text_tree()
                        .all_chunks(&edit.range, |chunk| !chunk.contains('\n')) == Ok(true)
                    && self
                        .projection()
                        .style_spans_for_region(&edit.range)
                        .iter()
                        .any(|span| {
                            span.range.start <= edit.range.start
                                && edit.range.end <= span.range.end
                                && span.application
                                    == StyleApplication::Automatic("Markdown reference".into())
                                && matches!(is_definition(&span.range), Ok(true))
                        })
            }) {
                return Ok(());
            }
            markdown_block_styles::preserve_deleted_source_prefixes(self, edits, patches)?;
            super::super::markdown_code::preserve_edited_inline_delimiters(self, edits, patches)?;
            markdown_split::remove_empty_emphasis(self, edits, patches)?;
            markdown_block_styles::preserve_empty_continuation_paragraphs(self, edits, patches)?;
            markdown_block_styles::remove_empty_continuation_prefixes(self, edits, patches)?;
            markdown_block_styles::preserve_deleted_boundary_spaces(self, edits, patches)?;
            markdown_block_styles::preserve_deleted_source_prefixes(self, edits, patches)?;
            markdown_block_styles::preserve_join_boundaries(self, edits, patches)?;
            markdown_block_styles::preserve_edited_paragraph_boundaries(self, edits, patches)?;
            markdown_block_styles::preserve_split_literals(self, edits, patches)?;
            markdown_block_styles::preserve_split_boundaries(
                self,
                paragraph_break_ranges,
                patches,
            )?;
            markdown_block_styles::preserve_retained_literals(self, edits, patches)?;
            markdown_split::repair_flanking(self, edits, patches)?;
            self.repair_markdown_authored_spaces(edits, patches)?;
            self.repair_markdown_reference_spaces(edits, patches)?;
            markdown_list_structure::preserve_empty_item_boundaries(self, edits, patches)?;
        }
        Ok(())
    }

    /// Adjacent structural edits can share closing syntax. Compose them on an
    /// immutable scratch document, preparing whitespace before joins, then publish using
    /// the original logical edits. No intermediate state reaches history/views.
    pub(super) fn prepare_structural_text_batch(
        &self,
        edits: &[TextEdit],
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if !self.format().is_markdown()
            || edits.len() < 2
            || !edits.iter().any(|edit| {
                !super::super::edit_boundary::merged_paragraphs(self, &edit.range).is_empty()
            })
        {
            return Ok(None);
        }
        let mut scratch = self.scratch_document();
        let mut sources = replacement::PatchComposition::new(self.source_byte_len());
        let is_structural = |edit: &TextEdit| {
            !super::super::edit_boundary::merged_paragraphs(self, &edit.range).is_empty()
        };
        let ordered = edits
            .iter()
            .rev()
            .filter(|edit| !is_structural(edit))
            .chain(edits.iter().rev().filter(|edit| is_structural(edit)));
        let mut map = PositionMap::identity(
            self.id(),
            super::super::PositionDomain::FormattedText,
            self.revision(),
            self.projection().text_tree().byte_len(),
        );
        for original in ordered {
            let rebase = |at, association| -> Result<usize, ModelTransactionError> {
                Ok(map
                    .map_text_point(
                        self.text_point(at)?,
                        association,
                        BoundaryAffinity::Downstream,
                        DeletionRecovery::PreferFollowingThenPreceding,
                    )?
                    .value()
                    .ok_or(DocumentError::AmbiguousProjection)?
                    .offset())
            };
            let mut edit = original.clone();
            edit.range = if original.range.is_empty() {
                // A point has one association. Empty edits sort before a
                // replacement at the same start, even when prepared later.
                let at = rebase(original.range.start, Association::BeforeInsertion)?;
                at..at
            } else {
                rebase(original.range.start, Association::AfterInsertion)?
                    ..rebase(original.range.end, Association::BeforeInsertion)?
            };
            // Whitespace support is applied before removing structural scopes,
            // so no intermediate paragraph loses an exposed boundary space.
            // These edits are already normalized against the complete batch.
            let patches = scratch.structural_text_patches(&edit)?;
            let prepared = scratch.prepare_text_edits_with_patches(vec![edit], patches)?;
            for patch in prepared.summary.source_patches.iter().rev() {
                sources.splice(patch.range(), patch.replacement());
            }
            map = map.then(prepared.text_position_map())?;
            scratch.commit_model_transaction(prepared)?;
        }
        self.prepare_text_edits_with_patches(edits.to_vec(), Some(sources.source_patches()))
            .map(Some)
    }

    /// Rich fragments can supply their own inline syntax after the selection's
    /// structural boundaries have been removed by the same deletion policy.
    pub(super) fn prepare_structural_replacement(
        &self,
        range: Range<usize>,
        text: &str,
        insert: impl FnOnce(&Document, usize) -> Result<PreparedModelTransaction, ModelTransactionError>,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if super::super::edit_boundary::merged_paragraphs(self, &range).is_empty() {
            return Ok(None);
        }
        let mut scratch = self.scratch_document();
        let deleted = scratch.prepare_text_edits(vec![TextEdit::new(range.clone(), "")])?;
        let at = deleted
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
        let mut sources = replacement::PatchComposition::new(self.source_byte_len());
        for patch in deleted.summary.source_patches.iter().rev() {
            sources.splice(patch.range(), patch.replacement());
        }
        scratch.commit_model_transaction(deleted)?;
        let inserted = insert(&scratch, at)?;
        for patch in inserted.summary.source_patches.iter().rev() {
            sources.splice(patch.range(), patch.replacement());
        }
        scratch.commit_model_transaction(inserted)?;
        self.prepare_text_edits_with_patches(
            vec![TextEdit::new(range, text)],
            Some(sources.source_patches()),
        )
        .map(Some)
    }

    pub(super) fn structural_text_patches(
        &self,
        edit: &TextEdit,
    ) -> Result<Option<Vec<SourcePatch>>, DocumentError> {
        if edit.range.is_empty() {
            return Ok(None);
        }
        if self.format() == Format::Markdown {
            if let Some(patches) =
                markdown_list_structure::joining_patches(self, &edit.range, &edit.replacement)?
            {
                return Ok(Some(patches));
            }
            return if edit.replacement.is_empty() {
                markdown_list_structure::deletion_patches(self, &edit.range, false)
            } else {
                Ok(None)
            };
        }
        Ok(None)
    }
}
