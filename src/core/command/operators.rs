//! Apply operators and record register, jump and repeat effects.
use super::navigation::{byte_offset_target, percentage_line};
use super::repetition::TextRepetitionError;
use super::text_queries::{covered_line_range, range_contains_hard_break};
use super::*;

impl CommandInterpreter {
    pub(super) fn apply_operator(
        &mut self,
        document: &mut Document,
        operator: Operator,
        extent: MotionExtent,
        register: Option<char>,
        deletion_class: DeletionClass,
    ) -> Result<CommandOutput, DocumentError> {
        self.apply_operator_with_application_count(
            document,
            operator,
            extent,
            register,
            deletion_class,
            1,
        )
    }

    pub(super) fn apply_operator_with_application_count(
        &mut self,
        document: &mut Document,
        operator: Operator,
        mut extent: MotionExtent,
        register: Option<char>,
        deletion_class: DeletionClass,
        application_count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        if document.format().is_markdown()
            && matches!(operator, Operator::Indent | Operator::Outdent)
        {
            return self.apply_preview_list_shift(
                document,
                extent.range,
                operator,
                application_count,
            );
        }
        if operator != Operator::Yank {
            document.require_modifiable()?;
        }
        if matches!(
            operator,
            Operator::Yank | Operator::Delete | Operator::Change
        ) {
            if let Err(output) =
                self.require_register_write_kind(register, operator == Operator::Yank)
            {
                return Ok(output);
            }
        }
        let lines = document.hard_line_snapshot();
        let retained_column = (!self.vim_options.flag("startofline")
            && extent.kind == MotionKind::Linewise)
            .then(|| options::logical_column(&lines, self.cursor));
        document.validate_hard_line_snapshot(&lines)?;
        if operator.is_format() {
            if document.format().is_markdown() {
                return self.apply_preview_format_operator(
                    document,
                    operator == Operator::FormatKeepCursor,
                    extent.range,
                    None,
                );
            }
            // Reflow never reads registers and counts complete hard lines
            // without flattening the document.
            let covered = Self::hard_lines_covered(&lines, &extent.range);
            return self.apply_format_operator(
                document,
                operator == Operator::FormatKeepCursor,
                covered,
            );
        }
        if matches!(
            operator,
            Operator::Indent | Operator::Outdent | Operator::Reindent
        ) {
            extent.range = covered_line_range(&lines, extent.range);
            extent.kind = MotionKind::Linewise;
        }
        let full_selection = matches!(self.mode, Mode::VisualCharacter | Mode::VisualLine)
            && extent.range.start == 0
            && extent.range.end == document.projection().text_tree().byte_len();
        if extent.range.is_empty()
            && !full_selection
            && operator != Operator::Change
            && !(operator == Operator::Delete && extent.kind == MotionKind::Linewise)
        {
            return Ok(CommandOutput::complete());
        }

        match operator {
            Operator::Yank => {
                let old_cursor = self.cursor;
                let mut value = register_value(document, &lines, &extent, register);
                if self.clipboard_copy_as_seen && value.clipboard_fragment().is_none() {
                    value.clipboard_fragment =
                        document.clipboard_fragment(extent.range.clone()).ok();
                }
                self.yank_register(register, value);
                self.note_affected_range(document, extent.range.clone(), false, false);
                self.set_line_end_mark(']', extent.kind == MotionKind::Linewise);
                self.cursor = if extent.kind != MotionKind::Linewise {
                    extent.range.start
                } else {
                    yank_cursor_after_motion(&lines, old_cursor, &extent)
                };
                Ok(CommandOutput {
                    cursor_moved: self.cursor != old_cursor,
                    ..CommandOutput::complete()
                })
            }
            Operator::Delete | Operator::Change => {
                let deletion_containment = (operator == Operator::Delete
                    && extent.kind == MotionKind::Linewise)
                    .then(|| {
                        crate::document::LineDeletionContainment::capture(document, &extent.range)
                    })
                    .flatten();
                let value = register_value(document, &lines, &extent, register);
                let inherited_typing = if operator == Operator::Change {
                    document.replacement_typing_context(extent.range.clone())?
                } else {
                    None
                };
                let mut edit_range = extent.range.clone();
                let mut replacement = "";
                let retained_indent = if operator == Operator::Change
                    && extent.kind == MotionKind::Linewise
                    && self.literal_indentation_at(document, extent.range.clone())
                    && self.indentation_options().autoindent
                {
                    let line = lines
                        .line_at_offset(edit_range.start)
                        .map_err(|_| DocumentError::AmbiguousProjection)?;
                    let content = lines
                        .slice_utf8(line.content_range())
                        .map_err(DocumentError::FormattedTextStorage)?;
                    let prefix = crate::document::leading_whitespace_len(&content);
                    edit_range.start += prefix;
                    content[..prefix].to_owned()
                } else {
                    String::new()
                };
                if extent.kind == MotionKind::Linewise
                    && operator == Operator::Change
                    && (edit_range.end < document.projection().text_tree().byte_len()
                        || lines
                            .previous_grapheme_boundary(edit_range.end)
                            .is_some_and(|start| {
                                is_hard_line_separator(&lines, &(start..edit_range.end))
                            }))
                {
                    replacement = "\n";
                }
                if operator == Operator::Change {
                    document.begin_edit_group();
                }
                let mut changed_cursor = None;
                let result = if full_selection && replacement.is_empty() {
                    document.clear_document_content()
                } else if operator == Operator::Delete && extent.kind == MotionKind::Linewise {
                    document.delete_lines(edit_range.clone())
                } else if operator == Operator::Change {
                    commit_model_with_cursor(
                        document,
                        ModelRequest::ApplyTextEdits {
                            document: document.id(),
                            revision: document.revision(),
                            edits: vec![TextEdit::new(edit_range.clone(), replacement)],
                        },
                        edit_range.start,
                        Association::BeforeInsertion,
                    )
                    .map(|cursor| changed_cursor = Some(cursor))
                } else {
                    document.replace(edit_range.clone(), replacement)
                };
                if let Err(error) = result {
                    if operator == Operator::Change {
                        document.end_edit_group();
                    }
                    return Err(error);
                }
                self.delete_register(register, value, deletion_class);
                self.cursor = changed_cursor.unwrap_or_else(|| {
                    edit_range
                        .start
                        .min(document.projection().text_tree().byte_len())
                });
                let deletion_boundary = self.cursor;
                let mut output = CommandOutput {
                    document_changed: true,
                    cursor_moved: true,
                    ..CommandOutput::complete()
                };
                if operator == Operator::Change {
                    self.typing_style.inherited = inherited_typing;
                    self.mode = Mode::Insert;
                    self.insert_session = Some(InsertSession {
                        placement: InsertPlacement::Before,
                        repeat_program: Some(EditSessionProgram::default()),
                        last_inserted: RegisterValue::characterwise(""),
                        entry_count: 1,
                        replaying_program: false,
                        preserve_normal_repeat: false,
                        unit_floor: self.cursor,
                        source_destination: None,
                        source_floor: None,
                        repeat_operator: None,
                        repeat_visual_operator: None,
                        replace_journal: Vec::new(),
                        indented_code_fence: None,
                        table_exit: None,
                    });
                    self.capture_generated_indent(document, retained_indent);
                    output.mode_changed = true;
                } else {
                    if extent.kind == MotionKind::Linewise && self.literal_indentation(document) {
                        self.cursor = cursor_after_linewise_deletion(document, self.cursor);
                    }
                    if let Some(column) = retained_column {
                        self.cursor = options::at_logical_column(
                            &document.hard_line_snapshot(),
                            self.cursor,
                            column,
                        );
                    }
                    self.cursor = normalize_normal_cursor_document(
                        document,
                        &document.hard_line_snapshot(),
                        self.cursor,
                    );
                    if extent.kind == MotionKind::Linewise {
                        self.finish_line_deletion_caret(
                            document,
                            deletion_containment,
                            deletion_boundary,
                        );
                    }
                }
                Ok(output)
            }
            Operator::Indent | Operator::Outdent | Operator::Reindent => {
                let edits = match indent_edits(
                    &lines,
                    &extent.range,
                    operator,
                    application_count,
                    self.indentation_options(),
                    self.vim_options.flag("shiftround"),
                ) {
                    Ok(edits) => edits,
                    Err(error) => return Ok(error.into_command_output()),
                };
                if edits.is_empty() {
                    return Ok(CommandOutput::complete());
                }
                let first = lines
                    .line_at_offset(extent.range.start)
                    .expect("valid shift start")
                    .index();
                let last_at = lines
                    .previous_grapheme_boundary(extent.range.end)
                    .unwrap_or(extent.range.start)
                    .max(extent.range.start);
                let last = lines
                    .line_at_offset(last_at)
                    .expect("valid shift end")
                    .index();
                document.validate_hard_line_snapshot(&lines)?;
                document.apply_edits(edits)?;
                self.note_shift_mark_range(document, first, last);
                let current = document.hard_line_snapshot();
                self.cursor = if let Some(column) = retained_column {
                    options::at_logical_column(&current, extent.range.start, column)
                } else {
                    first_nonblank_document(document, &current, extent.range.start)
                };
                Ok(CommandOutput {
                    document_changed: true,
                    cursor_moved: true,
                    ..CommandOutput::complete()
                })
            }
            Operator::Format | Operator::FormatKeepCursor => {
                unreachable!("reflow returned before register and extent policy")
            }
            Operator::ToggleCase | Operator::Lowercase | Operator::Uppercase | Operator::Rot13 => {
                let old = lines
                    .slice_utf8(extent.range.clone())
                    .map_err(DocumentError::FormattedTextStorage)?;
                let replacement = change_case(&old, operator);
                if old == replacement {
                    return Ok(CommandOutput::complete());
                }
                document.apply_edits(case_edits(&old, extent.range.start, operator))?;
                self.cursor = normalize_normal_cursor_document(
                    document,
                    &document.hard_line_snapshot(),
                    extent.range.start,
                );
                Ok(CommandOutput {
                    document_changed: true,
                    cursor_moved: true,
                    ..CommandOutput::complete()
                })
            }
        }
    }

