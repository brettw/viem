//! Replay the last change, including visual shapes and operator targets.
use super::operator_motion::{exclusive_search_extent, operator_mark_extent};
use super::operators::deletion_class_for_target;
use super::text_queries::hard_line_count_for_range;
use super::*;

impl CommandInterpreter {
    pub(super) fn repeat_last_change(
        &mut self,
        document: &mut Document,
        override_count: Option<usize>,
    ) -> Result<CommandOutput, DocumentError> {
        let Some(action) = self.last_repeat.clone() else {
            return Ok(CommandOutput {
                status: CommandStatus::Error("no previous change".into()),
                ..CommandOutput::complete()
            });
        };
        self.replaying = true;
        document.begin_edit_group();
        let result = self.execute_repeat_action(document, action, override_count);
        document.end_edit_group();
        self.replaying = false;
        result
    }

    fn execute_repeat_action(
        &mut self,
        document: &mut Document,
        action: RepeatAction,
        override_count: Option<usize>,
    ) -> Result<CommandOutput, DocumentError> {
        match action {
            RepeatAction::Noop => Ok(CommandOutput::complete()),
            RepeatAction::NumberChange { count, subtract } => self.change_number(
                document,
                choose_repeat_count(override_count, count),
                subtract,
            ),
            RepeatAction::DeleteForward { count } => self.delete_characters(
                document,
                choose_repeat_count(override_count, count),
                None,
                false,
            ),
            RepeatAction::DeleteBackward { count } => self.delete_characters(
                document,
                choose_repeat_count(override_count, count),
                None,
                true,
            ),
            RepeatAction::ReplaceCharacter { count, value } => self.replace_characters(
                document,
                choose_repeat_count(override_count, count),
                &value,
                None,
            ),
            RepeatAction::Insert {
                placement,
                program,
                count,
            } => {
                let repetitions = choose_repeat_count(override_count, count);
                Self::validate_edit_session_encoding(document, &program)?;
                if let Err(error) = Self::validate_edit_session_repetition(
                    &program,
                    repetitions,
                    matches!(
                        placement,
                        InsertPlacement::OpenBelow | InsertPlacement::OpenAbove
                    ),
                ) {
                    return Ok(error.into_command_output());
                }
                let mut output = match placement {
                    InsertPlacement::OpenBelow => self.open_line(document, false, 1)?,
                    InsertPlacement::OpenAbove => self.open_line(document, true, 1)?,
                    _ => self.enter_insert(document, placement, 1),
                };
                output.merge(self.replay_edit_session_program(
                    document,
                    &program,
                    repetitions,
                    false,
                )?);
                output.merge(self.finish_insert(document)?);
                Ok(output)
            }
            RepeatAction::Join {
                count,
                insert_space,
            } => self.join_lines(
                document,
                choose_repeat_count(override_count, count),
                insert_space,
            ),
            RepeatAction::Operator { command, edits } => {
                self.repeat_operator(document, command, edits, override_count)
            }
            RepeatAction::VisualOperator { command, edits } => {
                // Vim deliberately ignores a count supplied to dot when the
                // recorded change originated from a Visual selection.
                self.repeat_visual_operator(document, command, edits)
            }
            RepeatAction::VisualReplace { shape, value } => {
                let extent = self.resolve_visual_repeat_extent(document, shape);
                self.replace_visual_extent(document, extent, &value)
                    .map(|(output, _)| output)
            }
            RepeatAction::VisualJoin {
                shape,
                insert_space,
            } => {
                let extent = self.resolve_visual_repeat_extent(document, shape);
                let count =
                    hard_line_count_for_range(&document.hard_line_snapshot(), &extent.range);
                self.cursor = extent.range.start;
                self.join_lines(document, count, insert_space)
            }
            RepeatAction::VisualNumberChange {
                shape,
                count,
                subtract,
                progressive,
            } => {
                // Like Vim's Visual operators, dot reuses the recorded count.
                let extent = self.resolve_visual_repeat_extent(document, shape);
                let regions = number_change::line_regions(
                    &document.hard_line_snapshot(),
                    extent.range.clone(),
                );
                let changed = self.change_region_numbers(
                    document,
                    &regions,
                    extent.range.start,
                    count,
                    subtract,
                    progressive,
                )?;
                Ok(CommandOutput {
                    document_changed: changed,
                    cursor_moved: true,
                    ..CommandOutput::complete()
                })
            }
            RepeatAction::VisualBlock(_) => Ok(layout_required("Visual Block repeat")),
            RepeatAction::Paste {
                before,
                follow,
                count,
                register,
            } => {
                self.requested_register = Some(register);
                let count = choose_repeat_count(override_count, count);
                if follow {
                    self.paste_after_and_follow(document, before, count)
                } else {
                    self.paste(document, before, count)
                }
            }
        }
    }

