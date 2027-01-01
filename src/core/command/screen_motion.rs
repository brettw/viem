//! Move the caret and viewport against a supplied layout snapshot.
use super::block_selection::active_visual_block_from_selection;
use super::*;

impl CommandInterpreter {
    pub(super) fn move_layout_rows(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        count: usize,
        down: bool,
    ) -> CommandOutput {
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let result = if down {
            gj(context.snapshot, current, count, self.desired_x)
        } else {
            gk(context.snapshot, current, count, self.desired_x)
        };
        match result {
            Ok(mut result) => {
                if !matches!(self.mode, Mode::Insert | Mode::Replace)
                    && result.position.text_offset == document.projection().text_tree().byte_len()
                    && document.addressable_hard_line_count() < document.line_count()
                {
                    // A literal file's final delimiter does not add a Normal
                    // cursor row. Keep the desired column on its last real row.
                    result = match gk(context.snapshot, result.position, 1, Some(result.desired_x))
                    {
                        Ok(result) => result,
                        Err(error) => return layout_error(error),
                    };
                }
                let retain_line_end = matches!(
                    self.mode,
                    Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
                ) && self.visual_to_line_end;
                let position = if retain_line_end {
                    match g_dollar_for_document(document, context.snapshot, result.position) {
                        Ok(position) => position,
                        Err(error) => return layout_error(error),
                    }
                } else {
                    result.position
                };
                let output = self.install_visual_position(document, context.snapshot, position);
                self.desired_x = if retain_line_end {
                    None
                } else {
                    Some(result.desired_x)
                };
                self.preferred_column = None;
                output
            }
            Err(error) => layout_error(error),
        }
    }

    pub(super) fn resolve_layout_operator_motion(
        &self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        key: Key,
        count: usize,
    ) -> Result<MotionExtent, LayoutMotionError> {
        let origin = self
            .cursor
            .min(document.projection().text_tree().byte_len());
        let current = self.current_visual_position(context.snapshot)?;
        let destination = match key {
            Key::Char('j') => {
                let result = gj(context.snapshot, current, count, self.desired_x)?;
                normal_offset_for_visual(
                    &document.hard_line_snapshot(),
                    context.snapshot,
                    result.position,
                )
            }
            Key::Char('k') => {
                let result = gk(context.snapshot, current, count, self.desired_x)?;
                normal_offset_for_visual(
                    &document.hard_line_snapshot(),
                    context.snapshot,
                    result.position,
                )
            }
            Key::Char('0') => g0(context.snapshot, current)?.text_offset,
            Key::Char('m') => {
                layout_motion::screen_middle(
                    context.snapshot,
                    current,
                    if context.wrap {
                        0.0
                    } else {
                        context.viewport_left
                    },
                )?
                .text_offset
            }
            Key::Char('^') => {
                g_caret_for_document(document, context.snapshot, current)?.text_offset
            }
            Key::Char('$') => {
                let row = if count > 1 {
                    gj(context.snapshot, current, count - 1, self.desired_x)?.position
                } else {
                    current
                };
                g_dollar_for_document(document, context.snapshot, row)?.text_offset
            }
            _ => unreachable!("caller filters visual-row motions"),
        };
        let (start, end) = if destination < origin {
            (destination, origin)
        } else {
            (origin, destination)
        };
        Ok(MotionExtent {
            range: start..end,
            kind: MotionKind::Characterwise,
        })
    }

    pub(super) fn resolve_viewport_operator_motion(
        &self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        target: ViewportLine,
        count: usize,
    ) -> Result<(MotionExtent, usize, usize), LayoutMotionError> {
        let destination =
            viewport_line(context.snapshot, document, context.viewport, target, count)?;
        let lines = document.hard_line_snapshot();
        let origin = self
            .cursor
            .min(document.projection().text_tree().byte_len());
        let origin_line = lines
            .line_at_offset(origin)
            .map_err(|_| LayoutMotionError::TextDoesNotMatchLayout)?
            .index();
        let destination_line = lines
            .line_at_offset(destination.text_offset)
            .map_err(|_| LayoutMotionError::TextDoesNotMatchLayout)?
            .index();
        let first_line = origin_line.min(destination_line);
        let last_line = origin_line.max(destination_line);
        let first = nth_line_start(&lines, first_line.saturating_add(1));
        let last = nth_line_start(&lines, last_line.saturating_add(1));
        Ok((
            MotionExtent {
                range: first..line_range(&lines, last).end,
                kind: MotionKind::Linewise,
            },
            nth_line_start(&lines, destination_line.saturating_add(1)),
            last_line.saturating_sub(first_line).saturating_add(1),
        ))
    }

