//! Insert and Replace key handling, line breaks and deletions.
use super::paragraph_input::continue_list_with_cursor;
use super::typing::replacement_payload_end;
use super::*;

impl CommandInterpreter {
    pub(super) fn code_enter_context(&self, document: &Document) -> CodeEnterContext {
        let in_code = document.preview_code_language(self.cursor).is_some();
        CodeEnterContext {
            indented_start: in_code
                .then(|| document.preview_code_block_kind(self.cursor))
                .flatten()
                .and_then(|(start, fenced)| (!fenced).then_some(start)),
        }
    }

    /// Enter on a blank last row of indented code fences the block,
    /// which leaving Insert undoes when it can.
    pub(super) fn after_code_enter(
        &mut self,
        document: &mut Document,
        before: CodeEnterContext,
        result: &Result<CommandOutput, DocumentError>,
    ) {
        if result.is_err() {
            return;
        }
        if let Some(start) = before
            .indented_start
            .filter(|start| document.preview_code_block_kind(self.cursor) == Some((*start, true)))
        {
            if let Some(session) = self.insert_session.as_mut() {
                session.indented_code_fence = Some(start);
            }
        }
    }

    /// Return a supporting fence from this Insert to indented code. It must
    /// still own the caret and start where the indented block did.
    pub(super) fn restore_indented_code_fence(
        &mut self,
        document: &mut Document,
    ) -> Result<bool, DocumentError> {
        let Some(start) = self
            .insert_session
            .as_ref()
            .and_then(|session| session.indented_code_fence)
        else {
            return Ok(false);
        };
        if document.preview_code_block_kind(self.cursor) != Some((start, true)) {
            return Ok(false);
        }
        let Some(prepared) = document
            .prepare_indented_code_restoration(start)
            .map_err(command_document_error)?
        else {
            return Ok(false);
        };
        document
            .commit_model_transaction(prepared)
            .map_err(command_document_error)?;
        Ok(true)
    }

    fn edit_mode_enter(&mut self, document: &mut Document) -> Result<CommandOutput, DocumentError> {
        self.invalidate_replace_restoration();
        if self.mode == Mode::Insert {
            if let Some(edit) = if document.format().is_code() {
                None
            } else {
                document.list_enter_edit(self.cursor)?
            } {
                if document.format().is_markdown() {
                    // A quoted code block continues its container here;
                    // autoindent follows once the new line exists.
                    let code_indent = self
                        .literal_indentation_at(document, self.cursor..self.cursor)
                        .then(|| self.continuation_indent(document, self.cursor, false, false));
                    if code_indent.is_some() {
                        self.cleanup_generated_indent(document)?;
                    }
                    let floor = self
                        .insert_session
                        .as_ref()
                        .map(|session| session.unit_floor);
                    let restore_split = document.format() == Format::Markdown
                        && document
                            .projection()
                            .blocks_for_region(&(self.cursor..self.cursor))
                            .iter()
                            .any(|block| {
                                block.heading_split_level(self.cursor).is_some()
                                    || block.quote_depth == 0
                                        && !matches!(
                                            block.kind,
                                            crate::document::BlockKind::ListItem { .. }
                                        )
                            });
                    let (cursor, floor, record) =
                        continue_list_with_cursor(document, self.cursor, floor, restore_split)?;
                    self.cursor = cursor;
                    if let (Some(session), Some(floor)) = (self.insert_session.as_mut(), floor) {
                        session.unit_floor = floor;
                        if let Some(record) = record {
                            session.replace_journal.push(ReplaceJournalEntry {
                                autoindent: false,
                                start: record.before_cursor,
                                inserted: record.inserted.clone(),
                                original: record.original.clone(),
                                source_record: Some(record),
                            });
                        }
                    }
                    if let Some(prefix) = code_indent {
                        self.insert_code_enter_indent(document, prefix)?;
                    }
                } else if edit.range.is_empty() {
                    let value = RegisterValue::characterwise(&edit.replacement);
                    let payload = FormattedTextPayload::new(
                        &document.hard_line_snapshot(),
                        &edit.replacement,
                        value.hard_break_offsets().to_vec(),
                    )
                    .expect("list Enter carries one explicit semantic break");
                    document.insert_formatted_payload(self.cursor, payload)?;
                } else {
                    document.replace(edit.range.clone(), &edit.replacement)?;
                }
                if !document.format().is_markdown() {
                    self.cursor = edit.range.start + edit.replacement.len();
                }
                if let Some(session) = self.insert_session.as_mut() {
                    session.record_inserted(
                        &RegisterValue::characterwise(&edit.replacement),
                        Some(EditSessionStep::ListEnter),
                    );
                }
                Ok(CommandOutput {
                    document_changed: true,
                    cursor_moved: true,
                    ..CommandOutput::complete()
                })
            } else {
                self.insert_indented_break(document)
            }
        } else {
            self.insert_indented_break(document)
        }
    }

