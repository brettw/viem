//! Enter and finish Insert sessions and replay their recorded edits.
use super::paragraph_input::prepare_open_line_with_cursor;
use super::repetition::TextRepetitionError;
use super::*;

impl CommandInterpreter {
    pub(super) fn enter_insert(
        &mut self,
        document: &mut Document,
        placement: InsertPlacement,
        entry_count: usize,
    ) -> CommandOutput {
        if !document.is_modifiable() {
            return CommandOutput::not_modifiable();
        }
        if entry_count > isize::MAX as usize {
            return repetition_too_large(entry_count);
        }
        let source_destination = if matches!(
            placement,
            InsertPlacement::Before
                | InsertPlacement::After
                | InsertPlacement::LineStart
                | InsertPlacement::LineColumnOne
                | InsertPlacement::LineEnd
                | InsertPlacement::Replace
        ) {
            self.retained_physical_cursor_source(document).filter(|at| {
                document
                    .source_insertion_requires_materialization(*at)
                    .unwrap_or(false)
            })
        } else {
            None
        };
        // A named menu choice in Normal mode targets the next typing session.
        // Keep its sparse direct overrides separate from the named identity.
        if self.typing_style.named.is_none() {
            self.retire_typing_context();
        }
        let lines = document.hard_line_snapshot();
        self.cursor = match placement {
            InsertPlacement::Before => self.cursor,
            InsertPlacement::After => lines
                .grapheme_range_at(self.cursor)
                .filter(|range| !is_hard_line_separator(&lines, range))
                .map_or(self.cursor, |range| range.end),
            InsertPlacement::LineStart => self
                .mode_line_insertion(document, false, true)
                .unwrap_or_else(|| {
                    if self.literal_indentation(document) {
                        let line = lines
                            .line_at_offset(self.cursor)
                            .expect("valid insertion line")
                            .content_range();
                        let text = lines
                            .slice_utf8(line.clone())
                            .expect("valid insertion line");
                        line.start + crate::document::leading_whitespace_len(&text)
                    } else {
                        first_nonblank_document(document, &lines, self.cursor)
                    }
                }),
            InsertPlacement::LineColumnOne => self
                .mode_line_insertion(document, false, false)
                .unwrap_or_else(|| line_start(&lines, self.cursor)),
            InsertPlacement::LineEnd => self
                .mode_line_insertion(document, true, false)
                .unwrap_or_else(|| line_end(&lines, self.cursor)),
            InsertPlacement::Replace => self.cursor,
            InsertPlacement::OpenBelow | InsertPlacement::OpenAbove => self.cursor,
        };
        self.mode = if placement == InsertPlacement::Replace {
            Mode::Replace
        } else {
            Mode::Insert
        };
        self.start_insert_session(placement, entry_count, source_destination);
        document.begin_edit_group();
        CommandOutput {
            mode_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn start_insert_session(
        &mut self,
        placement: InsertPlacement,
        entry_count: usize,
        source_destination: Option<crate::document::SourcePoint>,
    ) {
        let mut program = EditSessionProgram::default();
        if !self.typing_style.is_empty() {
            program.push(EditSessionStep::TypingStyle(self.typing_style.for_repeat()));
        }
        self.insert_session = Some(InsertSession {
            placement,
            repeat_program: Some(program),
            last_inserted: RegisterValue::characterwise(""),
            entry_count,
            replaying_program: false,
            preserve_normal_repeat: false,
            unit_floor: self.cursor,
            source_destination,
            source_floor: source_destination,
            repeat_operator: None,
            repeat_visual_operator: None,
            replace_journal: Vec::new(),
            indented_code_fence: None,
            table_exit: None,
        });
    }

    pub(super) fn validate_edit_session_encoding(
        document: &Document,
        program: &EditSessionProgram,
    ) -> Result<(), DocumentError> {
        for step in &program.steps {
            if let EditSessionStep::LiteralText(value) | EditSessionStep::CopiedCharacter(value) =
                step
            {
                document.encoding().encode_fragment(value)?;
            }
            if let EditSessionStep::Text(value) = step {
                // Encoding failure is deterministic and must be discovered
                // before an earlier semantic step can mutate the document.
                document.encoding().encode_fragment(&value.text)?;
            }
        }
        Ok(())
    }

    pub(super) fn validate_edit_session_repetition(
        program: &EditSessionProgram,
        iterations: usize,
        opens_line_per_iteration: bool,
    ) -> Result<(), TextRepetitionError> {
        let steps_per_iteration = program
            .steps
            .len()
            .checked_add(usize::from(opens_line_per_iteration))
            .ok_or_else(|| TextRepetitionError::new(iterations))?;
        let total_steps = steps_per_iteration
            .checked_mul(iterations)
            .ok_or_else(|| TextRepetitionError::new(iterations))?;
        if total_steps > MACRO_REPLAY_EVENT_LIMIT {
            return Err(TextRepetitionError::new(iterations));
        }
        let text_bytes = program.steps.iter().try_fold(0usize, |total, step| {
            let length = match step {
                EditSessionStep::Text(value) => value.text.len(),
                EditSessionStep::LiteralText(value) | EditSessionStep::CopiedCharacter(value) => {
                    value.len()
                }
                _ => 0,
            };
            total.checked_add(length)
        });
        let bytes_per_iteration = text_bytes
            .and_then(|bytes| bytes.checked_add(usize::from(opens_line_per_iteration)))
            .ok_or_else(|| TextRepetitionError::new(iterations))?;
        let total_bytes = bytes_per_iteration
            .checked_mul(iterations)
            .ok_or_else(|| TextRepetitionError::new(iterations))?;
        if total_bytes > isize::MAX as usize {
            return Err(TextRepetitionError::new(iterations));
        }
        Ok(())
    }

    pub(super) fn replay_edit_session_program(
        &mut self,
        document: &mut Document,
        program: &EditSessionProgram,
        iterations: usize,
        open_line_before_first: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let opens_lines = self.insert_session.as_ref().is_some_and(|session| {
            matches!(
                session.placement,
                InsertPlacement::OpenBelow | InsertPlacement::OpenAbove
            )
        });
        Self::validate_edit_session_encoding(document, program)?;
        if let Err(error) = Self::validate_edit_session_repetition(program, iterations, opens_lines)
        {
            return Ok(error.into_command_output());
        }
        if program.steps.is_empty() && !opens_lines {
            return Ok(CommandOutput::complete());
        }
        if let Some(session) = self.insert_session.as_mut() {
            session.replaying_program = true;
        }
        let result = (|| {
            let mut output = CommandOutput::complete();
            for iteration in 0..iterations {
                if opens_lines && (open_line_before_first || iteration > 0) {
                    let mut prefix = self.continuation_indent(document, self.cursor, true, false);
                    self.cleanup_generated_indent(document)?;
                    if self.line_mode == LineMode::PhysicalSource && !document.format().is_literal()
                    {
                        let lines = document.hard_line_snapshot();
                        let payload = FormattedTextPayload::new(&lines, "\n", vec![0])
                            .expect("a repeated open-line separator is a semantic hard break");
                        document.insert_formatted_payload(self.cursor, payload)?;
                        self.cursor += 1;
                    } else {
                        let (prepared, cursor) = prepare_open_line_with_cursor(
                            document,
                            self.cursor,
                            self.cursor,
                            true,
                        )?;
                        document
                            .commit_model_transaction(prepared)
                            .map_err(command_document_error)?;
                        self.cursor = cursor;
                    }
                    if line_start(&document.hard_line_snapshot(), self.cursor) != self.cursor {
                        prefix = indentation::GeneratedPrefix::default();
                    }
                    if !prefix.text.is_empty() {
                        document.insert(self.cursor, &prefix.text)?;
                        self.cursor += prefix.text.len();
                    }
                    self.capture_generated_indent(document, prefix);
                    output.merge(CommandOutput {
                        document_changed: true,
                        cursor_moved: true,
                        ..CommandOutput::complete()
                    });
                }
                for step in &program.steps {
                    let next = match step {
                        EditSessionStep::CopiedCharacter(value) => {
                            self.insert_copied_character(document, value)?
                        }
                        EditSessionStep::UndoBreak => CommandOutput::complete(),
                        EditSessionStep::JoinedHorizontalMove(direction) => {
                            self.move_joined_insert_horizontal(document, *direction)
                        }
                        EditSessionStep::LiteralText(value) => {
                            self.insert_quoted_text(document, value)?
                        }
                        EditSessionStep::TypingStyle(value) => {
                            let inherited = self.typing_style.inherited.take();
                            self.typing_style = typing_style::TypingStyle {
                                inherited,
                                ..Default::default()
                            };
                            if let Some(named) = &value.named {
                                self.set_typing_named_style(document, named.clone())?;
                            }
                            self.set_typing_properties(document, value.values.clone())?;
                            self.typing_style.link_disabled = value.link_disabled;
                            CommandOutput::complete()
                        }
                        EditSessionStep::Text(value) if self.mode == Mode::Insert => {
                            self.insert_register_payload(document, value)?
                        }
                        EditSessionStep::Text(value) => {
                            self.replace_register_payload(document, value)?
                        }
                        EditSessionStep::Backspace => self.edit_mode_backspace(document)?,
                        EditSessionStep::Delete => self.edit_mode_delete(document)?,
                        EditSessionStep::DeleteWord => {
                            self.insert_delete_motion(document, EditSessionStep::DeleteWord)?
                        }
                        EditSessionStep::DeleteToLineStart => {
                            self.insert_delete_motion(document, EditSessionStep::DeleteToLineStart)?
                        }
                        EditSessionStep::ListEnter | EditSessionStep::HardBreak => {
                            let key = if matches!(step, EditSessionStep::ListEnter) {
                                Key::Enter
                            } else {
                                Key::ShiftEnter
                            };
                            match self.handle_table_input(document, &InputEvent::Key(key))? {
                                Some(output) => output,
                                None => self.handle_edit_mode_key(document, key)?,
                            }
                        }
                        EditSessionStep::IndentedEnter => {
                            if self.pending_source_destination(document)?.is_some() {
                                self.insert_hidden_source_break(document)?
                            } else {
                                let before = self.code_enter_context(document);
                                let result = self.insert_indented_break(document);
                                self.after_code_enter(document, before, &result);
                                result?
                            }
                        }
                        EditSessionStep::Tab => self.insert_tab(document)?,
                        EditSessionStep::ShiftIndent { outdent } => {
                            self.insert_shift(document, *outdent)?
                        }
                        EditSessionStep::ResetIndent { restore } => {
                            self.reset_insert_indent(document, *restore)?
                        }
                        EditSessionStep::CloseComment(character) => {
                            if let Some(output) =
                                self.close_generated_comment(document, *character)?
                            {
                                output
                            } else if self.mode == Mode::Replace {
                                self.replace_text(document, &character.to_string())?
                            } else {
                                self.insert_text(document, &character.to_string())?
                            }
                        }
                        EditSessionStep::ListParagraph => {
                            self.handle_edit_mode_key(document, Key::AltEnter)?
                        }
                        EditSessionStep::ListIndent { unindent } => self.handle_edit_mode_key(
                            document,
                            if *unindent { Key::BackTab } else { Key::Tab },
                        )?,
                    };
                    output.merge(next);
                }
            }
            Ok(output)
        })();
        if let Some(session) = self.insert_session.as_mut() {
            session.replaying_program = false;
        }
        result
    }

    pub(super) fn finish_insert(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandOutput, DocumentError> {
        self.insert_normal_once = None;
        self.ctrl_o_just_started = false;
        self.restored_indent = None;
        let mut expansion_changed = self.cleanup_generated_indent(document)?;
        let expansion = self.insert_session.as_ref().and_then(|session| {
            session.repeat_program.as_ref().and_then(|program| {
                (session.entry_count > 1).then(|| (program.clone(), session.entry_count - 1))
            })
        });
        if let Some((program, iterations)) = expansion {
            let output = self.replay_edit_session_program(document, &program, iterations, true)?;
            if output.status != CommandStatus::Complete {
                return Ok(output);
            }
            expansion_changed |= output.document_changed;
            expansion_changed |= self.cleanup_generated_indent(document)?;
        }
        expansion_changed |= self.restore_indented_code_fence(document)?;
        expansion_changed |= self.retract_table_exit(document);
        self.retire_typing_context();
        if let Some(range) = self.affected_change_marks(document) {
            self.set_affected_change_marks(document, range.start, range.end);
        }
        if let Some(session) = self.insert_session.take() {
            let last_inserted = session.last_inserted.clone();
            document.end_edit_group();
            if !self.replaying && !session.preserve_normal_repeat {
                self.last_repeat = Some(match session.repeat_program {
                    Some(program) => {
                        if let Some(command) = session.repeat_visual_operator {
                            RepeatAction::VisualOperator {
                                command,
                                edits: Some(program),
                            }
                        } else if let Some(command) = session.repeat_operator {
                            RepeatAction::Operator {
                                command,
                                edits: Some(program),
                            }
                        } else {
                            RepeatAction::Insert {
                                placement: session.placement,
                                program,
                                count: session.entry_count,
                            }
                        }
                    }
                    None => RepeatAction::Noop,
                });
            }
            if !last_inserted.text.is_empty() {
                self.registers.set_last_insert(last_inserted);
            }
        } else {
            document.end_edit_group();
        }
        self.mode = Mode::Normal;
        // `'^` remembers where typing stopped, before Normal mode steps back.
        self.marks.insert('^', self.cursor);
        let lines = document.hard_line_snapshot();
        let current_line_start = line_start(&lines, self.cursor);
        if self.cursor > current_line_start {
            self.cursor = lines
                .previous_grapheme_boundary(self.cursor)
                .unwrap_or(current_line_start);
        }
        self.cursor = normalize_normal_cursor_document(document, &lines, self.cursor);
        self.clear_pending();
        Ok(CommandOutput {
            mode_changed: true,
            cursor_moved: true,
            document_changed: expansion_changed,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn open_line(
        &mut self,
        document: &mut Document,
        above: bool,
        entry_count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        if entry_count > isize::MAX as usize {
            return Ok(repetition_too_large(entry_count));
        }
        let position = self
            .mode_line_insertion(document, !above, false)
            .unwrap_or_else(|| {
                if above {
                    line_start(&document.hard_line_snapshot(), self.cursor)
                } else {
                    line_end(&document.hard_line_snapshot(), self.cursor)
                }
            });
        let origin_end = line_end(&document.hard_line_snapshot(), self.cursor);
        let mut prefix = self.continuation_indent(document, origin_end, true, above);
        let indented_code = document
            .preview_code_block_kind(self.cursor)
            .and_then(|(start, fenced)| (!fenced).then_some(start));
        document.begin_edit_group();
        if self.line_mode == LineMode::PhysicalSource && !document.format().is_literal() {
            self.open_physical_line(document, above)?;
        } else {
            let (prepared, cursor) =
                prepare_open_line_with_cursor(document, position, self.cursor, !above)?;
            document
                .commit_model_transaction(prepared)
                .map_err(command_document_error)?;
            self.cursor = cursor;
        }
        // Visual O may split an interior wrapped row while its caret stays
        // at the preceding fragment's end. That is not a leading-whitespace
        // location and must not acquire indentation in its text body.
        if line_start(&document.hard_line_snapshot(), self.cursor) != self.cursor {
            prefix = indentation::GeneratedPrefix::default();
        }
        if !prefix.text.is_empty() {
            document.insert(self.cursor, &prefix.text)?;
            self.cursor += prefix.text.len();
        }
        self.capture_generated_indent(document, prefix);
        // The newly opened line supplies the first insertion's context. An
        // upstream affinity retained from the old cursor (for example `$`)
        // must not select the preceding paragraph as its context.
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        self.mode = Mode::Insert;
        self.insert_session = Some(InsertSession {
            placement: if above {
                InsertPlacement::OpenAbove
            } else {
                InsertPlacement::OpenBelow
            },
            repeat_program: Some(EditSessionProgram::default()),
            last_inserted: RegisterValue::characterwise(""),
            entry_count,
            replaying_program: false,
            preserve_normal_repeat: false,
            unit_floor: self.cursor,
            source_destination: None,
            source_floor: None,
            repeat_operator: None,
            repeat_visual_operator: None,
            replace_journal: Vec::new(),
            indented_code_fence: indented_code.filter(|start| {
                document.preview_code_block_kind(self.cursor) == Some((*start, true))
            }),
            table_exit: None,
        });
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }
}

pub(super) fn one_extended_grapheme(input: &str) -> Option<&str> {
    let mut graphemes = input.graphemes(true);
    let grapheme = graphemes.next()?;
    graphemes.next().is_none().then_some(grapheme)
}

pub(super) fn is_single_semantic_hard_break(value: &RegisterValue) -> bool {
    value.kind == RegisterKind::Characterwise
        && value.text == "\n"
        && value.hard_break_offsets() == [0]
}

/// Retain the last-insert register's original one-input-unit convention even
/// when a counted command expanded and assisted that unit at its destination.
pub(super) fn inserted_input_unit(inserted: &RegisterValue, input: &str) -> RegisterValue {
    let end = inserted
        .text
        .grapheme_indices(true)
        .nth(input.graphemes(true).count())
        .map_or(inserted.text.len(), |(at, _)| at);
    let mut unit = inserted.clone();
    unit.truncate_inserted_payload(end);
    unit
}
