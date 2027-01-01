//! Apply edits to a resolved Visual Block selection.
use super::block_insert::merge_same_boundary_insertions;
use super::block_paste::block_row_replacement_plans;
use super::insert_session::is_single_semantic_hard_break;
use super::operators::indent_edits;
use super::*;

impl CommandInterpreter {
    pub(super) fn apply_visual_block_shift(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        operator: Operator,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        let resolved = match self.resolved_visual_block(document, context) {
            Ok(resolved) => resolved,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let repeat_shape = match self.visual_block_repeat_shape(&resolved) {
            Ok(shape) => shape,
            Err(error) => return Ok(visual_block_error(error)),
        };
        self.requested_register = None;
        let Some(shift_width) = self.indentation_options().shift_width().checked_mul(count) else {
            return Ok(CommandOutput {
                status: CommandStatus::Error("Visual Block shift count is too large".into()),
                ..CommandOutput::complete()
            });
        };
        let mut edits = Vec::new();
        let mut target = self.cursor;
        match operator {
            Operator::Indent | Operator::Outdent => {
                let options = self.indentation_options();
                let lines = document.hard_line_snapshot();
                for row in resolved
                    .rows
                    .iter()
                    .filter(|row| row.ranges.iter().any(|range| !range.is_empty()))
                {
                    let at = row.visual_left.point.text_offset;
                    let start = line_start(&lines, at);
                    let row_end = context.snapshot.rows[row.row_index].text_range.end;
                    let before = lines
                        .slice_utf8(start..at)
                        .expect("validated block indent prefix");
                    let remaining = lines.slice_utf8(at..row_end).expect("validated block row");
                    let whitespace = crate::document::leading_whitespace_len(&remaining);
                    let column = options.columns(&before);
                    let old_end = crate::document::indentation_end_column(
                        column,
                        &remaining[..whitespace],
                        options.tabstop as usize,
                    );
                    let end = if operator == Operator::Indent {
                        let Some(end) = old_end.checked_add(shift_width) else {
                            return Ok(repetition_too_large(count));
                        };
                        end
                    } else {
                        column + (old_end - column).saturating_sub(shift_width)
                    };
                    let replacement = match options.try_whitespace(column, end) {
                        Ok(value) => value,
                        Err(_) => return Ok(repetition_too_large(count)),
                    };
                    if replacement != remaining[..whitespace] {
                        if edits.is_empty() {
                            target = at;
                        }
                        edits.push(TextEdit::new(at..at + whitespace, replacement));
                    }
                }
                edits = merge_same_boundary_insertions(edits);
            }
            Operator::Reindent => {
                let mut hard_lines = resolved
                    .rows
                    .iter()
                    .map(|row| row.hard_line_index)
                    .collect::<Vec<_>>();
                hard_lines.sort_unstable();
                hard_lines.dedup();
                let mut cursor = 0;
                while cursor < hard_lines.len() {
                    let first = hard_lines[cursor];
                    let mut last = first;
                    cursor += 1;
                    while cursor < hard_lines.len() && hard_lines[cursor] == last + 1 {
                        last = hard_lines[cursor];
                        cursor += 1;
                    }
                    let Some(start) = document.line_start(first) else {
                        continue;
                    };
                    let Some(end) = document.line_end(last) else {
                        continue;
                    };
                    let line_edits = match indent_edits(
                        &document.hard_line_snapshot(),
                        &(start..end),
                        Operator::Reindent,
                        1,
                        self.indentation_options(),
                        self.vim_options.flag("shiftround"),
                    ) {
                        Ok(edits) => edits,
                        Err(error) => return Ok(error.into_command_output()),
                    };
                    if edits.is_empty() && !line_edits.is_empty() {
                        target = start;
                    }
                    edits.extend(line_edits);
                }
            }
            _ => unreachable!("Visual Block shift accepts only >, <, and ="),
        }

        let before = document.revision();
        // Even a no-op is routed through exactly one batch preparation call.
        apply_block_edits(document, edits)?;
        let changed = document.revision() != before;
        self.cursor = if operator == Operator::Reindent {
            first_nonblank_document(
                document,
                &document.hard_line_snapshot(),
                target.min(document.projection().text_tree().byte_len()),
            )
        } else {
            normalize_normal_cursor_document(
                document,
                &document.hard_line_snapshot(),
                target.min(document.projection().text_tree().byte_len()),
            )
        };
        if !self.replaying {
            self.last_repeat = Some(RepeatAction::VisualBlock(VisualBlockRepeat {
                shape: repeat_shape,
                action: VisualBlockRepeatAction::Shift {
                    operator,
                    application_count: count,
                },
            }));
        }
        self.leave_visual_block();
        Ok(CommandOutput {
            cursor_moved: true,
            document_changed: changed,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn apply_visual_block_operator(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        operator: Operator,
    ) -> Result<CommandOutput, DocumentError> {
        let resolved = match self.resolved_visual_block(document, context) {
            Ok(resolved) => resolved,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let repeat_shape = match self.visual_block_repeat_shape(&resolved) {
            Ok(shape) => shape,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let target = resolved
            .range_set
            .segments
            .first()
            .map_or(self.cursor, |segment| segment.range.start);
        let register = self.requested_register.take();
        if operator.is_format() {
            // A block formats complete touched rows, not a pixel rectangle.
            // Preview rows remain bounded visible fragments; literal rows expand
            // to their hard lines regardless of soft wrapping.
            let (first, last) = resolved
                .rows
                .iter()
                .fold((usize::MAX, 0), |(low, high), row| {
                    (low.min(row.hard_line_index), high.max(row.hard_line_index))
                });
            if first == usize::MAX {
                return Ok(CommandOutput::complete());
            }
            let before = document.revision();
            let output = if document.format().is_markdown() {
                let first_row = resolved.rows.iter().map(|row| row.row_index).min().unwrap();
                let last_row = resolved.rows.iter().map(|row| row.row_index).max().unwrap();
                self.apply_preview_format_operator(
                    document,
                    operator == Operator::FormatKeepCursor,
                    context.snapshot.rows[first_row].text_range.start
                        ..context.snapshot.rows[last_row].text_range.end,
                    Some(context.snapshot.rows[last_row].text_range.start),
                )?
            } else {
                self.apply_format_operator(
                    document,
                    operator == Operator::FormatKeepCursor,
                    first..last + 1,
                )?
            };
            if output.status != CommandStatus::Complete {
                return Ok(output);
            }
            if !self.replaying && document.revision() != before {
                self.last_repeat = Some(RepeatAction::VisualBlock(VisualBlockRepeat {
                    shape: repeat_shape,
                    action: VisualBlockRepeatAction::Operator { operator, register },
                }));
            }
            self.leave_visual_block();
            return Ok(CommandOutput {
                cursor_moved: true,
                document_changed: output.document_changed,
                mode_changed: true,
                ..CommandOutput::complete()
            });
        }
        if matches!(operator, Operator::Delete | Operator::Yank) {
            if let Err(output) =
                self.require_register_write_kind(register, operator == Operator::Yank)
            {
                return Ok(output);
            }
        }
        let selected = block_register_value(document, &resolved, register);
        let edits = match operator {
            Operator::Delete => delete_text_edits(&resolved),
            Operator::ToggleCase | Operator::Lowercase | Operator::Uppercase | Operator::Rot13 => {
                let lines = document.hard_line_snapshot();
                let mut edits = Vec::new();
                for segment in &resolved.range_set.segments {
                    let old = lines
                        .slice_utf8(segment.range.clone())
                        .map_err(DocumentError::FormattedTextStorage)?;
                    let replacement = change_case(&old, operator);
                    if old != replacement {
                        edits.push(TextEdit::new(segment.range.clone(), replacement));
                    }
                }
                edits
            }
            Operator::Yank => Vec::new(),
            _ => {
                return Ok(CommandOutput::unsupported(
                    "operator has no visual block implementation",
                ));
            }
        };
        let changed = !edits.is_empty();
        if changed {
            apply_block_edits(document, edits)?;
        }
        match operator {
            Operator::Delete => self.delete_register(
                register,
                selected,
                visual_block_deletion_class(resolved.rows.len()),
            ),
            Operator::Yank => {
                self.yank_register(register, selected);
                if let (Some(first), Some(last)) = (
                    resolved.range_set.segments.first(),
                    resolved.range_set.segments.last(),
                ) {
                    self.note_affected_range(
                        document,
                        first.range.start..last.range.end,
                        false,
                        false,
                    );
                }
            }
            _ => {}
        }
        if operator == Operator::Yank && self.select_visual_once {
            // A native copy reads this exact rectangle. Keep both persistent
            // endpoints and its current geometry for the return to Select.
            self.remember_visual_block();
            return Ok(CommandOutput {
                mode_changed: true,
                ..CommandOutput::complete()
            });
        }
        self.cursor = normalize_normal_cursor_document(
            document,
            &document.hard_line_snapshot(),
            target.min(document.projection().text_tree().byte_len()),
        );
        if !self.replaying && operator != Operator::Yank {
            self.last_repeat = Some(RepeatAction::VisualBlock(VisualBlockRepeat {
                shape: repeat_shape,
                action: VisualBlockRepeatAction::Operator { operator, register },
            }));
        }
        self.leave_visual_block();
        Ok(CommandOutput {
            cursor_moved: true,
            document_changed: operator != Operator::Yank && changed,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }

    /// Visual Block `CTRL-A`/`CTRL-X`: each row's first number inside the block.
    pub(super) fn apply_visual_block_number_change(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        count: usize,
        subtract: bool,
        progressive: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let resolved = match self.resolved_visual_block(document, context) {
            Ok(resolved) => resolved,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let repeat_shape = match self.visual_block_repeat_shape(&resolved) {
            Ok(shape) => shape,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let regions: Vec<Range<usize>> = resolved
            .range_set
            .segments
            .iter()
            .map(|segment| segment.range.clone())
            .collect();
        let start = regions.first().map_or(self.cursor, |region| region.start);
        self.requested_register = None;
        let changed =
            self.change_region_numbers(document, &regions, start, count, subtract, progressive)?;
        if changed && !self.replaying {
            self.last_repeat = Some(RepeatAction::VisualBlock(VisualBlockRepeat {
                shape: repeat_shape,
                action: VisualBlockRepeatAction::NumberChange {
                    count,
                    subtract,
                    progressive,
                },
            }));
        }
        self.leave_visual_block();
        Ok(CommandOutput {
            cursor_moved: true,
            document_changed: changed,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn apply_visual_block_replace(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        replacement: &RegisterValue,
    ) -> Result<CommandOutput, DocumentError> {
        let resolved = match self.resolved_visual_block(document, context) {
            Ok(resolved) => resolved,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let repeat_shape = match self.visual_block_repeat_shape(&resolved) {
            Ok(shape) => shape,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let target = resolved
            .range_set
            .segments
            .first()
            .map_or(self.cursor, |segment| segment.range.start);
        // Visual `r` is a pure replacement, not a delete followed by an
        // insertion. A syntactic register prefix is consumed but no register
        // is read, checked for writability, or updated.
        self.requested_register.take();
        let lines = document.hard_line_snapshot();
        let plans = if is_single_semantic_hard_break(replacement) {
            // Vim's Visual Block r<Enter> splits every nonempty selected row
            // once, independent of the rectangle width. Discontiguous logical
            // ranges on one bidi row still form one visual replacement.
            let payloads = resolved
                .rows
                .iter()
                .map(|row| {
                    row.ranges
                        .iter()
                        .any(|range| !range.is_empty())
                        .then(|| StructuredFragment::from_register(replacement))
                })
                .collect::<Vec<_>>();
            block_row_replacement_plans(&resolved, &payloads)
        } else {
            let mut plans = Vec::new();
            for segment in resolved
                .range_set
                .segments
                .iter()
                .filter(|segment| segment.grapheme_count > 0)
            {
                let repeated =
                    match checked_register_repetition(replacement, segment.grapheme_count) {
                        Ok(repeated) => repeated,
                        Err(error) => return Ok(error.into_command_output()),
                    };
                plans.push(PlannedFormattedEdit::from_register(
                    segment.range.clone(),
                    &repeated,
                ));
            }
            plans
        };
        let before = document.revision();
        let has_plans = !plans.is_empty();
        let mapped_target = if !has_plans {
            target
        } else {
            commit_planned_formatted_edits(
                self,
                document,
                &lines,
                plans,
                target,
                Association::BeforeInsertion,
            )?
        };
        self.cursor = normalize_normal_cursor_document(
            document,
            &document.hard_line_snapshot(),
            mapped_target.min(document.projection().text_tree().byte_len()),
        );
        let changed = document.revision() != before;
        if !self.replaying {
            self.last_repeat = Some(RepeatAction::VisualBlock(VisualBlockRepeat {
                shape: repeat_shape,
                action: VisualBlockRepeatAction::Replace {
                    replacement: replacement.clone(),
                },
            }));
        }
        self.leave_visual_block();
        Ok(CommandOutput {
            cursor_moved: true,
            document_changed: changed,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn visual_block_join(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        insert_space: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let resolved = match self.resolved_visual_block(document, context) {
            Ok(resolved) => resolved,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let repeat_shape = match self.visual_block_repeat_shape(&resolved) {
            Ok(shape) => shape,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let Some(first_line) = resolved.rows.first().map(|row| row.hard_line_index) else {
            return Ok(visual_block_error(VisualBlockError::EmptyLayout));
        };
        let last_line = resolved
            .rows
            .last()
            .map_or(first_line, |row| row.hard_line_index);
        let count = last_line.saturating_sub(first_line).saturating_add(1);
        let lines = document.hard_line_snapshot();
        self.cursor = lines
            .line(first_line)
            .expect("a resolved block row names an existing hard line")
            .content_range()
            .start;
        self.leave_visual_block();
        let before = document.revision();
        let mut output = self.join_hard_lines(document, count, count, insert_space)?;
        if document.revision() != before && !self.replaying {
            self.last_repeat = Some(RepeatAction::VisualBlock(VisualBlockRepeat {
                shape: repeat_shape,
                action: VisualBlockRepeatAction::Join { insert_space },
            }));
        }
        output.mode_changed = true;
        Ok(output)
    }
}

pub(super) fn visual_block_error(error: VisualBlockError) -> CommandOutput {
    if let VisualBlockError::NeedsLayout(demand) = error {
        return layout_error(LayoutMotionError::OutsideMaterializedCoverage(demand));
    }
    CommandOutput {
        status: CommandStatus::VisualBlockError(error),
        ..CommandOutput::complete()
    }
}

pub(super) fn block_register_value(
    document: &Document,
    resolved: &ResolvedBlockSelection,
    requested: Option<char>,
) -> RegisterValue {
    let tree = document.projection().text_tree();
    let mut result = String::new();
    for (index, row) in resolved.rows.iter().enumerate() {
        if index > 0 {
            result.push('\n');
        }
        for range in &row.ranges {
            tree.append_to(range.clone(), &mut result)
                .expect("resolved block ranges are scalar aligned");
        }
    }
    let mut value = RegisterValue::blockwise(result);
    if matches!(requested, Some('+' | '*'))
        && document.format() != crate::document::Format::PlainText
    {
        let rows = resolved
            .rows
            .iter()
            .map(|row| row.ranges.clone())
            .collect::<Vec<_>>();
        value.clipboard_fragment = document.clipboard_fragment_rows(&rows).ok();
    }
    value
}

pub(super) fn visual_block_deletion_class(row_count: usize) -> DeletionClass {
    if row_count <= 1 {
        DeletionClass::Small
    } else {
        DeletionClass::Large
    }
}