    pub(super) fn handle_edit_mode_key(
        &mut self,
        document: &mut Document,
        key: Key,
    ) -> Result<CommandOutput, DocumentError> {
        if self.visual_block_insert.is_some() {
            return self.handle_visual_block_insert_key(document, key);
        }
        if matches!(key, Key::Escape | Key::Ctrl('[')) {
            return self.finish_insert(document);
        }
        if self.register_pending {
            self.register_pending = false;
            let Key::Char(name) = key else {
                return Ok(CommandOutput::unsupported("Ctrl-R expects a register"));
            };
            if name == '=' && self.expression_input.is_none() {
                return Ok(self.begin_expression_register(None));
            }
            if !is_valid_register(name) {
                return Ok(CommandOutput::unsupported("invalid register"));
            }
            let value = match self.require_register_value(document, name) {
                Ok(value) => value,
                Err(output) => return Ok(output),
            };
            if self
                .insert_session
                .as_ref()
                .is_some_and(|session| session.source_destination.is_some())
            {
                return self.insert_register_payload(document, &value);
            }
            let snapshot = document.hard_line_snapshot();
            let edit_end = if self.mode == Mode::Replace {
                replacement_payload_end(&snapshot, self.cursor, &value)
            } else {
                self.cursor
            };
            let assisted = self.assist_typing_input_payload(
                document,
                self.cursor..edit_end,
                self.insertion_boundary_affinity(),
                &value,
            )?;
            let payload = FormattedTextPayload::new(
                &snapshot,
                assisted.text.clone(),
                assisted.hard_break_offsets().to_vec(),
            )
            .expect("register values carry validated semantic-break offsets");
            let request = FormattedPayloadEditRequest::new(
                document.id(),
                document.revision(),
                vec![FormattedPayloadEdit::new(
                    self.cursor..edit_end,
                    payload.clone(),
                )],
            );
            // Reverse projection is fallible. Validate the complete paste
            // before closing the surrounding typed-text unit so rejection
            // cannot introduce an otherwise invisible undo boundary.
            let private = if self.mode == Mode::Insert {
                assisted
                    .clipboard_fragment()
                    .map(|fragment| {
                        document.prepare_clipboard_fragment(
                            self.cursor..edit_end,
                            fragment,
                            &assisted.text,
                        )
                    })
                    .transpose()
                    .map_err(command_document_error)?
                    .flatten()
            } else {
                None
            };
            if private.is_none() {
                document
                    .prepare_formatted_payload_request(request)
                    .map_err(command_document_error)?;
            }
            self.invalidate_replace_restoration();
            document.end_edit_group();
            document.begin_edit_group();
            let output = if self.mode == Mode::Replace {
                self.replace_register_payload(document, &value)?
            } else {
                self.insert_register_payload(document, &value)?
            };
            document.end_edit_group();
            document.begin_edit_group();
            if let Some(session) = self.insert_session.as_mut() {
                session.unit_floor = self.cursor;
            }
            return Ok(output);
        }
        if matches!(
            key,
            Key::Backspace | Key::BackTab | Key::Ctrl('w' | 'W' | 'u' | 'U' | 'd' | 'D')
        ) {
            self.retire_source_destination_at_floor(document)?;
        }
        if self
            .insert_session
            .as_ref()
            .is_some_and(|session| session.source_destination.is_some())
        {
            if matches!(key, Key::Enter | Key::ShiftEnter) {
                return self.insert_hidden_source_break(document);
            }
            if key == Key::Tab {
                return self
                    .insert_hidden_source_payload(document, &RegisterValue::characterwise("\t"));
            }
            if matches!(key, Key::Ctrl('t' | 'T')) {
                return self.insert_hidden_source_payload(
                    document,
                    &RegisterValue::characterwise(
                        " ".repeat(self.indentation_options().shift_width()),
                    ),
                );
            }
            if matches!(
                key,
                Key::BackTab | Key::Ctrl('w' | 'W' | 'u' | 'U' | 'd' | 'D')
            ) {
                return self.edit_mode_backspace(document);
            }
        }
        if key != Key::Backspace {
            if let Some(request) = self.paragraph_key_request(document, key)? {
                let before = (key == Key::Enter).then(|| self.code_enter_context(document));
                let result = self.apply_paragraph_key(document, key, request);
                if let Some(before) = before {
                    self.after_code_enter(document, before, &result);
                }
                return result;
            }
        }
        match key {
            Key::Backspace => self.edit_mode_backspace(document),
            Key::Delete => self.edit_mode_delete(document),
            Key::Enter => {
                let before = self.code_enter_context(document);
                let result = self.edit_mode_enter(document);
                self.after_code_enter(document, before, &result);
                result
            }
            Key::Tab | Key::BackTab => self.insert_tab(document),
            Key::Ctrl('t' | 'T') => self.insert_shift(document, false),
            Key::Ctrl('g' | 'G') => {
                self.insert_controls.g_pending = true;
                Ok(CommandOutput::pending())
            }
            Key::Ctrl('e' | 'E') => self.copy_adjacent_character(document, true),
            Key::Ctrl('y' | 'Y') => self.copy_adjacent_character(document, false),
            Key::Ctrl('d' | 'D') => self.insert_shift(document, true),
            Key::Ctrl('r' | 'R') => {
                self.register_pending = true;
                Ok(CommandOutput::pending())
            }
            Key::Ctrl('w' | 'W') => {
                self.insert_delete_motion(document, EditSessionStep::DeleteWord)
            }
            Key::Ctrl('u' | 'U') => {
                self.insert_delete_motion(document, EditSessionStep::DeleteToLineStart)
            }
            Key::Ctrl('o' | 'O') => {
                self.retire_source_destination();
                self.insert_controls = Default::default();
                document.end_edit_group();
                self.invalidate_replace_restoration();
                self.publish_insert_repeat_before_normal_command();
                self.publish_last_insert_fragment();
                let placement = if self.mode == Mode::Replace {
                    InsertPlacement::Replace
                } else {
                    InsertPlacement::Before
                };
                if let Some(session) = self.insert_session.as_mut() {
                    session.placement = placement;
                    session.repeat_program = Some(EditSessionProgram::default());
                    session.last_inserted = RegisterValue::characterwise("");
                    session.preserve_normal_repeat = false;
                }
                let return_mode = self.mode;
                self.mode = Mode::Normal;
                self.marks.insert('^', self.cursor);
                self.cursor = normalize_normal_cursor_document(
                    document,
                    &document.hard_line_snapshot(),
                    self.cursor,
                );
                self.insert_normal_once = Some(return_mode);
                self.ctrl_o_just_started = true;
                Ok(CommandOutput {
                    mode_changed: true,
                    cursor_moved: true,
                    ..CommandOutput::complete()
                })
            }
            Key::Char(character) => {
                if self.mode == Mode::Insert {
                    if let Some(output) = self.close_generated_comment(document, character)? {
                        return Ok(output);
                    }
                }
                if self.mode == Mode::Insert {
                    self.insert_text(document, &character.to_string())
                } else {
                    self.replace_text(document, &character.to_string())
                }
            }
            Key::Left
            | Key::Right
            | Key::Up
            | Key::Down
            | Key::Home
            | Key::End
            | Key::DocumentStart
            | Key::DocumentEnd
            | Key::WordLeft
            | Key::WordRight
            | Key::ParagraphStart
            | Key::ParagraphEnd
            | Key::NextParagraph => {
                if let Some(output) = self.join_insert_horizontal_move(document, key) {
                    return Ok(output);
                }
                document.end_edit_group();
                self.invalidate_replace_restoration();
                self.publish_last_insert_fragment();
                let placement = if self.mode == Mode::Replace {
                    InsertPlacement::Replace
                } else {
                    InsertPlacement::Before
                };
                if let Some(session) = self.insert_session.as_mut() {
                    session.placement = placement;
                    session.repeat_program = Some(EditSessionProgram::default());
                    session.last_inserted = RegisterValue::characterwise("");
                    session.preserve_normal_repeat = false;
                }
                let mut output = if matches!(key, Key::DocumentStart | Key::DocumentEnd) {
                    self.move_to_document_edge(document, key == Key::DocumentEnd)
                } else if matches!(
                    key,
                    Key::ParagraphStart | Key::ParagraphEnd | Key::NextParagraph
                ) {
                    self.move_paragraph_boundary(document, key)?
                } else if matches!(key, Key::Home | Key::End) {
                    self.move_edit_line_edge(document, key == Key::End)?
                } else {
                    let motion = match key {
                        Key::Left => Motion::InsertionHorizontal(-1),
                        Key::Right => Motion::InsertionHorizontal(1),
                        Key::WordLeft => Motion::WordBackward(false),
                        Key::WordRight => Motion::WordForward(false),
                        Key::Up => Motion::Vertical(-1),
                        Key::Down => Motion::Vertical(1),
                        _ => unreachable!(),
                    };
                    self.move_cursor(document, motion, 1)
                };
                document.begin_edit_group();
                if let Some(session) = self.insert_session.as_mut() {
                    session.unit_floor = self.cursor;
                }
                output.status = CommandStatus::Complete;
                Ok(output)
            }
            Key::PageUp | Key::PageDown => Ok(layout_required("page motion")),
            _ => Ok(CommandOutput::unsupported(format!("edit-mode key {key:?}"))),
        }
    }

