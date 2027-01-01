//! Recover and replay a Visual Block shape in the current layout.
use super::block_selection::active_visual_block_from_selection;
use super::repeat::choose_repeat_count;
use super::screen_motion::normal_offset_for_visual;
use super::*;

impl CommandInterpreter {
    /// Restart the previous Visual operation from the current cursor using
    /// Vim's counted-Visual rule. The requested `v`/`V`/Ctrl-V spelling does
    /// not select the mode when a prior Visual operation exists; its recorded
    /// mode and shape do. A block's inclusive display width and visual-row
    /// height are both multiplied, then re-hit-tested in this exact layout.
    pub(super) fn enter_scaled_previous_visual_with_layout(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        memory: VisualMemory,
        count: usize,
    ) -> CommandOutput {
        if memory.mode != Mode::VisualBlock {
            return self.enter_scaled_previous_visual(document, memory, count);
        }

        let checkpoint = self.clone();
        let installed = self.install_visual_memory_with_layout(document, context, memory);
        if installed.status != CommandStatus::Complete {
            *self = checkpoint;
            return installed;
        }
        let resolved = match self.resolved_visual_block(document, context) {
            Ok(resolved) => resolved,
            Err(error) => {
                *self = checkpoint;
                return visual_block_error(error);
            }
        };
        let prior_shape = match self.visual_block_repeat_shape(&resolved) {
            Ok(shape) => shape,
            Err(error) => {
                *self = checkpoint;
                return visual_block_error(error);
            }
        };
        let prior_width = self
            .visual_block
            .as_ref()
            .map_or(0.0, |selection| selection.right_x() - selection.left_x());
        *self = checkpoint.clone();

        let count = count.max(1);
        let Some(visual_row_count) = prior_shape.visual_row_count.checked_mul(count) else {
            return CommandOutput::count_error(CountError::Overflow);
        };
        let endpoint_x_span = if prior_shape.to_line_end {
            prior_shape.endpoint_x_span()
        } else {
            let desired_width = prior_width * count as f32;
            if !desired_width.is_finite() {
                return CommandOutput::count_error(CountError::Overflow);
            }
            match self.endpoint_span_for_inclusive_block_width(context, desired_width) {
                Ok(span) => span,
                Err(output) => return output,
            }
        };
        let shape = VisualBlockRepeatShape {
            visual_row_count,
            endpoint_x_span_bits: endpoint_x_span.to_bits(),
            to_line_end: prior_shape.to_line_end,
        };
        let old_cursor = self.cursor;
        match self.install_visual_block_repeat_selection(document, context, shape) {
            Ok(()) => CommandOutput {
                cursor_moved: self.cursor != old_cursor,
                mode_changed: true,
                ..CommandOutput::complete()
            },
            Err(output) => {
                *self = checkpoint;
                output
            }
        }
    }

    #[allow(clippy::result_large_err)]
    fn endpoint_span_for_inclusive_block_width(
        &self,
        context: &LayoutCommandContext<'_>,
        desired_width: f32,
    ) -> Result<f32, CommandOutput> {
        let current = self
            .current_visual_position(context.snapshot)
            .map_err(layout_error)?;
        let anchor = context
            .snapshot
            .caret_point(current.text_offset, current.affinity)
            .map_err(|error| CommandOutput {
                status: CommandStatus::Error(format!(
                    "counted Visual Block anchor could not be resolved: {error:?}"
                )),
                ..CommandOutput::complete()
            })?;
        let anchor_x = context
            .snapshot
            .caret_geometry(anchor)
            .map_err(|error| CommandOutput {
                status: CommandStatus::Error(format!(
                    "counted Visual Block anchor has no geometry: {error:?}"
                )),
                ..CommandOutput::complete()
            })?
            .rect
            .x;
        let row = context
            .snapshot
            .rows
            .iter()
            .find(|row| {
                row.carets
                    .iter()
                    .any(|caret| caret.point == crate::layout::CaretStop::from(anchor))
            })
            .ok_or_else(|| layout_error(LayoutMotionError::PositionNotInLayout(current)))?;

        let mut best: Option<(f32, f32)> = None;
        for caret in row
            .carets
            .iter()
            .filter(|caret| caret.x.is_finite() && caret.x >= anchor_x)
        {
            let mut selection = BlockSelection::new(
                anchor,
                context.snapshot.stamp(caret.point),
                anchor_x,
                caret.x,
            )
            .map_err(visual_block_error)?;
            selection
                .update_inclusive_rectangle(context.snapshot)
                .map_err(visual_block_error)?;
            let width = selection.right_x() - selection.left_x();
            let difference = (width - desired_width).abs();
            let span = caret.x - anchor_x;
            let replace = match best {
                None => true,
                Some((best_difference, best_span)) => {
                    difference < best_difference
                        || (difference == best_difference && span < best_span)
                }
            };
            if replace {
                best = Some((difference, span));
            }
        }
        best.map(|(_, span)| span)
            .ok_or_else(|| layout_error(LayoutMotionError::PositionNotInLayout(current)))
    }