    pub(super) fn apply_operator_with_repeat(
        &mut self,
        document: &mut Document,
        operator: Operator,
        extent: MotionExtent,
        register: Option<char>,
        target: RepeatTarget,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        self.apply_operator_with_repeat_and_application_count(
            document, operator, extent, register, target, count, 1,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_operator_with_repeat_and_application_count(
        &mut self,
        document: &mut Document,
        operator: Operator,
        extent: MotionExtent,
        register: Option<char>,
        target: RepeatTarget,
        count: usize,
        application_count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        let deletion_class =
            deletion_class_for_target(&document.hard_line_snapshot(), &extent, &target);
        let inclusive = extent.kind != MotionKind::Linewise
            && match &target {
                RepeatTarget::Motion(motion) => matches!(
                    motion,
                    OperatorMotion::LineEnd
                        | OperatorMotion::LastNonBlank
                        | OperatorMotion::WordEnd(_)
                        | OperatorMotion::WordEndBackward(_)
                        | OperatorMotion::MatchPair
                        | OperatorMotion::SearchMatch(_)
                ),
                RepeatTarget::TextObject(_) | RepeatTarget::Find(_) => true,
                _ => false,
            };
        let before = document.revision();
        let output = self.apply_operator_with_application_count(
            document,
            operator,
            extent,
            register,
            deletion_class,
            application_count,
        )?;
        if operator == Operator::Yank {
            if let Some(event) = self.pending_yank_event.as_mut() {
                event.inclusive = inclusive;
            }
        }
        if document.revision() != before && !self.replaying && operator != Operator::Yank {
            let command = OperatorRepeat {
                operator,
                target,
                count,
                register,
            };
            if operator == Operator::Change {
                if let Some(session) = self.insert_session.as_mut() {
                    session.repeat_operator = Some(command);
                }
            } else {
                self.last_repeat = Some(RepeatAction::Operator {
                    command,
                    edits: None,
                });
            }
        }
        Ok(output)
    }

    pub(super) fn apply_operator_motion_with_jump(
        &mut self,
        document: &mut Document,
        operator: Operator,
        extent: MotionExtent,
        register: Option<char>,
        motion: OperatorMotion,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        let destination = self.operator_jump_destination(document, motion, count);
        self.apply_operator_target_with_jump(
            document,
            operator,
            extent,
            register,
            OperatorTarget {
                repeat: RepeatTarget::Motion(motion),
                count,
                jump_destination: destination,
            },
        )
    }

    pub(super) fn apply_operator_target_with_jump(
        &mut self,
        document: &mut Document,
        operator: Operator,
        extent: MotionExtent,
        register: Option<char>,
        target: OperatorTarget,
    ) -> Result<CommandOutput, DocumentError> {
        let origin = self.cursor;
        let should_record = target
            .jump_destination
            .is_some_and(|destination| destination != origin);
        let before_revision = document.revision();
        let origin_anchor = should_record.then(|| {
            document.text_point(origin).ok().and_then(|point| {
                document
                    .text_anchor(
                        point,
                        Association::AfterInsertion,
                        BoundaryAffinity::Downstream,
                        DeletionRecovery::PreferFollowingThenPreceding,
                    )
                    .ok()
            })
        });
        let origin_anchor = origin_anchor.flatten();
        let jump_anchors = if should_record {
            self.jumps
                .iter()
                .map(|offset| {
                    document
                        .text_anchor(
                            document.text_point(*offset)?,
                            Association::AfterInsertion,
                            BoundaryAffinity::Downstream,
                            DeletionRecovery::PreferFollowingThenPreceding,
                        )
                        .map_err(|_| DocumentError::AmbiguousProjection)
                })
                .collect::<Result<Vec<_>, DocumentError>>()?
        } else {
            Vec::new()
        };
        let (result, map) = document.capture_position_maps(|document| {
            self.apply_operator_with_repeat(
                document,
                operator,
                extent,
                register,
                target.repeat,
                target.count,
            )
        });
        let output = result?;

        let succeeded = operator == Operator::Yank || before_revision != document.revision();
        if succeeded {
            let Some(origin_anchor) = origin_anchor else {
                return Ok(output);
            };
            let mapped_origin = if before_revision == document.revision() {
                Some(origin_anchor.offset())
            } else {
                mapped_anchor(&map, origin_anchor).ok().flatten()
            };
            if let Some(mapped_origin) = mapped_origin {
                if before_revision != document.revision() {
                    self.jumps = jump_anchors
                        .into_iter()
                        .map(|anchor| {
                            mapped_anchor(&map, anchor)
                                .ok()
                                .flatten()
                                .ok_or(DocumentError::AmbiguousProjection)
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    self.jumps_revision = Some(document.revision());
                }
                self.record_jump(document, mapped_origin, self.cursor);
            }
        }
        Ok(output)
    }

    fn operator_jump_destination(
        &self,
        document: &Document,
        motion: OperatorMotion,
        count: usize,
    ) -> Option<usize> {
        let lines = document.hard_line_snapshot();
        let origin = self.cursor.min(lines.text_length());
        match motion {
            OperatorMotion::Sentence(forward) => {
                Some(move_sentence(&lines, origin, forward, count))
            }
            OperatorMotion::Paragraph(forward) => Some(text::move_document_paragraph(
                document, origin, forward, count,
            )),
            OperatorMotion::MatchPair => matching_pair(&lines, origin, self.match_rules()),
            OperatorMotion::Percentage => {
                Some(nth_line_start(&lines, percentage_line(&lines, count)?))
            }
            OperatorMotion::LastLine => Some(nth_line_start(&lines, line_count(&lines))),
            OperatorMotion::FirstLine => Some(nth_line_start(&lines, count)),
            OperatorMotion::Byte => Some(byte_offset_target(document, count)),
            OperatorMotion::Bracket(motion) => self
                .bracket_destination(document, motion, count, true)
                .map(|target| target.offset),
            _ => None,
        }
    }
}

fn yank_cursor_after_motion(
    lines: &HardLineSnapshot,
    origin: usize,
    extent: &MotionExtent,
) -> usize {
    if extent.kind != MotionKind::Linewise {
        return extent.range.start;
    }

    let origin_line = line_start(lines, origin);
    if extent.range.start >= origin_line {
        // A doubled or forward linewise yank leaves the cursor exactly where
        // it started, including its nonzero column.
        return origin;
    }

    // A backward linewise motion lands on the destination line while
    // preserving the origin's logical column, clamped for a shorter line.
    position_at_column(lines, extent.range.start, grapheme_column(lines, origin))
}

pub(super) fn ordinary_deletion_class(
    lines: &HardLineSnapshot,
    extent: &MotionExtent,
) -> DeletionClass {
    if extent.kind == MotionKind::Linewise || range_contains_hard_break(lines, &extent.range) {
        DeletionClass::Large
    } else {
        DeletionClass::Small
    }
}

pub(super) fn deletion_class_for_target(
    lines: &HardLineSnapshot,
    extent: &MotionExtent,
    target: &RepeatTarget,
) -> DeletionClass {
    let within_line = extent.kind == MotionKind::Characterwise
        && !range_contains_hard_break(lines, &extent.range);
    let exceptional = matches!(
        target,
        RepeatTarget::Motion(
            OperatorMotion::Sentence(_)
                | OperatorMotion::Paragraph(_)
                | OperatorMotion::MatchPair
                | OperatorMotion::Percentage
        )
    ) || matches!(
        target,
        RepeatTarget::Mark {
            linewise: false,
            ..
        } | RepeatTarget::Search(_)
    );
    if exceptional {
        DeletionClass::Exceptional { within_line }
    } else if within_line {
        DeletionClass::Small
    } else {
        DeletionClass::Large
    }
}

pub(super) fn indent_edits(
    lines: &HardLineSnapshot,
    range: &Range<usize>,
    operator: Operator,
    count: usize,
    options: crate::document::IndentationOptions,
    round: bool,
) -> Result<Vec<TextEdit>, TextRepetitionError> {
    let _shift_width = options
        .shift_width()
        .checked_mul(count)
        .filter(|width| *width <= isize::MAX as usize)
        .ok_or_else(|| TextRepetitionError::new(count))?;
    let first = lines
        .line_at_offset(range.start)
        .expect("valid indent start")
        .index();
    let last_offset = lines
        .previous_grapheme_boundary(range.end)
        .unwrap_or(range.start);
    let last = lines
        .line_at_offset(last_offset)
        .expect("valid indent end")
        .index();
    // The autoindent provider copies the preceding nonblank hard line. A
    // bounded lookback avoids scanning an arbitrarily large blank region.
    let mut previous = 0;
    for index in (first.saturating_sub(512)..first).rev() {
        let line = lines.line(index).expect("valid preceding line");
        let text = lines
            .slice_utf8(line.content_range())
            .expect("validated line");
        let len = crate::document::leading_whitespace_len(&text);
        if len < text.len() {
            previous = options.columns(&text[..len]);
            break;
        }
    }
    let mut edits = Vec::new();
    for info in lines.lines(first..last + 1).expect("valid indent lines") {
        let content = info.content_range();
        let line = lines
            .slice_utf8(content.clone())
            .expect("validated indent line");
        if line.is_empty() {
            continue;
        }
        let whitespace = crate::document::leading_whitespace_len(&line);
        let old_columns = options.columns(&line[..whitespace]);
        let columns = match operator {
            Operator::Indent | Operator::Outdent => options::shifted_columns(
                old_columns,
                options.shift_width(),
                count,
                operator == Operator::Indent,
                round,
            )
            .ok_or_else(|| TextRepetitionError::new(count))?,
            Operator::Reindent => {
                if whitespace == line.len() {
                    0
                } else {
                    previous
                }
            }
            _ => unreachable!(),
        };
        if whitespace != line.len() {
            previous = columns;
        }
        let replacement = options
            .try_whitespace(0, columns)
            .map_err(|_| TextRepetitionError::new(count))?;
        if replacement != line[..whitespace] {
            edits.push(TextEdit::new(
                content.start..content.start + whitespace,
                replacement,
            ));
        }
    }
    Ok(edits)
}

pub(super) fn change_case(text: &str, operator: Operator) -> String {
    match operator {
        Operator::Lowercase => text.to_lowercase(),
        Operator::Uppercase => text.to_uppercase(),
        Operator::Rot13 => text.chars().map(crate::document::rot13).collect(),
        Operator::ToggleCase => text
            .chars()
            .flat_map(|character| {
                if character.is_lowercase() {
                    character.to_uppercase().collect::<Vec<_>>()
                } else {
                    character.to_lowercase().collect::<Vec<_>>()
                }
            })
            .collect(),
        _ => unreachable!(),
    }
}

pub(super) fn case_edits(text: &str, start: usize, operator: Operator) -> Vec<TextEdit> {
    text.grapheme_indices(true)
        .filter_map(|(offset, grapheme)| {
            let replacement = change_case(grapheme, operator);
            (replacement != grapheme).then(|| {
                TextEdit::new(start + offset..start + offset + grapheme.len(), replacement)
            })
        })
        .collect()
}