    pub(super) fn insert_delete_motion_range(
        &self,
        document: &Document,
        step: &EditSessionStep,
    ) -> Result<Range<usize>, String> {
        let snapshot = document.hard_line_snapshot();
        let line = snapshot
            .line_at_offset(self.cursor)
            .expect("an edit caret resolves to one hard line")
            .content_range();
        if self.cursor == line.start {
            return Ok(snapshot
                .previous_grapheme_boundary(self.cursor)
                .unwrap_or(self.cursor)..self.cursor);
        }
        let (name, range) = match step {
            EditSessionStep::DeleteWord => (
                "Ctrl-W",
                ctrl_w_delete_range_snapshot(
                    &snapshot,
                    line,
                    self.cursor,
                    self.vim_options.keywords(),
                ),
            ),
            EditSessionStep::DeleteToLineStart => {
                let floor = self
                    .insert_session
                    .as_ref()
                    .map_or(line.start, |session| session.unit_floor);
                (
                    "Ctrl-U",
                    ctrl_u_delete_range_since_snapshot(&snapshot, line, self.cursor, floor),
                )
            }
            _ => unreachable!("only Insert-mode delete motions use this resolver"),
        };
        range
            .map(|mut range| {
                if let Some(session) = &self.insert_session {
                    if range.start < session.unit_floor && session.unit_floor < self.cursor {
                        range.start = session.unit_floor;
                    }
                }
                range
            })
            .map_err(|error| format!("Insert {name} motion failed: {error:?}"))
    }

