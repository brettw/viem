//! Normal mode editing commands and prefixes.
use super::controller::replacement_key;
use super::insert_session::{inserted_input_unit, is_single_semantic_hard_break};
use super::layout_input::is_layout_z_key;
use super::text_queries::{document_char_at, document_char_before, document_prefix_end};
use super::*;

impl CommandInterpreter {
    pub(super) fn handle_normal_key(
        &mut self,
        document: &mut Document,
        key: Key,
    ) -> Result<CommandOutput, DocumentError> {
        // Controller-only grammar and motions have already run in handle_key.
        match self.pending {
            Pending::ReplaceCharacter { count, register } => {
                self.pending = Pending::None;
                let Some(value) = replacement_key(key) else {
                    return Ok(CommandOutput::unsupported("r expects text"));
                };
                return self.replace_characters(document, count, &value, register);
            }
            Pending::G {
                count, register, ..
            } => {
                self.pending = Pending::None;
                return self.handle_g_command(document, key, count, register);
            }
            Pending::Z { .. } => {
                self.pending = Pending::None;
                return Ok(match key {
                    key if is_layout_z_key(key) => layout_required("viewport scrolling"),
                    _ => CommandOutput::unsupported(format!("z{key:?}")),
                });
            }
            Pending::SaveQuit => unreachable!("save-and-quit prefix is controller-only"),
            Pending::Operator(operator) => {
                return self.handle_operator_key(document, key, operator);
            }
            Pending::OperatorFind {
                operator,
                forward,
                till,
            } => {
                self.pending = Pending::None;
                return match key {
                    Key::Char(character) => self.execute_operator_find(
                        document,
                        operator,
                        FindState {
                            needle: character.to_string(),
                            forward,
                            till,
                        },
                        false,
                    ),
                    _ => Ok(CommandOutput::unsupported("find expects text")),
                };
            }
            Pending::OperatorMark { operator, linewise } => {
                self.pending = Pending::None;
                return match key {
                    Key::Char(name) if marks::valid_mark(name) => {
                        self.execute_operator_mark(document, operator, name, linewise)
                    }
                    _ => Ok(CommandOutput::unsupported("invalid mark name")),
                };
            }
            Pending::OperatorBracket { operator, forward } => {
                self.pending = Pending::None;
                let Some(motion) = (match key {
                    Key::Char(key) => BracketMotion::from_keys(forward, key),
                    _ => None,
                }) else {
                    return Ok(CommandOutput::unsupported(format!(
                        "bracket motion {key:?}"
                    )));
                };
                return self.execute_operator_motion(
                    document,
                    operator,
                    OperatorMotion::Bracket(motion),
                );
            }
            Pending::TextObject { operator, scope } => {
                self.pending = Pending::None;
                return match key {
                    Key::Char(key) => {
                        self.execute_text_object_operator(document, operator, scope, key)
                    }
                    _ => Ok(CommandOutput::unsupported("text object expects a key")),
                };
            }
            Pending::MacroPlay { count } => {
                self.pending = Pending::None;
                return match key {
                    Key::Char('@') => self.play_macro(document, None, count),
                    Key::Char(name @ ('a'..='z' | 'A'..='Z')) => {
                        self.play_macro(document, Some(name.to_ascii_lowercase()), count)
                    }
                    _ => Ok(CommandOutput::unsupported(
                        "macro register expects a-z, A-Z, or @",
                    )),
                };
            }
            Pending::Find { .. }
            | Pending::Bracket { .. }
            | Pending::SetMark
            | Pending::JumpMark { .. }
            | Pending::Window { .. }
            | Pending::MacroRecord => {
                unreachable!("controller-only pending command was dispatched")
            }
            Pending::VisualTextObject { .. }
            | Pending::ReplaceVisual
            | Pending::ReplaceVisualBlock
            | Pending::None => {}
        }

        let explicit_count = self.count.take();
        let count = explicit_count.unwrap_or(1).max(1);
        match key {
            Key::Char('.') => self.repeat_last_change(document, explicit_count),
            Key::Char('u') => Ok(self.history(document, false, count)),
            Key::Ctrl('r' | 'R') => Ok(self.history(document, true, count)),
            Key::Ctrl('a' | 'A') => self.change_number(document, count, false),
            Key::Ctrl('x' | 'X') => self.change_number(document, count, true),
            Key::Char('i') => Ok(self.enter_insert(document, InsertPlacement::Before, count)),
            Key::Char('I') => Ok(self.enter_insert(document, InsertPlacement::LineStart, count)),
            Key::Char('a') => Ok(self.enter_insert(document, InsertPlacement::After, count)),
            Key::Char('A') => Ok(self.enter_insert(document, InsertPlacement::LineEnd, count)),
            Key::Char('o') => self.open_line(document, false, count),
            Key::Char('O') => self.open_line(document, true, count),
            Key::Char('R') => Ok(self.enter_insert(document, InsertPlacement::Replace, count)),
            Key::Char('x') | Key::Delete => {
                let register = self.requested_register.take();
                self.delete_characters(document, count, register, false)
            }
            Key::Char('X') => {
                let register = self.requested_register.take();
                self.delete_characters(document, count, register, true)
            }
            Key::Char('s') => {
                let register = self.requested_register.take();
                let lines = document.hard_line_snapshot();
                let end = advance_graphemes(&document.hard_line_snapshot(), self.cursor, count)
                    .min(line_end(&lines, self.cursor));
                self.apply_operator_with_repeat(
                    document,
                    Operator::Change,
                    MotionExtent {
                        range: self.cursor..end,
                        kind: MotionKind::Characterwise,
                    },
                    register,
                    RepeatTarget::Characters,
                    count,
                )
            }
            Key::Char('S') => self.change_current_lines(document, count),
            Key::Char('D') => self.operator_to_line_end(document, Operator::Delete, count),
            Key::Char('C') => self.operator_to_line_end(document, Operator::Change, count),
            Key::Char('Y') => self.yank_current_lines(document, count),
            Key::Char('p') => self.paste(document, false, count),
            Key::Char('P') => self.paste(document, true, count),
            Key::Char('J') => self.join_lines(document, count, true),
            Key::Char('~') => self.toggle_at_cursor(document, count),
            Key::Char('K') => {
                self.requested_register = None;
                Ok(match search_keyword(document, self.cursor) {
                    Ok(Some(keyword)) => self.keyword_lookup(document, &keyword, explicit_count),
                    Ok(None) => CommandOutput {
                        status: CommandStatus::Error("E349: No identifier under cursor".into()),
                        ..CommandOutput::complete()
                    },
                    Err(error) => CommandOutput {
                        status: CommandStatus::Error(error.to_string()),
                        ..CommandOutput::complete()
                    },
                })
            }
            // `&` is `:s` on [count] lines; Vim does not repeat it with `.`.
            Key::Char('&') => {
                self.requested_register = None;
                let command = match explicit_count {
                    Some(count) if count > 1 => format!(".,.+{}s", count - 1),
                    _ => "s".into(),
                };
                Ok(self.execute_ex_command(document, &command))
            }
            Key::Char('H' | 'M' | 'L')
            | Key::Ctrl('f' | 'F' | 'b' | 'B' | 'd' | 'D' | 'u' | 'U' | 'e' | 'E' | 'y' | 'Y')
            | Key::PageUp
            | Key::PageDown => Ok(layout_required("viewport command")),
            Key::Ctrl('v' | 'V' | 'q' | 'Q') => Ok(layout_required("visual block command")),
            Key::Ctrl(_) => {
                self.requested_register = None;
                Ok(CommandOutput::unsupported(format!("normal key {key:?}")))
            }
            Key::Char(character) => {
                self.requested_register = None;
                Ok(CommandOutput::unsupported(format!(
                    "normal command {character}"
                )))
            }
            _ => Ok(CommandOutput::unsupported(format!("normal key {key:?}"))),
        }
    }

