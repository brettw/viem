//! Place register rows in layout space for Normal and Visual Block puts.
use super::block_operators::visual_block_deletion_class;
use super::paste::script_block_row_with_padding;
use super::*;

impl CommandInterpreter {
    pub(super) fn visual_block_paste(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        preserve_unnamed: bool,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        self.visual_block_paste_impl(document, context, preserve_unnamed, count, false)
    }

    pub(super) fn visual_block_paste_impl(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        preserve_unnamed: bool,
        count: usize,
        native: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let resolved = match self.resolved_visual_block(document, context) {
            Ok(resolved) => resolved,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let repeat_shape = match self.visual_block_repeat_shape(&resolved) {
            Ok(shape) => shape,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let register_name = self.requested_register.take().unwrap_or('"');
        let register = match self.require_register_value(document, register_name) {
            Ok(register) => register,
            Err(output) => return Ok(output),
        };
        if register.text.is_empty() && !native {
            return Ok(CommandOutput {
                status: CommandStatus::Error(format!("empty register {register_name}")),
                ..CommandOutput::complete()
            });
        }
        let replaced = block_register_value(document, &resolved, None);
        let target = resolved.rows.first().map_or(self.cursor, |row| {
            row.ranges
                .iter()
                .find(|range| !range.is_empty())
                .map_or(row.visual_left.point.text_offset, |range| range.start)
        });
        let lines = document.hard_line_snapshot();
        let mut linewise_cursor_offset = None;
        let mut native_block_target = None;
        let plans = match register.kind {
            RegisterKind::Characterwise if register.hard_break_offsets().is_empty() && !native => {
                let repeated = match checked_register_repetition(&register, count) {
                    Ok(repeated) => repeated,
                    Err(error) => return Ok(error.into_command_output()),
                };
                let payloads =
                    vec![Some(StructuredFragment::from_register(&repeated)); resolved.rows.len()];
                block_row_replacement_plans(&resolved, &payloads)
            }
            RegisterKind::Characterwise => {
                let repeated = match checked_register_repetition(&register, count) {
                    Ok(repeated) => repeated,
                    Err(error) => return Ok(error.into_command_output()),
                };
                let mut plans = block_deletion_plans(&resolved);
                plans.push(PlannedFormattedEdit::from_register(
                    target..target,
                    &repeated,
                ));
                plans
            }
            RegisterKind::Blockwise => {
                let register_rows = match checked_block_register_rows(&register, count) {
                    Ok(rows) => rows,
                    Err(error) => return Ok(error.into_command_output()),
                };
                let selected_payloads = (0..resolved.rows.len())
                    .map(|index| {
                        register_rows.get(index).map(|payload| {
                            let selected = &resolved.rows[index];
                            let suffix = selected
                                .ranges
                                .last()
                                .is_some_and(|range| range.end < line_end(&lines, range.end));
                            let payload = if register.explicit_block_width().is_some() && suffix {
                                script_block_row_with_padding(&register, payload, count)
                            } else if native && suffix {
                                native_block_row_with_padding(&register_rows, payload)
                            } else {
                                payload.clone()
                            };
                            if native {
                                native_block_target =
                                    Some(
                                        selected.ranges.first().map_or(
                                            selected.visual_left.point.text_offset,
                                            |range| range.start,
                                        ),
                                    );
                            }
                            StructuredFragment::literal(payload)
                        })
                    })
                    .collect::<Vec<_>>();
                let mut plans = block_row_replacement_plans(&resolved, &selected_payloads);
                if register_rows.len() > resolved.rows.len() {
                    let additional = &register_rows[resolved.rows.len()..];
                    let after_row = resolved
                        .rows
                        .last()
                        .map_or(0, |row| row.row_index.saturating_add(1));
                    let needed_last_row = after_row.saturating_add(additional.len() - 1);
                    if needed_last_row >= context.snapshot.rows.len() {
                        let last = resolved
                            .rows
                            .last()
                            .expect("a resolved block contains at least one row");
                        let position = VisualPosition {
                            text_offset: last.visual_left.point.text_offset,
                            affinity: last.visual_left.point.affinity,
                        };
                        if let Err(error) = gj(
                            context.snapshot,
                            position,
                            additional.len(),
                            Some(last.visual_left.x),
                        )
                        .map(|_| ())
                        {
                            return Ok(layout_error(error));
                        }
                    }
                    let available = context.snapshot.rows.len().saturating_sub(after_row);
                    let target_x = resolved.rows[0].visual_left.x;
                    for (index, row_payload) in additional.iter().take(available).enumerate() {
                        let row = &context.snapshot.rows[after_row + index];
                        let at = nearest_layout_caret_offset(row, target_x)
                            .unwrap_or(row.text_range.end);
                        if !row_payload.is_empty() {
                            let payload = if native && at < line_end(&lines, at) {
                                native_block_row_with_padding(&register_rows, row_payload)
                            } else {
                                row_payload.clone()
                            };
                            plans.push(PlannedFormattedEdit::literal(at..at, payload));
                            if native {
                                native_block_target = Some(at);
                            }
                        }
                    }
                    if additional.len() > available {
                        plans.push(appended_block_rows_plan(
                            document.projection().text_tree().byte_len(),
                            &additional[available..],
                        ));
                        if native {
                            native_block_target =
                                Some(document.projection().text_tree().byte_len());
                        }
                    }
                }
                plans
            }
            RegisterKind::Linewise => {
                let mut repeated = match checked_register_repetition(&register, count) {
                    Ok(repeated) => repeated,
                    Err(error) => return Ok(error.into_command_output()),
                };
                let first_line = resolved.rows[0].hard_line_index;
                let last_line = resolved.rows[resolved.rows.len() - 1].hard_line_index;
                let insertion = if preserve_unnamed || native {
                    lines
                        .line(first_line)
                        .expect("resolved layout rows name existing hard lines")
                        .content_range()
                        .start
                } else {
                    lines
                        .line(last_line)
                        .expect("resolved layout rows name existing hard lines")
                        .linewise_range()
                        .end
                };
                let mut content_start = 0;
                if !preserve_unnamed
                    && !native
                    && insertion == document.projection().text_tree().byte_len()
                {
                    repeated = match linewise_register_at_eof(repeated, count) {
                        Ok(repeated) => repeated,
                        Err(error) => return Ok(error.into_command_output()),
                    };
                    content_start = 1;
                }
                linewise_cursor_offset = Some(content_start);
                let mut plans = block_deletion_plans(&resolved);
                plans.push(PlannedFormattedEdit::from_register(
                    insertion..insertion,
                    &repeated,
                ));
                plans
            }
        };
        let before = document.revision();
        // One structured call is the atomicity boundary for all hit-tested
        // rows, including any semantic line breaks in the register payload.
        let mapped_target = commit_planned_formatted_edits(
            self,
            document,
            &lines,
            plans,
            if register.kind == RegisterKind::Linewise {
                if preserve_unnamed || native {
                    lines
                        .line(resolved.rows[0].hard_line_index)
                        .expect("resolved row has a hard line")
                        .content_range()
                        .start
                } else {
                    lines
                        .line(resolved.rows[resolved.rows.len() - 1].hard_line_index)
                        .expect("resolved row has a hard line")
                        .linewise_range()
                        .end
                }
            } else {
                native_block_target.unwrap_or(target)
            },
            if native {
                Association::AfterInsertion
            } else {
                Association::BeforeInsertion
            },
        )?;
        let changed = document.revision() != before;
        if native {
            self.delete_register(
                Some('-'),
                replaced,
                visual_block_deletion_class(resolved.rows.len()),
            );
        } else if !preserve_unnamed {
            self.delete_register(
                None,
                replaced,
                visual_block_deletion_class(resolved.rows.len()),
            );
        }
        let new_lines = document.hard_line_snapshot();
        let cursor_target = if native {
            mapped_target
        } else if let Some(relative) = linewise_cursor_offset {
            first_nonblank_document(
                document,
                &new_lines,
                mapped_target
                    .saturating_add(relative)
                    .min(document.projection().text_tree().byte_len()),
            )
        } else {
            mapped_target
        };
        self.cursor = normalize_normal_cursor_document(document, &new_lines, cursor_target);
        if !self.replaying {
            // Visual p repeats as a selection-shaped delete in Vim. P routes
            // that delete through the black-hole register so replay preserves
            // the unnamed register, while p keeps the ordinary delete effect.
            self.last_repeat = Some(RepeatAction::VisualBlock(VisualBlockRepeat {
                shape: repeat_shape,
                action: VisualBlockRepeatAction::Operator {
                    operator: Operator::Delete,
                    register: if native {
                        Some('-')
                    } else {
                        preserve_unnamed.then_some('_')
                    },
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

    pub(super) fn register_is_blockwise(
        &self,
        document: &Document,
        requested: Option<char>,
    ) -> bool {
        self.register_is_blockwise_with_context(document, requested, None)
    }

    pub(super) fn register_is_blockwise_with_context(
        &self,
        document: &Document,
        requested: Option<char>,
        clipboard: Option<&ClipboardCommandContext>,
    ) -> bool {
        let name = requested.unwrap_or('"');
        let value = match clipboard {
            Some(clipboard) => self.register_with_context(document, clipboard, name),
            None => self.read_register_value(document, name),
        };
        value
            .ok()
            .flatten()
            .is_some_and(|value| value.kind == RegisterKind::Blockwise)
    }

    pub(super) fn normal_block_paste(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        before: bool,
        follow: bool,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        self.normal_block_paste_impl(document, context, before, follow, count, false)
    }

    pub(super) fn normal_block_paste_impl(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        before: bool,
        follow: bool,
        count: usize,
        native: bool,
    ) -> Result<CommandOutput, DocumentError> {
        if context.snapshot.has_horizontal_materialization() {
            return Ok(layout_error(layout_motion::complete_horizontal_demand(
                context.snapshot,
                self.cursor,
            )));
        }
        let register_name = self.requested_register.take().unwrap_or('"');
        let register = match self.require_register_value(document, register_name) {
            Ok(register) => register,
            Err(output) => return Ok(output),
        };
        if register.text.is_empty() {
            return Ok(CommandOutput::complete());
        }
        debug_assert_eq!(register.kind, RegisterKind::Blockwise);
        let register_rows = match checked_block_register_rows(&register, count) {
            Ok(rows) => rows,
            Err(error) => return Ok(error.into_command_output()),
        };
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return Ok(layout_error(error)),
        };
        let Some((origin_row, origin_offset, target_x)) =
            normal_block_insertion_origin(context.snapshot, current, before)
        else {
            return Ok(layout_error(LayoutMotionError::PositionNotInLayout(
                current,
            )));
        };

        let needed_last_row = origin_row.saturating_add(register_rows.len().saturating_sub(1));
        if needed_last_row >= context.snapshot.rows.len() {
            if let Err(error) = if register_rows.len() > 1 {
                gj(
                    context.snapshot,
                    current,
                    register_rows.len() - 1,
                    Some(target_x),
                )
                .map(|_| ())
            } else {
                Ok(())
            } {
                return Ok(layout_error(error));
            }
        }
        self.requested_register = None;

        let lines = document.hard_line_snapshot();
        let mut plans = Vec::new();
        let mut insertion_boundaries = Vec::with_capacity(register_rows.len());
        let available = context.snapshot.rows.len().saturating_sub(origin_row);
        for (index, row_payload) in register_rows.iter().take(available).enumerate() {
            let at = if index == 0 {
                origin_offset
            } else {
                nearest_layout_caret_offset(&context.snapshot.rows[origin_row + index], target_x)
                    .unwrap_or(context.snapshot.rows[origin_row + index].text_range.end)
            };
            insertion_boundaries.push(at);
            if !row_payload.is_empty() {
                let row_payload =
                    if register.explicit_block_width().is_some() && at < line_end(&lines, at) {
                        script_block_row_with_padding(&register, row_payload, count)
                    } else if native && at < line_end(&lines, at) {
                        native_block_row_with_padding(&register_rows, row_payload)
                    } else {
                        row_payload.clone()
                    };
                plans.push(PlannedFormattedEdit::literal(at..at, row_payload));
            }
        }
        if register_rows.len() > available {
            let remaining = &register_rows[available..];
            let at = document.projection().text_tree().byte_len();
            insertion_boundaries.extend(std::iter::repeat_n(at, remaining.len()));
            plans.push(appended_block_rows_plan(at, remaining));
        }

        let first_boundary = *insertion_boundaries.first().unwrap_or(&origin_offset);
        let last_boundary = *insertion_boundaries.last().unwrap_or(&origin_offset);
        let target_boundary = if follow {
            last_boundary
        } else {
            first_boundary
        };
        let association = if follow {
            Association::AfterInsertion
        } else {
            Association::BeforeInsertion
        };
        let before_revision = document.revision();
        let mapped_target = commit_planned_formatted_edits(
            self,
            document,
            &lines,
            plans,
            target_boundary,
            association,
        )?;
        let changed = document.revision() != before_revision;
        self.cursor = if matches!(self.mode, Mode::Insert | Mode::Replace) {
            mapped_target
        } else {
            normalize_normal_cursor_document(
                document,
                &document.hard_line_snapshot(),
                mapped_target.min(document.projection().text_tree().byte_len()),
            )
        };
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        if !self.replaying {
            self.last_repeat = Some(RepeatAction::Paste {
                before,
                follow,
                count,
                register: register_name,
            });
        }
        Ok(CommandOutput {
            cursor_moved: true,
            document_changed: changed,
            ..CommandOutput::complete()
        })
    }
}

pub(super) fn native_block_row_with_padding(rows: &[String], row: &str) -> String {
    use unicode_width::UnicodeWidthStr;
    let width = rows.iter().map(|row| row.width()).max().unwrap_or(0);
    let mut result = row.to_owned();
    result.extend(std::iter::repeat_n(' ', width.saturating_sub(row.width())));
    result
}

pub(super) fn block_row_replacement_plans(
    resolved: &ResolvedBlockSelection,
    payloads: &[Option<StructuredFragment>],
) -> Vec<PlannedFormattedEdit> {
    debug_assert_eq!(resolved.rows.len(), payloads.len());
    let mut edits = Vec::new();
    for (row, payload) in resolved.rows.iter().zip(payloads) {
        let mut ranges = row.ranges.iter().filter(|range| !range.is_empty());
        if let Some(first) = ranges.next() {
            edits.push(PlannedFormattedEdit {
                range: first.clone(),
                fragment: payload
                    .clone()
                    .unwrap_or_else(|| StructuredFragment::literal(String::new())),
            });
            edits.extend(
                ranges.map(|range| PlannedFormattedEdit::literal(range.clone(), String::new())),
            );
        } else if let Some(payload) = payload.as_ref().filter(|payload| !payload.text.is_empty()) {
            let at = row.visual_left.point.text_offset;
            edits.push(PlannedFormattedEdit {
                range: at..at,
                fragment: payload.clone(),
            });
        }
    }
    edits
}

fn block_deletion_plans(resolved: &ResolvedBlockSelection) -> Vec<PlannedFormattedEdit> {
    resolved
        .range_set
        .segments
        .iter()
        .filter(|segment| !segment.range.is_empty())
        .map(|segment| PlannedFormattedEdit::literal(segment.range.clone(), String::new()))
        .collect()
}

pub(super) fn appended_block_rows_plan(at: usize, rows: &[String]) -> PlannedFormattedEdit {
    let mut text = String::new();
    let mut hard_break_offsets = Vec::with_capacity(rows.len());
    for row in rows {
        hard_break_offsets.push(text.len());
        text.push('\n');
        text.push_str(row);
    }
    PlannedFormattedEdit {
        range: at..at,
        fragment: StructuredFragment {
            text,
            hard_break_offsets,
        },
    }
}

pub(super) fn nearest_layout_caret_offset(row: &crate::layout::VisualRow, x: f32) -> Option<usize> {
    crate::layout::nearest_caret(row, x).map(|caret| caret.point.text_offset)
}

pub(super) fn normal_block_insertion_origin(
    snapshot: &LayoutSnapshot,
    position: VisualPosition,
    before: bool,
) -> Option<(usize, usize, f32)> {
    let point = snapshot
        .caret_point(position.text_offset, position.affinity)
        .ok()?;
    let (row_index, row) = snapshot.rows.iter().enumerate().find(|(_, row)| {
        row.carets
            .iter()
            .any(|caret| caret.point == crate::layout::CaretStop::from(point))
    })?;
    let associated = row.clusters.iter().find(|cluster| match point.affinity {
        BoundaryAffinity::Downstream => {
            cluster.text_range.start <= point.text_offset
                && point.text_offset < cluster.text_range.end
        }
        BoundaryAffinity::Upstream => {
            cluster.text_range.start < point.text_offset
                && point.text_offset <= cluster.text_range.end
        }
    });
    if let Some(cluster) = associated {
        let logical_start_x = if cluster.bidi_level % 2 == 0 {
            cluster.x
        } else {
            cluster.x + cluster.advance
        };
        let logical_end_x = if cluster.bidi_level % 2 == 0 {
            cluster.x + cluster.advance
        } else {
            cluster.x
        };
        if before {
            Some((row_index, cluster.text_range.start, logical_start_x))
        } else {
            Some((row_index, cluster.text_range.end, logical_end_x))
        }
    } else {
        let caret = row
            .carets
            .iter()
            .find(|caret| caret.point == crate::layout::CaretStop::from(point))?;
        Some((row_index, point.text_offset, caret.x))
    }
}