    pub(super) fn insert_delete_motion(
        &mut self,
        document: &mut Document,
        step: EditSessionStep,
    ) -> Result<CommandOutput, DocumentError> {
        if self.mode == Mode::Replace {
            return self.replace_delete_motion(document, step);
        }
        self.invalidate_replace_restoration();
        match self.insert_delete_motion_range(document, &step) {
            Ok(range) => self.delete_insert_mode_range(document, range, step),
            Err(message) => Ok(CommandOutput::error(message)),
        }
    }

    fn delete_insert_mode_range(
        &mut self,
        document: &mut Document,
        range: Range<usize>,
        step: EditSessionStep,
    ) -> Result<CommandOutput, DocumentError> {
        self.invalidate_replace_restoration();
        if range.is_empty() {
            return Ok(CommandOutput::complete());
        }
        let removed = document
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let cursor = delete_with_cursor(document, range)?;
        self.cursor = cursor;
        if let Some(session) = self.insert_session.as_mut() {
            session.unit_floor = session.unit_floor.min(self.cursor);
            session.record_deleted(&removed, step);
        }
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn edit_mode_backspace(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandOutput, DocumentError> {
        self.retire_source_destination_at_floor(document)?;
        if let Some(at) = self.pending_source_destination(document)? {
            let floor = self
                .insert_session
                .as_ref()
                .and_then(|session| session.source_floor)
                .ok_or(DocumentError::AmbiguousProjection)?;
            if floor.revision() != document.revision() {
                return Err(DocumentError::WrongSnapshot {
                    expected: floor.revision(),
                    actual: document.revision(),
                });
            }
            if at.offset() <= floor.offset() {
                return Ok(CommandOutput::complete());
            }
            let index = document
                .physical_line_index_at_source(at.offset())?
                .saturating_sub(1);
            let (_, previous_content) = document.physical_line_ranges(index)?;
            let start = previous_content.end.max(floor.offset());
            if start >= at.offset() {
                return Ok(CommandOutput::complete());
            }
            return self.commit_hidden_source_edit(
                document,
                start..at.offset(),
                "",
                EditSessionStep::Backspace,
            );
        }
        if self.mode == Mode::Replace
            || self.mode == Mode::Insert
                && self
                    .insert_session
                    .as_ref()
                    .and_then(|session| session.replace_journal.last())
                    .is_some_and(|entry| {
                        entry.source_record.is_some() && entry.frontier() == Some(self.cursor)
                    })
        {
            let journal_entry = self
                .insert_session
                .as_ref()
                .and_then(|session| session.replace_journal.last())
                .filter(|entry| entry.frontier() == Some(self.cursor))
                .cloned();
            if let Some(entry) = journal_entry {
                if entry.autoindent {
                    let mode = self.mode;
                    self.mode = Mode::Insert;
                    let result = self.soft_tab_backspace(document);
                    self.mode = mode;
                    if let Some(output) = result? {
                        let retained = document
                            .hard_line_snapshot()
                            .slice_utf8(entry.start..self.cursor)
                            .expect("retained generated indentation");
                        if let Some(session) = self.insert_session.as_mut() {
                            if retained.is_empty() {
                                session.replace_journal.pop();
                            } else if let Some(entry) = session.replace_journal.last_mut() {
                                entry.inserted = retained;
                            }
                        }
                        return Ok(output);
                    }
                }
                let before = document.revision();
                if let Some(record) = &entry.source_record {
                    document
                        .restore_recorded_replacement(&record.restoration)
                        .map_err(command_document_error)?;
                } else {
                    document.replace(
                        entry.start..self.cursor,
                        entry.original.as_deref().unwrap_or(""),
                    )?;
                }
                self.cursor = entry.start;
                if let Some(session) = self.insert_session.as_mut() {
                    session.replace_journal.pop();
                    if let Some(previous) = session
                        .replace_journal
                        .last_mut()
                        .and_then(|entry| entry.source_record.as_mut())
                    {
                        previous
                            .restoration
                            .after_newer_frontier_restored(document.revision());
                    }
                    session.record_deleted(&entry.inserted, EditSessionStep::Backspace);
                }
                return Ok(CommandOutput {
                    document_changed: document.revision() != before,
                    cursor_moved: true,
                    ..CommandOutput::complete()
                });
            }
            self.invalidate_replace_restoration();
            let before = self.cursor;
            self.cursor = document
                .hard_line_snapshot()
                .previous_grapheme_boundary(before)
                .unwrap_or(before);
            if self.cursor != before {
                if let Some(session) = self.insert_session.as_mut() {
                    session.record_step(EditSessionStep::Backspace);
                }
            }
            return Ok(CommandOutput {
                cursor_moved: self.cursor != before,
                ..CommandOutput::complete()
            });
        }
        if let Some(request) = self.paragraph_key_request(document, Key::Backspace)? {
            return self.apply_paragraph_key(document, Key::Backspace, request);
        }
        if let Some(output) = self.soft_tab_backspace(document)? {
            return Ok(output);
        }
        let Some(start) = document
            .hard_line_snapshot()
            .previous_grapheme_boundary(self.cursor)
        else {
            return Ok(CommandOutput::complete());
        };
        let removed = document
            .hard_line_snapshot()
            .slice_utf8(start..self.cursor)
            .expect("validated backspace range");
        let cursor = delete_with_cursor(document, start..self.cursor)?;
        self.cursor = cursor;
        if let Some(session) = self.insert_session.as_mut() {
            session.record_deleted(&removed, EditSessionStep::Backspace);
        }
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn edit_mode_delete(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandOutput, DocumentError> {
        if let Some(at) = self.pending_source_destination(document)? {
            if let Some(range) = document.hidden_source_forward_deletion_range(at)? {
                return self.commit_hidden_source_edit(
                    document,
                    range,
                    "",
                    EditSessionStep::Delete,
                );
            }
            return Ok(CommandOutput::complete());
        }
        self.invalidate_replace_restoration();
        let Some(end) = edit_mode_forward_delete_end(document, self.cursor) else {
            if let Some(session) = self.insert_session.as_mut() {
                session.record_step(EditSessionStep::Delete);
            }
            return Ok(CommandOutput::complete());
        };
        let cursor = delete_with_cursor(document, self.cursor..end)?;
        self.cursor = cursor;
        if let Some(session) = self.insert_session.as_mut() {
            session.record_step(EditSessionStep::Delete);
        }
        Ok(CommandOutput {
            document_changed: true,
            ..CommandOutput::complete()
        })
    }
}

fn edit_mode_forward_delete_end(document: &Document, cursor: usize) -> Option<usize> {
    let lines = document.hard_line_snapshot();
    let end = lines.next_grapheme_boundary(cursor)?;
    // A final file delimiter terminates its last line; it does not expose
    // another line for forward Delete to join at EOF. Explicit Markdown
    // paragraph boundaries remain addressable and keep their structural rule.
    if end == document.projection().text_tree().byte_len()
        && document.addressable_hard_line_count() < lines.line_count()
    {
        None
    } else {
        Some(end)
    }
}