    fn handle_g_command(
        &mut self,
        document: &mut Document,
        key: Key,
        count: usize,
        register: Option<char>,
    ) -> Result<CommandOutput, DocumentError> {
        match key {
            Key::Char('h' | 'H') => {
                let output = self.enter_visual(
                    document,
                    if key == Key::Char('H') {
                        Mode::VisualLine
                    } else {
                        Mode::VisualCharacter
                    },
                    count,
                    false,
                );
                self.selection_behavior = SelectionBehavior::Select;
                Ok(output)
            }
            Key::Char('j' | 'k' | '0' | '^' | '$' | 'm') => {
                Ok(layout_required("visual-row motion"))
            }
            Key::Char('J') => self.join_lines(document, count, false),
            Key::Char('I') => {
                Ok(self.enter_insert(document, InsertPlacement::LineColumnOne, count))
            }
            // `:%s//~/&`: the last substitution with the last search pattern
            // and the same flags, on every line.
            Key::Char('&') => {
                self.requested_register = None;
                Ok(self.execute_ex_command(document, "%~&"))
            }
            Key::Char('i') => {
                // `gi` resumes at `'^`, even past the end of its line, where
                // a Normal cursor cannot rest.
                if let Some(&mark) = self.marks.get(&'^') {
                    let lines = document.hard_line_snapshot();
                    let mark = mark.min(lines.text_length());
                    self.cursor = if lines.is_grapheme_boundary(mark) {
                        mark
                    } else {
                        lines.previous_grapheme_boundary(mark).unwrap_or(0)
                    };
                }
                Ok(self.enter_insert(document, InsertPlacement::Before, count))
            }
            Key::Char('p') => {
                self.requested_register = register;
                self.paste_after_and_follow(document, false, count)
            }
            Key::Char('P') => {
                self.requested_register = register;
                self.paste_after_and_follow(document, true, count)
            }
            _ => {
                self.requested_register = None;
                Ok(CommandOutput::unsupported(format!("g{key:?}")))
            }
        }
    }