    /// Materialize a recorded Visual Block shape at the current Normal cursor.
    /// Only row count and display-space intent survive in the repeat recipe;
    /// all caret identities and logical offsets come from this exact snapshot.
    #[allow(clippy::result_large_err)]
    fn install_visual_block_repeat_selection(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        shape: VisualBlockRepeatShape,
    ) -> Result<(), CommandOutput> {
        if context.snapshot.has_horizontal_materialization() {
            return Err(layout_error(layout_motion::complete_horizontal_demand(
                context.snapshot,
                self.cursor,
            )));
        }
        let current = self
            .current_visual_position(context.snapshot)
            .map_err(layout_error)?;
        let anchor = context
            .snapshot
            .caret_point(current.text_offset, current.affinity)
            .map_err(|error| CommandOutput {
                status: CommandStatus::Error(format!(
                    "Visual Block repeat anchor could not be resolved: {error:?}"
                )),
                ..CommandOutput::complete()
            })?;
        let anchor_x = context
            .snapshot
            .caret_geometry(anchor)
            .map_err(|error| CommandOutput {
                status: CommandStatus::Error(format!(
                    "Visual Block repeat anchor has no geometry: {error:?}"
                )),
                ..CommandOutput::complete()
            })?
            .rect
            .x;

        let target_x = anchor_x + shape.endpoint_x_span();
        if !target_x.is_finite() {
            return Err(visual_block_error(VisualBlockError::InvalidX));
        }

        let anchor_row = context
            .snapshot
            .rows
            .iter()
            .find(|row| {
                row.carets
                    .iter()
                    .any(|caret| caret.point == crate::layout::CaretStop::from(anchor))
            })
            .ok_or_else(|| layout_error(LayoutMotionError::PositionNotInLayout(current)))?;
        let horizontal_caret = crate::layout::nearest_caret(anchor_row, target_x)
            .ok_or_else(|| layout_error(LayoutMotionError::PositionNotInLayout(current)))?;
        let horizontal_x = horizontal_caret.x;
        let mut horizontal_selection = BlockSelection::new(
            anchor,
            context.snapshot.stamp(horizontal_caret.point),
            anchor_x,
            horizontal_x,
        )
        .map_err(visual_block_error)?;
        horizontal_selection
            .update_inclusive_rectangle(context.snapshot)
            .map_err(visual_block_error)?;

        let active_position = if shape.visual_row_count > 1 {
            gj(
                context.snapshot,
                current,
                shape.visual_row_count - 1,
                Some(target_x),
            )
            .map_err(layout_error)?
            .position
        } else {
            VisualPosition {
                text_offset: horizontal_caret.point.text_offset,
                affinity: horizontal_caret.point.affinity,
            }
        };
        let active = context
            .snapshot
            .caret_point(active_position.text_offset, active_position.affinity)
            .map_err(|error| CommandOutput {
                status: CommandStatus::Error(format!(
                    "Visual Block repeat active endpoint could not be resolved: {error:?}"
                )),
                ..CommandOutput::complete()
            })?;
        let active_x = context
            .snapshot
            .caret_geometry(active)
            .map_err(|error| CommandOutput {
                status: CommandStatus::Error(format!(
                    "Visual Block repeat active endpoint has no geometry: {error:?}"
                )),
                ..CommandOutput::complete()
            })?
            .rect
            .x;
        let selection = BlockSelection::from_rectangle(
            anchor,
            active,
            anchor_x,
            active_x,
            horizontal_selection.left_x(),
            horizontal_selection.right_x(),
        )
        .map_err(visual_block_error)?;
        let persistent =
            active_visual_block_from_selection(document, &selection).map_err(|error| {
                CommandOutput {
                    status: CommandStatus::Error(format!(
                        "Visual Block repeat anchors could not be captured: {error:?}"
                    )),
                    ..CommandOutput::complete()
                }
            })?;

        self.mode = Mode::VisualBlock;
        self.visual_to_line_end = shape.to_line_end;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_block = Some(selection);
        self.active_visual_block = Some(persistent);
        self.visual_block_rebind_error = None;
        self.cursor = normal_offset_for_visual(
            &document.hard_line_snapshot(),
            context.snapshot,
            active_position,
        );
        self.boundary_affinity = active_position.affinity;
        self.visual_position = Some(active_position);
        self.desired_x = Some(anchor_x);
        self.preferred_column = None;
        self.clear_pending();
        Ok(())
    }

