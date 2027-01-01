//! Visual editing commands, including uppercase and number operators.
use super::insert_session::inserted_input_unit;
use super::text_queries::hard_line_count_for_range;
use super::*;

impl CommandInterpreter {
    /// Visual `CTRL-A`/`CTRL-X` and `g CTRL-A`/`g CTRL-X` over each selected line.
    fn visual_number_change(
        &mut self,
        document: &mut Document,
        count: usize,
        subtract: bool,
        progressive: bool,
    ) -> Result<CommandOutput, DocumentError> {
        self.requested_register = None;
        let shape = self.visual_repeat_shape(document);
        let range = match self.mode_visual_extent(document, self.line_layout.as_ref()) {
            Some((extent, ..)) => extent.text,
            None => self.visual_extent(document).range,
        };
        let remembered = self.visual_anchor.map(|anchor| VisualMemory {
            exclusive: self.selection_exclusive,
            mode: self.mode,
            anchor,
            active: self.cursor,
            to_line_end: self.visual_to_line_end,
            block: None,
        });
        let regions = number_change::line_regions(&document.hard_line_snapshot(), range.clone());
        let changed = self.change_region_numbers(
            document,
            &regions,
            range.start,
            count,
            subtract,
            progressive,
        )?;
        if changed && !self.replaying {
            self.last_repeat = Some(RepeatAction::VisualNumberChange {
                shape,
                count,
                subtract,
                progressive,
            });
        }
        self.last_visual = remembered;
        self.update_visual_marks();
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_to_line_end = false;
        self.mode = Mode::Normal;
        Ok(CommandOutput {
            document_changed: changed,
            cursor_moved: true,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn handle_visual_key(
        &mut self,
        document: &mut Document,
        key: Key,
    ) -> Result<CommandOutput, DocumentError> {
        // Selection-changing grammar/motions share the immutable dispatcher;
        // this fallback owns edits and their pending-state-specific behavior.
        if let Pending::G { count, .. } = self.pending {
            self.pending = Pending::None;
            if let Some(operator) = Operator::from_g_key(key) {
                return self.apply_visual_operator(document, operator, count);
            }
            return Ok(match key {
                Key::Char('j' | 'k' | '0' | '^' | '$' | 'm') => {
                    layout_required("visual-row motion")
                }
                Key::Char('J') => return self.visual_join(document, false),
                Key::Ctrl('a' | 'A') => {
                    return self.visual_number_change(document, count, false, true)
                }
                Key::Ctrl('x' | 'X') => {
                    return self.visual_number_change(document, count, true, true)
                }
                _ => CommandOutput::unsupported(format!("visual g{key:?}")),
            });
        }
        if (key == Key::Char('v') && self.mode == Mode::VisualCharacter)
            || (key == Key::Char('V') && self.mode == Mode::VisualLine)
        {
            self.leave_visual();
            return Ok(CommandOutput {
                status: CommandStatus::Cancelled,
                mode_changed: true,
                ..CommandOutput::complete()
            });
        }
        if matches!(self.pending, Pending::ReplaceVisual) {
            self.pending = Pending::None;
            return match key {
                Key::Char(character) => self.replace_visual(
                    document,
                    &RegisterValue::characterwise(character.to_string()),
                ),
                // Vim's characterwise and linewise Visual r<Enter> inserts a
                // literal carriage return for each selected content grapheme;
                // existing semantic hard-line separators remain separators.
                Key::Enter => self.replace_visual(
                    document,
                    &RegisterValue::try_new("\r", RegisterKind::Characterwise, Vec::new())
                        .expect("literal carriage return has valid break metadata"),
                ),
                Key::Tab => self.replace_visual(document, &RegisterValue::characterwise("\t")),
                _ => Ok(CommandOutput::unsupported("visual r expects text")),
            };
        }
        if self.pending != Pending::None {
            // An unhandled prefix (for example z without layout) bypassed
            // the ordinary Visual action dispatch.
            if let Some(output) = self
                .consume_count_key(key)
                .or_else(|| self.try_handle_controller_only_visual_action(document, key))
            {
                return Ok(output);
            }
        }
        let count = self.count.take().unwrap_or(1).max(1);
        match key {
            Key::Char('y') => self.apply_visual_operator(document, Operator::Yank, count),
            Key::Char('d' | 'x') | Key::Backspace | Key::Delete => {
                self.apply_visual_operator(document, Operator::Delete, count)
            }
            Key::Char('c' | 's') => self.apply_visual_operator(document, Operator::Change, count),
            Key::Char('X' | 'D' | 'C' | 'S' | 'R' | 'Y') => {
                self.apply_visual_uppercase_operator(document, key, count, None)
            }
            Key::Char('>') => self.apply_visual_operator(document, Operator::Indent, count),
            Key::Char('<') => self.apply_visual_operator(document, Operator::Outdent, count),
            Key::Char('=') => self.apply_visual_operator(document, Operator::Reindent, count),
            Key::Char('~') => self.apply_visual_operator(document, Operator::ToggleCase, count),
            Key::Char('u') => self.apply_visual_operator(document, Operator::Lowercase, count),
            Key::Char('U') => self.apply_visual_operator(document, Operator::Uppercase, count),
            Key::Char('p') => self.visual_paste(document, false, count),
            Key::Char('P') => self.visual_paste(document, true, count),
            Key::Char('J') => self.visual_join(document, true),
            Key::Char('K') => self.visual_keyword_lookup(document),
            Key::Ctrl('a' | 'A') => self.visual_number_change(document, count, false, false),
            Key::Ctrl('x' | 'X') => self.visual_number_change(document, count, true, false),
            Key::Char('H' | 'M' | 'L')
            | Key::Ctrl('f' | 'F' | 'b' | 'B' | 'd' | 'D' | 'u' | 'U' | 'e' | 'E' | 'y' | 'Y')
            | Key::PageUp
            | Key::PageDown => Ok(layout_required("viewport command")),
            _ => Ok(CommandOutput::unsupported(format!("visual key {key:?}"))),
        }
    }

    pub(super) fn apply_visual_uppercase_operator(
        &mut self,
        document: &mut Document,
        key: Key,
        count: usize,
        context: Option<&LayoutCommandContext<'_>>,
    ) -> Result<CommandOutput, DocumentError> {
        let checkpoint = self.clone();
        let result = if let Some(context) = context {
            match key {
                Key::Char('X') => {
                    self.apply_visual_block_operator(document, context, Operator::Delete)
                }
                // Vim's `v_visop()` extends only D and C to the line end;
                // Visual Block Y yanks the block itself.
                Key::Char('Y') => {
                    self.apply_visual_block_operator(document, context, Operator::Yank)
                }
                Key::Char('D') => {
                    self.visual_to_line_end = true;
                    self.apply_visual_block_operator(document, context, Operator::Delete)
                }
                Key::Char('C') => {
                    self.visual_to_line_end = true;
                    self.begin_visual_block_insert(
                        document,
                        context,
                        VisualBlockInsertKind::Change,
                        count,
                    )
                }
                _ => {
                    let register = self.requested_register;
                    self.transition_visual_block_to_linear(
                        document,
                        context.snapshot,
                        Mode::VisualLine,
                    );
                    self.requested_register = register;
                    self.apply_visual_operator(document, Operator::Change, count)
                }
            }
        } else {
            self.mode = Mode::VisualLine;
            self.apply_visual_operator(
                document,
                match key {
                    Key::Char('X' | 'D') => Operator::Delete,
                    Key::Char('Y') => Operator::Yank,
                    _ => Operator::Change,
                },
                count,
            )
        };
        if result
            .as_ref()
            .is_ok_and(|output| output.status != CommandStatus::Complete)
        {
            self.restore_failed_command(checkpoint);
        } else if key != Key::Char('Y')
            && result
                .as_ref()
                .is_ok_and(|output| output.status == CommandStatus::Complete)
        {
            let command = if self.mode == Mode::Insert {
                self.insert_session
                    .as_mut()
                    .and_then(|session| session.repeat_operator.as_mut())
            } else if let Some(RepeatAction::Operator { command, .. }) = self.last_repeat.as_mut() {
                Some(command)
            } else {
                None
            };
            if let Some(command) = command {
                if let RepeatTarget::ViewLine(shape, applications) = command.target {
                    command.target = RepeatTarget::VisualViewLine(shape, applications);
                }
            }
        }
        result
    }

    pub(super) fn apply_visual_operator(
        &mut self,
        document: &mut Document,
        operator: Operator,
        command_count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        if let Some(output) = self.apply_mode_visual_operator(document, operator, command_count)? {
            return Ok(output);
        }
        let remembered = self.visual_anchor.map(|anchor| VisualMemory {
            exclusive: self.selection_exclusive,
            mode: self.mode,
            anchor,
            active: self.cursor,
            to_line_end: self.visual_to_line_end,
            block: None,
        });
        let shape = self.visual_repeat_shape(document);
        let extent = self.visual_extent(document);
        let cursor_before = self.cursor;
        let lines = document.hard_line_snapshot();
        // Vim leaves the cursor at the start of the yanked region, except
        // that a linewise yank keeps a cursor on a line above the anchor.
        let visual_yank_target = if extent.kind == MotionKind::Linewise
            && self
                .visual_anchor
                .is_some_and(|anchor| self.cursor < line_start(&lines, anchor))
        {
            self.cursor
        } else {
            extent.range.start
        };
        let deletion_class = ordinary_deletion_class(&lines, &extent);
        let register = self.requested_register.take();
        let command = VisualOperatorRepeat {
            operator,
            shape,
            application_count: command_count,
            register,
        };
        let before = document.revision();
        let mut output = self.apply_operator_with_application_count(
            document,
            operator,
            extent,
            register,
            deletion_class,
            command_count,
        )?;
        if output.status != CommandStatus::Complete {
            return Ok(output);
        }
        if operator == Operator::Yank {
            self.select_visual_yanked = self.select_visual_once;
            self.cursor = visual_yank_target;
            output.cursor_moved = self.cursor != cursor_before;
        }
        if document.revision() != before && !self.replaying && operator != Operator::Yank {
            if operator == Operator::Change {
                if let Some(session) = self.insert_session.as_mut() {
                    session.repeat_visual_operator = Some(command);
                }
            } else {
                self.last_repeat = Some(RepeatAction::VisualOperator {
                    command,
                    edits: None,
                });
            }
        }
        self.last_visual = remembered;
        self.update_visual_marks();
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_to_line_end = false;
        if operator != Operator::Change {
            self.mode = Mode::Normal;
        }
        output.mode_changed = true;
        Ok(output)
    }

    pub(super) fn replace_visual(
        &mut self,
        document: &mut Document,
        replacement_value: &RegisterValue,
    ) -> Result<CommandOutput, DocumentError> {
        let shape = self.visual_repeat_shape(document);
        self.remember_visual();
        let remembered = self.last_visual;
        let extent = self.visual_extent(document);
        let result_start = extent.range.start;
        let (mut output, replacement_len) =
            self.replace_visual_extent(document, extent, replacement_value)?;
        if output.document_changed {
            if let Some(remembered) = remembered {
                self.last_visual = Some(Self::visual_memory_for_result_range(
                    document,
                    remembered,
                    result_start..result_start.saturating_add(replacement_len),
                ));
            }
        }
        self.update_visual_marks();
        if output.document_changed && !self.replaying {
            self.last_repeat = Some(RepeatAction::VisualReplace {
                shape,
                value: replacement_value.clone(),
            });
        }
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.leave_visual();
        output.mode_changed = true;
        Ok(output)
    }

    pub(super) fn replace_visual_extent(
        &mut self,
        document: &mut Document,
        extent: MotionExtent,
        replacement_value: &RegisterValue,
    ) -> Result<(CommandOutput, usize), DocumentError> {
        let lines = document.hard_line_snapshot();
        let mut replacement = String::new();
        let mut hard_break_offsets = Vec::new();
        for range in lines
            .grapheme_ranges(extent.range.clone())
            .expect("a resolved Visual extent has logical grapheme boundaries")
        {
            if is_hard_line_separator(&lines, &range) {
                hard_break_offsets.push(replacement.len());
                replacement.push('\n');
            } else {
                let base = replacement.len();
                replacement.push_str(&replacement_value.text);
                hard_break_offsets.extend(
                    replacement_value
                        .hard_break_offsets()
                        .iter()
                        .map(|offset| base + *offset),
                );
            }
        }
        let value =
            RegisterValue::try_new(replacement, RegisterKind::Characterwise, hard_break_offsets)
                .expect("Visual replacement constructs valid hard-break metadata");
        let value = self.assist_input_payload(
            document,
            extent.range.clone(),
            BoundaryAffinity::Downstream,
            &value,
        )?;
        let replacement_len = value.text.len();
        let payload = FormattedTextPayload::new(
            &lines,
            value.text.clone(),
            value.hard_break_offsets().to_vec(),
        )
        .expect("Visual replacement constructs valid hard-break metadata");
        let before = document.revision();
        document.replace_with_formatted_payload(extent.range.clone(), payload)?;
        self.registers
            .set_last_insert(inserted_input_unit(&value, &replacement_value.text));
        self.cursor = normalize_normal_cursor_document(
            document,
            &document.hard_line_snapshot(),
            extent.range.start,
        );
        Ok((
            CommandOutput {
                document_changed: document.revision() != before,
                cursor_moved: true,
                ..CommandOutput::complete()
            },
            replacement_len,
        ))
    }

    fn visual_join(
        &mut self,
        document: &mut Document,
        insert_space: bool,
    ) -> Result<CommandOutput, DocumentError> {
        if let Some(output) = self.mode_visual_join(document, insert_space)? {
            return Ok(output);
        }
        let shape = self.visual_repeat_shape(document);
        self.remember_visual();
        let extent = self.visual_extent(document);
        let count = hard_line_count_for_range(&document.hard_line_snapshot(), &extent.range);
        self.cursor = extent.range.start;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.leave_visual();
        let before = document.revision();
        let mut output = self.join_hard_lines(document, count, count, insert_space)?;
        if document.revision() != before && !self.replaying {
            self.last_repeat = Some(RepeatAction::VisualJoin {
                shape,
                insert_space,
            });
        }
        output.mode_changed = true;
        Ok(output)
    }
}