    /// Resolve one `CTRL-W` command and publish its typed window request.
    ///
    /// Window commands change no document text, so they create no undo unit,
    /// touch no register, and are not repeated by `.`.
    pub(super) fn execute_window_command(
        &mut self,
        document: &Document,
        key: Key,
        count: Option<usize>,
    ) -> CommandOutput {
        use window::{window_command, WindowCommand};
        let request = match window_command(key, count) {
            WindowCommand::Request(request) => ExFrontendRequest::Window(request),
            WindowCommand::File(request) => ExFrontendRequest::File(request),
            WindowCommand::Accepted => return CommandOutput::complete(),
            WindowCommand::Prompt => {
                if matches!(
                    self.mode,
                    Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
                ) {
                    return self.enter_visual_ex(document);
                }
                self.enter_command_line(CommandLineKind::Ex);
                return CommandOutput {
                    mode_changed: true,
                    ..CommandOutput::pending()
                };
            }
            WindowCommand::Unsupported => {
                return CommandOutput::unsupported(format!("window command {key:?}"))
            }
        };
        if self.native_requests_blocked {
            return scripting::native_request_error();
        }
        let mut outcome = ExOutcome::default();
        outcome.frontend_requests.push(request);
        CommandOutput {
            ex_outcome: Some(outcome),
            ..CommandOutput::complete()
        }
    }