    pub(super) fn move_to_visual_row_edge(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        edge: RowEdge,
    ) -> CommandOutput {
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let result = match edge {
            RowEdge::Start => g0(context.snapshot, current),
            RowEdge::FirstNonBlank => g_caret_for_document(document, context.snapshot, current),
        };
        match result {
            Ok(position) => {
                self.visual_to_line_end = false;
                self.desired_x = None;
                self.preferred_column = None;
                self.install_visual_position(document, context.snapshot, position)
            }
            Err(error) => layout_error(error),
        }
    }

    /// `gm`: the middle of the text area on the cursor's row.
    pub(super) fn move_to_screen_middle(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
    ) -> CommandOutput {
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let left = if context.wrap {
            0.0
        } else {
            context.viewport_left
        };
        match layout_motion::screen_middle(context.snapshot, current, left) {
            Ok(position) => {
                self.visual_to_line_end = false;
                self.desired_x = None;
                self.preferred_column = None;
                self.install_visual_position(document, context.snapshot, position)
            }
            Err(error) => layout_error(error),
        }
    }

    /// Horizontal `z` commands. Like Vim, they only scroll unwrapped views.
    pub(super) fn scroll_horizontally(
        &mut self,
        document: &Document,
        context: &mut LayoutCommandContext<'_>,
        scroll: HorizontalScroll,
    ) -> CommandOutput {
        if context.wrap {
            return CommandOutput::complete();
        }
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let result = match layout_motion::scroll_horizontally(
            context.snapshot,
            current,
            context.viewport_left,
            scroll,
        ) {
            Ok(result) => result,
            Err(error) => return layout_error(error),
        };
        context.requested_viewport_left = Some(result.left);
        context.viewport_command = true;
        match result.cursor {
            Some(position) => {
                self.desired_x = None;
                self.preferred_column = None;
                self.install_visual_position(document, context.snapshot, position)
            }
            None => CommandOutput::complete(),
        }
    }

    pub(super) fn move_to_counted_visual_row_end(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        count: usize,
    ) -> CommandOutput {
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let row = if count > 1 {
            match gj(
                context.snapshot,
                current,
                count.saturating_sub(1),
                self.desired_x,
            ) {
                Ok(result) => result.position,
                Err(error) => return layout_error(error),
            }
        } else {
            current
        };
        match g_dollar_for_document(document, context.snapshot, row) {
            Ok(position) => {
                self.visual_to_line_end = false;
                self.desired_x = None;
                self.preferred_column = None;
                self.install_visual_position(document, context.snapshot, position)
            }
            Err(error) => layout_error(error),
        }
    }

    pub(super) fn move_to_viewport_line(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        line: ViewportLine,
        count: usize,
    ) -> CommandOutput {
        let origin = self.cursor;
        let output = match viewport_line(context.snapshot, document, context.viewport, line, count)
        {
            Ok(position) => {
                self.desired_x = None;
                self.preferred_column = None;
                self.install_visual_position(document, context.snapshot, position)
            }
            Err(error) => layout_error(error),
        };
        self.record_successful_jump(document, origin, output)
    }