    pub(super) fn repeat_is_blockwise_paste(&self, document: &Document) -> bool {
        self.repeat_is_blockwise_paste_with_context(document, None)
    }

    pub(super) fn repeat_is_blockwise_paste_with_context(
        &self,
        document: &Document,
        clipboard: Option<&ClipboardCommandContext>,
    ) -> bool {
        matches!(
            self.last_repeat.as_ref(),
            Some(RepeatAction::Paste { register, .. })
                if self.register_is_blockwise_with_context(
                    document,
                    Some(*register),
                    clipboard,
                )
        )
    }

    pub(super) fn repeat_is_visual_block_change(&self) -> bool {
        matches!(self.last_repeat, Some(RepeatAction::VisualBlock(_)))
    }

    pub(super) fn repeat_visual_block_with_layout(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
    ) -> Result<CommandOutput, DocumentError> {
        let Some(RepeatAction::VisualBlock(repeat)) = self.last_repeat.clone() else {
            return Ok(CommandOutput {
                status: CommandStatus::Error("no previous Visual Block change".into()),
                ..CommandOutput::complete()
            });
        };
        let checkpoint = self.clone();
        if let Err(output) =
            self.install_visual_block_repeat_selection(document, context, repeat.shape)
        {
            return Ok(output);
        }

        // A supplied dot count is deliberately absent here. Vim reuses the
        // recorded Visual shape and the source command's own application
        // count; `2.` must not double either dimension.
        self.replaying = true;
        document.begin_edit_group();
        let result = (|| -> Result<CommandOutput, DocumentError> {
            match repeat.action {
                VisualBlockRepeatAction::Operator { operator, register } => {
                    self.requested_register = register;
                    self.apply_visual_block_operator(document, context, operator)
                }
                VisualBlockRepeatAction::Replace { replacement } => {
                    self.apply_visual_block_replace(document, context, &replacement)
                }
                VisualBlockRepeatAction::Shift {
                    operator,
                    application_count,
                } => self.apply_visual_block_shift(document, context, operator, application_count),
                VisualBlockRepeatAction::Join { insert_space } => {
                    self.visual_block_join(document, context, insert_space)
                }
                VisualBlockRepeatAction::NumberChange {
                    count,
                    subtract,
                    progressive,
                } => self.apply_visual_block_number_change(
                    document,
                    context,
                    count,
                    subtract,
                    progressive,
                ),
                VisualBlockRepeatAction::Insert {
                    kind,
                    payload,
                    literal_ranges,
                    cancel_collection,
                    application_count,
                    register,
                } => {
                    self.requested_register = register;
                    let mut output =
                        self.begin_visual_block_insert(document, context, kind, application_count)?;
                    if output.status == CommandStatus::Complete {
                        let session = self
                            .visual_block_insert
                            .as_mut()
                            .expect("successful block-repeat insert installs a session");
                        session.payload = payload;
                        session.literal_ranges = literal_ranges;
                        session.cancel_collection = cancel_collection;
                        output.merge(self.finish_visual_block_insert(document)?);
                    }
                    Ok(output)
                }
            }
        })();
        document.end_edit_group();
        self.replaying = false;

        match result {
            Ok(output) if output.status != CommandStatus::Complete && !output.document_changed => {
                *self = checkpoint;
                Ok(output)
            }
            Ok(mut output) => {
                // Synthetic selection state is an implementation detail of
                // dot. Preserve the user's last explicit Visual selection for
                // `gv` and do not report a phantom Normal -> Visual -> Normal
                // mode transition to the frontend.
                self.last_visual = checkpoint.last_visual;
                output.mode_changed = self.mode != checkpoint.mode;
                Ok(output)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn repeat_block_paste_with_layout(
        &mut self,
        document: &mut Document,
        context: &LayoutCommandContext<'_>,
        override_count: Option<usize>,
    ) -> Result<CommandOutput, DocumentError> {
        let Some(RepeatAction::Paste {
            before,
            follow,
            count,
            register,
        }) = self.last_repeat.clone()
        else {
            return Ok(CommandOutput {
                status: CommandStatus::Error("no previous blockwise paste".into()),
                ..CommandOutput::complete()
            });
        };
        self.requested_register = Some(register);
        self.replaying = true;
        document.begin_edit_group();
        let result = self.normal_block_paste(
            document,
            context,
            before,
            follow,
            choose_repeat_count(override_count, count),
        );
        document.end_edit_group();
        self.replaying = false;
        result
    }
}