    pub(super) fn repeat_visual_operator(
        &mut self,
        document: &mut Document,
        command: VisualOperatorRepeat,
        edits: Option<EditSessionProgram>,
    ) -> Result<CommandOutput, DocumentError> {
        if let Some(program) = edits.as_ref() {
            Self::validate_edit_session_encoding(document, program)?;
            if let Err(error) = Self::validate_edit_session_repetition(program, 1, false) {
                return Ok(error.into_command_output());
            }
        }
        let extent = self.resolve_visual_repeat_extent(document, command.shape);
        let deletion_class = ordinary_deletion_class(&document.hard_line_snapshot(), &extent);
        let mut output = self.apply_operator_with_application_count(
            document,
            command.operator,
            extent,
            command.register,
            deletion_class,
            command.application_count,
        )?;
        if command.operator == Operator::Change {
            if let Some(program) = edits {
                output.merge(self.replay_edit_session_program(document, &program, 1, false)?);
            }
            output.merge(self.finish_insert(document)?);
        }
        Ok(output)
    }

    pub(super) fn repeat_operator(
        &mut self,
        document: &mut Document,
        command: OperatorRepeat,
        edits: Option<EditSessionProgram>,
        override_count: Option<usize>,
    ) -> Result<CommandOutput, DocumentError> {
        let count = if matches!(command.target, RepeatTarget::VisualViewLine(..)) {
            command.count
        } else {
            choose_repeat_count(override_count, command.count)
        };
        if let Some(program) = edits.as_ref() {
            Self::validate_edit_session_encoding(document, program)?;
            if let Err(error) = Self::validate_edit_session_repetition(program, 1, false) {
                return Ok(error.into_command_output());
            }
        }
        if command.operator == Operator::ToggleCase
            && matches!(command.target, RepeatTarget::Characters)
        {
            return self.toggle_at_cursor(document, count);
        }
        if let RepeatTarget::PhysicalLineAddress(motion) = command.target {
            let mut output = self.apply_physical_address_operator(
                document,
                command.operator,
                motion,
                count,
                command.register,
            )?;
            if command.operator == Operator::Change {
                if let Some(program) = edits {
                    output.merge(self.replay_edit_session_program(document, &program, 1, false)?);
                }
                output.merge(self.finish_insert(document)?);
            }
            return Ok(output);
        }
        if let RepeatTarget::ViewLine(shape, applications)
        | RepeatTarget::VisualViewLine(shape, applications) = command.target
        {
            let mut output = self.apply_mode_line_operator_repeated(
                document,
                command.operator,
                shape,
                count,
                command.register,
                applications,
            )?;
            if command.operator == Operator::Change {
                if let Some(program) = edits {
                    output.merge(self.replay_edit_session_program(document, &program, 1, false)?);
                }
                output.merge(self.finish_insert(document)?);
            }
            return Ok(output);
        }
        let extent = match &command.target {
            RepeatTarget::ViewLine(..)
            | RepeatTarget::VisualViewLine(..)
            | RepeatTarget::PhysicalLineAddress(..) => unreachable!("handled above"),
            RepeatTarget::Motion(motion) => {
                self.resolve_operator_extent(document, command.operator, *motion, count)
            }
            RepeatTarget::Lines => Some(MotionExtent {
                range: linewise_range(&document.hard_line_snapshot(), self.cursor, count),
                kind: MotionKind::Linewise,
            }),
            RepeatTarget::TextObject(object) => {
                match resolve_document_text_object(
                    document,
                    self.cursor,
                    *object,
                    count,
                    self.vim_options.keywords(),
                    self.match_rules(),
                ) {
                    Ok(range) => Some(text_object_extent(document, *object, range)),
                    Err(error) => {
                        return Ok(CommandOutput {
                            status: CommandStatus::Error(format!(
                                "text object could not be resolved: {error:?}"
                            )),
                            ..CommandOutput::complete()
                        });
                    }
                }
            }
            RepeatTarget::Find(find) => {
                let lines = document.hard_line_snapshot();
                let Some(target) = find_character(
                    &lines,
                    self.cursor,
                    &find.needle,
                    find.forward,
                    find.till,
                    count,
                ) else {
                    return Ok(CommandOutput {
                        status: CommandStatus::SearchNotFound,
                        ..CommandOutput::complete()
                    });
                };
                let range = if target < self.cursor {
                    target..advance_graphemes(&document.hard_line_snapshot(), self.cursor, 1)
                } else {
                    self.cursor..advance_graphemes(&document.hard_line_snapshot(), target, 1)
                };
                Some(MotionExtent {
                    range,
                    kind: MotionKind::Characterwise,
                })
            }
            RepeatTarget::Mark { name, linewise } => {
                let Some(&marked) = self.marks.get(name) else {
                    return Ok(CommandOutput {
                        status: CommandStatus::Error(format!("mark {name} is not set")),
                        ..CommandOutput::complete()
                    });
                };
                Some(
                    operator_mark_extent(
                        &document.hard_line_snapshot(),
                        self.cursor,
                        marked.min(document.projection().text_tree().byte_len()),
                        *linewise,
                    )
                    .0,
                )
            }
            RepeatTarget::Search(search) => match search_destination_with_navigation(
                &document.hard_line_snapshot(),
                self.cursor,
                search.direction,
                &search.pattern,
                count,
                self.search_options,
                &search.navigation,
            ) {
                Ok(Some(destination)) => {
                    Some(exclusive_search_extent(document, self.cursor, destination))
                }
                Ok(None) => {
                    return Ok(CommandOutput {
                        status: CommandStatus::SearchNotFound,
                        ..CommandOutput::complete()
                    });
                }
                Err(error) => {
                    return Ok(CommandOutput {
                        status: CommandStatus::Error(error),
                        ..CommandOutput::complete()
                    });
                }
            },
            RepeatTarget::Characters => Some(MotionExtent {
                range: self.cursor
                    ..advance_graphemes(&document.hard_line_snapshot(), self.cursor, count)
                        .min(line_end(&document.hard_line_snapshot(), self.cursor)),
                kind: MotionKind::Characterwise,
            }),
        };
        let Some(extent) = extent else {
            return Ok(CommandOutput::complete());
        };
        let deletion_class =
            deletion_class_for_target(&document.hard_line_snapshot(), &extent, &command.target);
        let mut output = self.apply_operator(
            document,
            command.operator,
            extent,
            command.register,
            deletion_class,
        )?;
        if command.operator == Operator::Change {
            if let Some(program) = edits {
                output.merge(self.replay_edit_session_program(document, &program, 1, false)?);
            }
            output.merge(self.finish_insert(document)?);
        }
        Ok(output)
    }
}

pub(super) fn choose_repeat_count(requested: Option<usize>, recorded: usize) -> usize {
    requested.unwrap_or(recorded).max(1)
}