    pub(super) fn delete_characters(
        &mut self,
        document: &mut Document,
        count: usize,
        register: Option<char>,
        backward: bool,
    ) -> Result<CommandOutput, DocumentError> {
        if let Err(output) = self.require_register_write(register) {
            return Ok(output);
        }
        let lines = document.hard_line_snapshot();
        let range = normal_delete_range(&lines, self.cursor, count, backward);
        if range.is_empty() {
            return Ok(CommandOutput::complete());
        }
        let value = register_value(
            document,
            &lines,
            &MotionExtent {
                range: range.clone(),
                kind: MotionKind::Characterwise,
            },
            register,
        );
        let cursor = delete_with_cursor(document, range)?;
        self.delete_register(register, value, DeletionClass::Small);
        self.cursor =
            normalize_normal_cursor_document(document, &document.hard_line_snapshot(), cursor);
        if !self.replaying {
            self.last_repeat = Some(if backward {
                RepeatAction::DeleteBackward { count }
            } else {
                RepeatAction::DeleteForward { count }
            });
        }
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn replace_characters(
        &mut self,
        document: &mut Document,
        count: usize,
        replacement: &RegisterValue,
        _register: Option<char>,
    ) -> Result<CommandOutput, DocumentError> {
        let start = self.cursor;
        let lines = document.hard_line_snapshot();
        let content_end = line_end(&lines, start);
        let Some(mut end) = lines
            .logical_graphemes(start, content_end)
            .nth(count - 1)
            .map(|item| item.range.end)
        else {
            return Ok(CommandOutput {
                status: CommandStatus::Error("not enough characters on line".into()),
                ..CommandOutput::complete()
            });
        };
        // Normal [count]r<Enter> deletes `count` graphemes but inserts exactly
        // one hard-line item. Other replacement operands are repeated once per
        // replaced grapheme.
        let replacing_with_break = is_single_semantic_hard_break(replacement);
        let repeat_value = replacement.clone();
        let mut replacement = replacement.clone();
        let replacement_count = if is_single_semantic_hard_break(&replacement) {
            if self.literal_indentation_at(document, start..start)
                && self.indentation_options().autoindent
            {
                let suffix = lines
                    .slice_utf8(end..content_end)
                    .map_err(DocumentError::FormattedTextStorage)?;
                end += crate::document::leading_whitespace_len(&suffix);
                let content = lines
                    .slice_utf8(line_start(&lines, start)..content_end)
                    .map_err(DocumentError::FormattedTextStorage)?;
                let indent = crate::document::leading_whitespace_len(&content);
                replacement = RegisterValue::characterwise(format!("\n{}", &content[..indent]));
            }
            1
        } else {
            count
        };
        let repeated = match checked_register_repetition(&replacement, replacement_count) {
            Ok(repeated) => repeated,
            Err(error) => return Ok(error.into_command_output()),
        };
        let repeated = self.assist_input_payload(
            document,
            start..end,
            BoundaryAffinity::Downstream,
            &repeated,
        )?;
        let text = repeated.text.clone();
        let lines = document.hard_line_snapshot();
        let payload =
            FormattedTextPayload::new(&lines, text.clone(), repeated.hard_break_offsets().to_vec())
                .expect("repeated replacement carries valid semantic-break offsets");
        let edit = FormattedPayloadEdit::new(start..end, payload);
        document.validate_typing_payload(&edit)?;
        let insertion_end = if replacing_with_break {
            let prepared = document
                .prepare_formatted_payload_request(FormattedPayloadEditRequest::new(
                    document.id(),
                    document.revision(),
                    vec![edit.clone()],
                ))
                .map_err(command_document_error)?;
            let cursor = prepared_payload_caret(document, &prepared, &edit)?;
            document
                .commit_model_transaction(prepared)
                .map_err(command_document_error)?;
            cursor
        } else {
            commit_typing_payload(document, edit)?
        };
        let new_lines = document.hard_line_snapshot();
        self.cursor = if replacing_with_break {
            // This may be EOF when the replacement created a trailing empty
            // hard line. EOF is that line's sole legal Normal-mode cursor.
            insertion_end
        } else {
            new_lines
                .previous_grapheme_boundary(insertion_end)
                .unwrap_or(start)
        };
        if !self.replaying {
            self.last_repeat = Some(RepeatAction::ReplaceCharacter {
                count,
                value: repeat_value,
            });
            self.registers
                .set_last_insert(inserted_input_unit(&repeated, &replacement.text));
        }
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    fn operator_to_line_end(
        &mut self,
        document: &mut Document,
        operator: Operator,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        let extent = self
            .resolve_operator_motion(document, OperatorMotion::LineEnd, count)
            .unwrap();
        let register = self.requested_register.take();
        self.apply_operator_with_repeat(
            document,
            operator,
            extent,
            register,
            RepeatTarget::Motion(OperatorMotion::LineEnd),
            count,
        )
    }

    fn change_current_lines(
        &mut self,
        document: &mut Document,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        let extent = MotionExtent {
            range: linewise_range(&document.hard_line_snapshot(), self.cursor, count),
            kind: MotionKind::Linewise,
        };
        let register = self.requested_register.take();
        self.apply_operator_with_repeat(
            document,
            Operator::Change,
            extent,
            register,
            RepeatTarget::Lines,
            count,
        )
    }

    fn yank_current_lines(
        &mut self,
        document: &mut Document,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        let extent = MotionExtent {
            range: linewise_range(&document.hard_line_snapshot(), self.cursor, count),
            kind: MotionKind::Linewise,
        };
        let register = self.requested_register.take();
        self.apply_operator(
            document,
            Operator::Yank,
            extent,
            register,
            DeletionClass::Large,
        )
    }

    pub(super) fn toggle_at_cursor(
        &mut self,
        document: &mut Document,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        let lines = document.hard_line_snapshot();
        let mut end = self.cursor;
        let wrap = self.vim_options.has_item("whichwrap", "~");
        let limit = if wrap {
            lines.text_length()
        } else {
            line_end(&lines, self.cursor)
        };
        let mut items = lines.logical_graphemes(end, limit);
        for _ in 0..count {
            if wrap && end == line_end(&lines, end) {
                // A wrapped step crosses the separator before counting the
                // following character, including on consecutive empty lines.
                let Some(separator) = items.next() else { break };
                end = separator.range.end;
            }
            let Some(item) = items.next() else { break };
            end = item.range.end;
        }
        if self.cursor == end {
            return Ok(CommandOutput::complete());
        }
        let start = self.cursor;
        let old = lines
            .slice_utf8(start..end)
            .map_err(DocumentError::FormattedTextStorage)?;
        let replacement = change_case(&old, Operator::ToggleCase);
        let changed = replacement != old;
        if changed {
            document.replace(start..end, &replacement)?;
            if !self.replaying {
                self.last_repeat = Some(RepeatAction::Operator {
                    command: OperatorRepeat {
                        operator: Operator::ToggleCase,
                        target: RepeatTarget::Characters,
                        count,
                        register: None,
                    },
                    edits: None,
                });
            }
        }
        let replacement_end = start + replacement.len();
        let lines = document.hard_line_snapshot();
        self.cursor = if wrap {
            if replacement_end == line_end(&lines, replacement_end) {
                next_line_start(&lines, replacement_end)
                    .unwrap_or_else(|| normalize_normal_cursor_snapshot(&lines, replacement_end))
            } else {
                normalize_normal_cursor_snapshot(&lines, replacement_end)
            }
        } else if replacement_end < line_end(&lines, start) {
            replacement_end
        } else {
            normalize_normal_cursor_snapshot(&lines, line_end(&lines, start))
        };
        Ok(CommandOutput {
            document_changed: changed,
            // The replacement chooses this post-edit Normal caret even when
            // its byte offset equals the old one. Do not rebase it through
            // the replaced character a second time during publication.
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn join_lines(
        &mut self,
        document: &mut Document,
        count: usize,
        insert_space: bool,
    ) -> Result<CommandOutput, DocumentError> {
        if self.line_mode == LineMode::PhysicalSource {
            return self.join_physical_lines(document, count, insert_space);
        }
        let requested_count = count;
        let count = match self.mode_join_count(document, count)? {
            Ok(count) => count,
            Err(error) => return Ok(layout_error(error)),
        };
        if count < 2 {
            return Ok(CommandOutput::complete());
        }
        self.join_hard_lines(document, count, requested_count, insert_space)
    }

    pub(super) fn join_hard_lines(
        &mut self,
        document: &mut Document,
        count: usize,
        requested_count: usize,
        insert_space: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let lines = document.hard_line_snapshot();
        let current = lines
            .line_at_offset(self.cursor)
            .expect("a command cursor resolves to one hard line");
        let joins = count
            .max(2)
            .saturating_sub(1)
            .min(lines.line_count().saturating_sub(current.index() + 1));
        let start = current.content_range().start;
        let mut joined_len = current.content_range().len();
        let mut joined_last = (joined_len > 0)
            .then(|| document_char_before(document, current.content_range().end))
            .flatten();
        let mut last_join_offset = joined_len;
        let mut edits = Vec::with_capacity(joins);
        let profile = (document.format().is_code() && self.reflow_options.has('j'))
            .then(|| self.reflow_options.profile());
        let mut comment_join = profile.as_ref().map(|profile| {
            crate::document::CommentJoinContext::new(
                &lines,
                profile,
                self.reflow_options.language(),
            )
        });
        let mut actual = 0;
        for index in current.index() + 1..current.index() + 1 + joins {
            let Some(next_line) = lines.line(index) else {
                break;
            };
            let separator = lines
                .line(index - 1)
                .and_then(|line| line.separator_range())
                .expect("adjacent hard lines have one projected separator");
            let next_range = next_line.content_range();
            last_join_offset = joined_len;
            if insert_space {
                // Vim removes line indentation, not arbitrary Unicode white
                // space. In particular, NBSP remains document content.
                let trimmed_start = if let Some(comment_join) = &mut comment_join {
                    let previous = lines.line(index - 1).unwrap().content_range();
                    let previous = lines
                        .slice_utf8(previous)
                        .map_err(DocumentError::FormattedTextStorage)?;
                    let next = lines
                        .slice_utf8(next_range.clone())
                        .map_err(DocumentError::FormattedTextStorage)?;
                    next_range.start + comment_join.prefix(index - 1, &previous, &next)
                } else {
                    document_prefix_end(document, next_range.clone(), |c| matches!(c, ' ' | '\t'))
                };
                let trimmed_len = next_range.end - trimmed_start;
                let insert_separator = joined_len > 0
                    && !joined_last.is_some_and(|character| matches!(character, ' ' | '\t'))
                    && trimmed_len > 0
                    && document_char_at(document, trimmed_start) != Some(')');
                let space = if insert_separator {
                    options::join_separator(
                        joined_last,
                        document_char_at(document, trimmed_start),
                        self.vim_options.flag("joinspaces"),
                    )
                } else {
                    ""
                };
                edits.push(TextEdit::new(separator.start..trimmed_start, space));
                if insert_separator {
                    joined_len += space.len();
                    joined_last = Some(' ');
                }
                joined_len += trimmed_len;
                if trimmed_len > 0 {
                    joined_last = document_char_before(document, next_range.end);
                }
            } else {
                edits.push(TextEdit::new(separator, ""));
                joined_len += next_range.len();
                if !next_range.is_empty() {
                    joined_last = document_char_before(document, next_range.end);
                }
            }
            actual += 1;
        }
        if actual == 0 {
            return Ok(CommandOutput::complete());
        }
        document.validate_hard_line_snapshot(&lines)?;
        document.apply_edits(edits)?;
        self.set_affected_change_marks(
            document,
            start + current.content_range().len(),
            start + joined_len,
        );
        self.cursor = normalize_normal_cursor_document(
            document,
            &document.hard_line_snapshot(),
            start + last_join_offset,
        );
        if !self.replaying {
            self.last_repeat = Some(RepeatAction::Join {
                count: requested_count,
                insert_space,
            });
        }
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn history(
        &mut self,
        document: &mut Document,
        redo: bool,
        count: usize,
    ) -> CommandOutput {
        if !document.is_modifiable() {
            return CommandOutput::not_modifiable();
        }
        if self.global_replay_depth > 0 {
            return ex_global::ex_error(ExExecuteError::UnsupportedGlobalCommand);
        }
        if self.insert_session.is_some() {
            let _ = self.finish_insert(document);
        }
        let navigation = if redo {
            document.try_redo_count(count)
        } else {
            document.try_undo_count(count)
        };
        match navigation {
            Ok(_) => {
                let old_cursor = self.cursor;
                self.cursor = normalize_normal_cursor_document(
                    document,
                    &document.hard_line_snapshot(),
                    self.cursor
                        .min(document.projection().text_tree().byte_len()),
                );
                CommandOutput {
                    document_changed: true,
                    cursor_moved: self.cursor != old_cursor,
                    history_navigation: true,
                    ..CommandOutput::complete()
                }
            }
            Err(error) => CommandOutput {
                status: CommandStatus::Error(error.to_string()),
                ..CommandOutput::complete()
            },
        }
    }
}

fn normal_delete_range(
    lines: &HardLineSnapshot,
    cursor: usize,
    count: usize,
    backward: bool,
) -> Range<usize> {
    if backward {
        lines.move_graphemes(cursor, line_start(lines, cursor), count)..cursor
    } else {
        cursor..lines.move_graphemes(cursor, line_end(lines, cursor), count)
    }
}