    pub(super) fn execute_screen_motion(
        &mut self,
        document: &Document,
        context: &mut LayoutCommandContext<'_>,
        motion: ScreenMotion,
        count: usize,
    ) -> CommandOutput {
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(_) if !context.snapshot.coverage.contains_text_offset(self.cursor) => {
                // Wheel and scrollbar movement can leave the cursor outside
                // the bounded viewport layout. A screen motion needs the
                // displayed rows, not geometry at that old cursor.
                self.visual_position.unwrap_or(VisualPosition {
                    text_offset: self.cursor,
                    affinity: self.boundary_affinity,
                })
            }
            Err(error) => return layout_error(error),
        };
        match screen_motion(
            context.snapshot,
            current,
            context.viewport,
            motion,
            count,
            self.desired_x,
        ) {
            Ok(result) => {
                context.viewport = result.viewport;
                context.viewport_command = true;
                let output = self.install_visual_position(
                    document,
                    context.snapshot,
                    result.motion.position,
                );
                self.desired_x = Some(result.motion.desired_x);
                self.preferred_column = None;
                output
            }
            Err(error) => layout_error(error),
        }
    }

    /// Resolve Vim's window-local CTRL-D/CTRL-U amount. Zero is reserved for
    /// the layout layer's dynamic half-viewport default, so every explicit
    /// count is retained as a positive exact visual-row amount.
    pub(super) fn half_page_scroll_amount(&mut self, explicit_count: Option<usize>) -> usize {
        if let Some(count) = explicit_count {
            let count = count.max(1);
            self.half_page_scroll_rows = Some(count);
            count
        } else {
            self.half_page_scroll_rows.unwrap_or(0)
        }
    }

    pub(super) fn align_current_row(
        &mut self,
        context: &mut LayoutCommandContext<'_>,
        alignment: ViewportAlignment,
    ) -> CommandOutput {
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        match align_viewport(context.snapshot, current, context.viewport, alignment) {
            Ok(viewport) => {
                context.viewport = viewport;
                context.viewport_command = true;
                CommandOutput::complete()
            }
            Err(error) => layout_error(error),
        }
    }

    pub(super) fn align_counted_row(
        &mut self,
        document: &Document,
        context: &mut LayoutCommandContext<'_>,
        alignment: ViewportAlignment,
        count: usize,
        count_explicit: bool,
    ) -> CommandOutput {
        let checkpoint = self.clone();
        let snapshot = context.snapshot;
        let target_demand = |commands: &Self, point: usize, requested: Option<Range<usize>>| {
            let Some(line) = document.projection().presentation_line_at_offset(point) else {
                return LayoutMotionError::TextDoesNotMatchLayout;
            };
            let mut band = requested.unwrap_or(line..line + 1);
            band.start = band.start.min(line);
            band.end = band.end.max(line + 1);
            if let Some((anchor, active)) = commands.active_visual_block_endpoint_offsets() {
                for at in [anchor, active] {
                    let Some(line) = document.projection().presentation_line_at_offset(at) else {
                        return LayoutMotionError::TextDoesNotMatchLayout;
                    };
                    band.start = band.start.min(line);
                    band.end = band.end.max(line + 1);
                }
            }
            layout_motion::exact_ex_address_demand(snapshot, band, point)
        };
        if count_explicit {
            let (source, point) = match self.physical_line_destination(document, count) {
                Ok(destination) => destination,
                Err(error) => {
                    return CommandOutput {
                        status: CommandStatus::Error(format!(
                            "physical line navigation failed: {error}"
                        )),
                        ..CommandOutput::complete()
                    }
                }
            };
            self.cursor = point;
            self.boundary_affinity = BoundaryAffinity::Downstream;
            self.visual_position = None;
            self.desired_x = None;
            self.preferred_column = None;
            self.remember_physical_cursor(document, source);
            let position = match self.current_visual_position(context.snapshot) {
                Ok(position) => position,
                Err(_) => {
                    let demand = target_demand(&checkpoint, point, None);
                    *self = checkpoint;
                    return layout_error(demand);
                }
            };
            if self.mode == Mode::VisualBlock {
                let installed = self.install_visual_position(document, context.snapshot, position);
                if installed.status != CommandStatus::Complete {
                    *self = checkpoint;
                    return installed;
                }
            }
        }
        let mut output = self.align_current_row(context, alignment);
        if count_explicit {
            if let CommandStatus::NeedsMoreLayout(LayoutMotionError::OutsideMaterializedCoverage(
                demand,
            )) = &output.status
            {
                let focused = target_demand(
                    &checkpoint,
                    self.cursor,
                    Some(demand.requested_hard_lines()),
                );
                output = layout_error(focused);
            }
        }
        if output.status == CommandStatus::Complete {
            output.cursor_moved |= self.cursor != checkpoint.cursor
                || self.physical_cursor != checkpoint.physical_cursor;
        } else {
            *self = checkpoint;
        }
        output
    }

    pub(super) fn move_in_insert_mode(
        &mut self,
        document: &mut Document,
        context: &mut LayoutCommandContext<'_>,
        motion: InsertLayoutMotion,
    ) -> CommandOutput {
        self.insert_controls.join_next_horizontal = false;
        if matches!(motion, InsertLayoutMotion::Rows(false)) && self.retract_table_exit(document) {
            if let Some(session) = self.insert_session.as_mut() {
                session.unit_floor = self.cursor;
            }
            return CommandOutput {
                document_changed: true,
                cursor_moved: true,
                ..CommandOutput::complete()
            };
        }
        let origin = (self.cursor, self.boundary_affinity);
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
        let output = match motion {
            InsertLayoutMotion::Rows(down) => self.move_layout_rows(document, context, 1, down),
            InsertLayoutMotion::Screen(motion) => {
                self.execute_screen_motion(document, context, motion, 1)
            }
        };
        document.begin_edit_group();
        let output = if matches!(motion, InsertLayoutMotion::Rows(true)) && self.cursor == origin.0
        {
            self.exit_final_table_row(document, origin)
                .unwrap_or(output)
        } else {
            output
        };
        if let Some(session) = self.insert_session.as_mut() {
            session.unit_floor = self.cursor;
        }
        output
    }

    /// Whether a downward motion from `checkpoint` stopped short of its count
    /// because nothing follows.
    pub(super) fn vertical_motion_stopped(
        &self,
        document: &Document,
        checkpoint: &Self,
        layout: Option<&LayoutSnapshot>,
    ) -> bool {
        if self.cursor == checkpoint.cursor {
            return true;
        }
        let count = checkpoint.count.unwrap_or(1).max(1);
        if count == 1 {
            return false;
        }
        if let Some(snapshot) = layout {
            return checkpoint
                .current_visual_position(snapshot)
                .ok()
                .and_then(|origin| gj(snapshot, origin, count - 1, checkpoint.desired_x).ok())
                .is_some_and(|shorter| shorter.position.text_offset == self.cursor);
        }
        let lines = document.hard_line_snapshot();
        match (
            lines.line_at_offset(checkpoint.cursor),
            lines.line_at_offset(self.cursor),
        ) {
            (Ok(from), Ok(to)) => to.index().saturating_sub(from.index()) < count,
            _ => false,
        }
    }

    pub(super) fn current_visual_position(
        &self,
        snapshot: &LayoutSnapshot,
    ) -> Result<VisualPosition, LayoutMotionError> {
        let mut candidates = Vec::with_capacity(3);
        if let Some(position) = self.visual_position {
            candidates.push(position);
        }
        candidates.push(VisualPosition {
            text_offset: self.cursor,
            affinity: self.boundary_affinity,
        });
        for affinity in [BoundaryAffinity::Downstream, BoundaryAffinity::Upstream] {
            let candidate = VisualPosition {
                text_offset: self.cursor,
                affinity,
            };
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
        candidates
            .iter()
            .copied()
            .find(|position| {
                snapshot
                    .caret_point(position.text_offset, position.affinity)
                    .is_ok()
            })
            .or_else(|| {
                candidates.iter().find_map(|position| {
                    let geometry = snapshot
                        .logical_endpoint_geometry(position.text_offset, position.affinity)
                        .ok()?;
                    let caret = crate::layout::nearest_caret(
                        &snapshot.rows[geometry.row_index],
                        geometry.rect.x,
                    )?;
                    Some(VisualPosition {
                        text_offset: caret.point.text_offset,
                        affinity: caret.point.affinity,
                    })
                })
            })
            .ok_or(LayoutMotionError::PositionNotInLayout(VisualPosition {
                text_offset: self.cursor,
                affinity: self.boundary_affinity,
            }))
    }

    pub(super) fn install_visual_position(
        &mut self,
        document: &Document,
        snapshot: &LayoutSnapshot,
        position: VisualPosition,
    ) -> CommandOutput {
        let position = if !matches!(self.mode, Mode::Insert | Mode::Replace)
            && position.text_offset == document.projection().text_tree().byte_len()
            && document.addressable_hard_line_count() < document.line_count()
        {
            let offset = normalize_normal_cursor_document(
                document,
                &document.hard_line_snapshot(),
                position.text_offset,
            );
            match layout_position_for_offset(snapshot, offset, BoundaryAffinity::Downstream) {
                Ok(position) => position,
                Err(error) => return layout_error(error),
            }
        } else {
            position
        };
        let old_cursor = self.cursor;
        let old_position = self.current_visual_position(snapshot).ok();
        let next_cursor = if matches!(self.mode, Mode::Insert | Mode::Replace) {
            position.text_offset
        } else if position.affinity == BoundaryAffinity::Upstream
            && !is_empty_row_at_position(snapshot, position)
        {
            document
                .hard_line_snapshot()
                .previous_grapheme_boundary(position.text_offset)
                .unwrap_or(position.text_offset)
        } else {
            normalize_normal_cursor_document(
                document,
                &document.hard_line_snapshot(),
                position.text_offset,
            )
        };
        let next_block = if self.mode == Mode::VisualBlock {
            let Some(mut selection) = self.visual_block.clone() else {
                return CommandOutput::unsupported("visual block selection is missing");
            };
            let point = match snapshot.caret_point(position.text_offset, position.affinity) {
                Ok(point) => point,
                Err(_) => return layout_error(LayoutMotionError::PositionNotInLayout(position)),
            };
            let geometry = match snapshot.caret_geometry(point) {
                Ok(geometry) => geometry,
                Err(_) => return layout_error(LayoutMotionError::PositionNotInLayout(position)),
            };
            selection.active = point;
            selection.active_x = geometry.rect.x;
            if let Err(error) = selection.update_inclusive_rectangle(snapshot) {
                return visual_block_error(error);
            }
            let persistent = match active_visual_block_from_selection(document, &selection) {
                Ok(persistent) => persistent,
                Err(error) => {
                    return CommandOutput {
                        status: CommandStatus::Error(format!(
                            "visual block anchors could not be captured: {error:?}"
                        )),
                        ..CommandOutput::complete()
                    };
                }
            };
            Some((selection, persistent))
        } else {
            None
        };
        self.retire_typing_context();
        self.boundary_affinity = position.affinity;
        self.visual_position = Some(position);
        self.cursor = next_cursor;
        if let Some((selection, persistent)) = next_block {
            self.visual_block = Some(selection);
            self.active_visual_block = Some(persistent);
            self.visual_block_rebind_error = None;
        }
        CommandOutput {
            cursor_moved: old_cursor != self.cursor || old_position != Some(position),
            ..CommandOutput::complete()
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RowEdge {
    Start,
    FirstNonBlank,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InsertLayoutMotion {
    Rows(bool),
    Screen(ScreenMotion),
}

pub(super) fn layout_required(command: &str) -> CommandOutput {
    CommandOutput::unsupported(format!("{command} requires layout context"))
}

pub(super) fn layout_error(error: LayoutMotionError) -> CommandOutput {
    if error == LayoutMotionError::TableCellBoundary {
        return CommandOutput::unsupported(
            "Editing across table cell boundaries requires a cell selection or a row action.",
        );
    }
    let needs_more_layout = matches!(&error, LayoutMotionError::OutsideMaterializedCoverage(_));
    CommandOutput {
        status: if needs_more_layout {
            CommandStatus::NeedsMoreLayout(error)
        } else {
            CommandStatus::Error(format!("layout motion failed: {error:?}"))
        },
        ..CommandOutput::complete()
    }
}

fn is_empty_row_at_position(snapshot: &LayoutSnapshot, position: VisualPosition) -> bool {
    snapshot.rows.iter().any(|row| {
        row.text_range.is_empty()
            && row.carets.iter().any(|caret| {
                caret.point.text_offset == position.text_offset
                    && caret.point.affinity == position.affinity
            })
    })
}

pub(super) fn normal_offset_for_visual(
    lines: &HardLineSnapshot,
    snapshot: &LayoutSnapshot,
    position: VisualPosition,
) -> usize {
    if position.affinity == BoundaryAffinity::Upstream
        && !is_empty_row_at_position(snapshot, position)
    {
        lines
            .previous_text_grapheme_boundary(position.text_offset)
            .unwrap_or(position.text_offset)
    } else {
        normalize_normal_cursor(lines, position.text_offset)
    }
}

pub(super) fn layout_position_for_offset(
    snapshot: &LayoutSnapshot,
    text_offset: usize,
    preferred_affinity: BoundaryAffinity,
) -> Result<VisualPosition, LayoutMotionError> {
    for affinity in [
        preferred_affinity,
        match preferred_affinity {
            BoundaryAffinity::Downstream => BoundaryAffinity::Upstream,
            BoundaryAffinity::Upstream => BoundaryAffinity::Downstream,
        },
    ] {
        if snapshot.caret_point(text_offset, affinity).is_ok() {
            return Ok(VisualPosition {
                text_offset,
                affinity,
            });
        }
    }
    let candidate = VisualPosition {
        text_offset,
        affinity: preferred_affinity,
    };
    if let Ok(geometry) = snapshot.logical_endpoint_geometry(text_offset, preferred_affinity) {
        if let Some(caret) =
            crate::layout::nearest_caret(&snapshot.rows[geometry.row_index], geometry.rect.x)
        {
            return Ok(VisualPosition {
                text_offset: caret.point.text_offset,
                affinity: caret.point.affinity,
            });
        }
    }
    match g0(snapshot, candidate) {
        Err(error) => Err(error),
        Ok(_) => Err(LayoutMotionError::PositionNotInLayout(candidate)),
    }
}
