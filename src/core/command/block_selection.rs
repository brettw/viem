//! Maintain block corners and restore directed selections in layout coordinates.
use super::controller::LogicalMotion;
use super::screen_motion::{layout_position_for_offset, normal_offset_for_visual};
use super::*;

impl CommandInterpreter {
    pub fn visual_block_rebind_error(&self) -> Option<&VisualBlockRebindError> {
        self.visual_block_rebind_error.as_ref()
    }

    pub(crate) fn active_visual_block_endpoint_offsets(&self) -> Option<(usize, usize)> {
        let block = self.active_visual_block?;
        (self.mode == Mode::VisualBlock).then_some((block.anchor.offset(), block.active.offset()))
    }

    /// Rebuild the disposable block geometry from revision-stable logical row
    /// anchors after an exact layout for this view has been installed.
    pub(crate) fn rebind_visual_block(
        &mut self,
        document: &Document,
        snapshot: &LayoutSnapshot,
    ) -> VisualBlockRebindStatus {
        if self.mode != Mode::VisualBlock {
            return VisualBlockRebindStatus::Inactive;
        }
        if self.visual_block.as_ref().is_some_and(|selection| {
            selection.anchor.document_id != snapshot.document_id
                || selection.anchor.document_revision != snapshot.document_revision
                || selection.anchor.layout_revision != snapshot.revision
        }) {
            self.visual_block = None;
            self.visual_position = None;
        }
        let Some(block) = self.active_visual_block else {
            // Legacy/direct-test state can still carry exact geometry only.
            // It needs no rebind while that geometry names this snapshot.
            if self.visual_block.as_ref().is_some_and(|selection| {
                selection.anchor.document_id == snapshot.document_id
                    && selection.anchor.document_revision == snapshot.document_revision
                    && selection.anchor.layout_revision == snapshot.revision
            }) {
                return VisualBlockRebindStatus::Rebound;
            }
            self.cancel_visual_block_rebind(VisualBlockRebindError::EndpointNotInLayout {
                endpoint: VisualBlockEndpoint::Anchor,
                offset: self.cursor,
                affinity: self.boundary_affinity,
            });
            return VisualBlockRebindStatus::Cancelled;
        };

        for (endpoint, anchor) in [
            (VisualBlockEndpoint::Anchor, block.anchor),
            (VisualBlockEndpoint::Active, block.active),
        ] {
            if anchor.document() != document.id() {
                self.cancel_visual_block_rebind(VisualBlockRebindError::WrongDocument { endpoint });
                return VisualBlockRebindStatus::Cancelled;
            }
            if anchor.revision() != document.revision() {
                self.cancel_visual_block_rebind(VisualBlockRebindError::WrongRevision {
                    endpoint,
                    expected: document.revision(),
                    actual: anchor.revision(),
                });
                return VisualBlockRebindStatus::Cancelled;
            }
        }

        let anchor_row =
            match visual_block_anchor_row(snapshot, VisualBlockEndpoint::Anchor, block.anchor) {
                Ok(Some(row)) => row,
                Ok(None) => return VisualBlockRebindStatus::AwaitingLayout,
                Err(error) => {
                    self.cancel_visual_block_rebind(error);
                    return VisualBlockRebindStatus::Cancelled;
                }
            };
        let active_row =
            match visual_block_anchor_row(snapshot, VisualBlockEndpoint::Active, block.active) {
                Ok(Some(row)) => row,
                Ok(None) => return VisualBlockRebindStatus::AwaitingLayout,
                Err(error) => {
                    self.cancel_visual_block_rebind(error);
                    return VisualBlockRebindStatus::Cancelled;
                }
            };
        let Some(anchor) = crate::layout::nearest_caret(&snapshot.rows[anchor_row], block.anchor_x)
        else {
            self.cancel_visual_block_rebind(VisualBlockRebindError::EndpointNotInLayout {
                endpoint: VisualBlockEndpoint::Anchor,
                offset: block.anchor.offset(),
                affinity: block.anchor.affinity(),
            });
            return VisualBlockRebindStatus::Cancelled;
        };
        let Some(active) = crate::layout::nearest_caret(&snapshot.rows[active_row], block.active_x)
        else {
            self.cancel_visual_block_rebind(VisualBlockRebindError::EndpointNotInLayout {
                endpoint: VisualBlockEndpoint::Active,
                offset: block.active.offset(),
                affinity: block.active.affinity(),
            });
            return VisualBlockRebindStatus::Cancelled;
        };
        let mut selection = match BlockSelection::new(
            snapshot.stamp(anchor.point),
            snapshot.stamp(active.point),
            block.anchor_x,
            block.active_x,
        ) {
            Ok(selection) => selection,
            Err(error) => {
                self.cancel_visual_block_rebind(VisualBlockRebindError::InvalidSelection(error));
                return VisualBlockRebindStatus::Cancelled;
            }
        };
        if let Err(error) = selection.update_inclusive_rectangle(snapshot) {
            self.cancel_visual_block_rebind(VisualBlockRebindError::InvalidSelection(error));
            return VisualBlockRebindStatus::Cancelled;
        }

        let active_position = VisualPosition {
            text_offset: active.point.text_offset,
            affinity: active.point.affinity,
        };
        self.visual_block = Some(selection);
        self.cursor =
            normal_offset_for_visual(&document.hard_line_snapshot(), snapshot, active_position);
        self.boundary_affinity = active_position.affinity;
        self.visual_position = Some(active_position);
        self.position_revision = Some(document.revision());
        self.visual_block_rebind_error = None;
        VisualBlockRebindStatus::Rebound
    }

    pub(super) fn cancel_visual_block_rebind(&mut self, error: VisualBlockRebindError) {
        self.mode = Mode::Normal;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_block = None;
        self.active_visual_block = None;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.visual_block_rebind_error = Some(error);
        self.clear_pending();
    }

    pub(super) fn enter_visual_block(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
    ) -> CommandOutput {
        let active_position = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let anchor_position = match self.visual_anchor {
            Some(anchor) if anchor != self.cursor => match layout_position_for_offset(
                context.snapshot,
                anchor,
                BoundaryAffinity::Downstream,
            ) {
                Ok(position) => position,
                Err(error) => return layout_error(error),
            },
            _ => active_position,
        };
        let anchor = match context
            .snapshot
            .caret_point(anchor_position.text_offset, anchor_position.affinity)
        {
            Ok(point) => point,
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::Error(format!(
                        "visual block anchor could not be resolved: {error:?}"
                    )),
                    ..CommandOutput::complete()
                };
            }
        };
        let active = match context
            .snapshot
            .caret_point(active_position.text_offset, active_position.affinity)
        {
            Ok(point) => point,
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::Error(format!(
                        "visual block active caret could not be resolved: {error:?}"
                    )),
                    ..CommandOutput::complete()
                };
            }
        };
        let anchor_x = match context.snapshot.caret_geometry(anchor) {
            Ok(geometry) => geometry.rect.x,
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::Error(format!(
                        "visual block anchor has no geometry: {error:?}"
                    )),
                    ..CommandOutput::complete()
                };
            }
        };
        let active_x = match context.snapshot.caret_geometry(active) {
            Ok(geometry) => geometry.rect.x,
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::Error(format!(
                        "visual block active caret has no geometry: {error:?}"
                    )),
                    ..CommandOutput::complete()
                };
            }
        };
        let mut selection = match BlockSelection::new(anchor, active, anchor_x, active_x) {
            Ok(selection) => selection,
            Err(error) => return visual_block_error(error),
        };
        if let Err(error) = selection.update_inclusive_rectangle(context.snapshot) {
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
        self.mode = Mode::VisualBlock;
        self.set_selection_origin(SelectionOrigin::Command);
        self.selection_exclusive = false;
        self.selection_return_mode = Mode::Normal;
        self.visual_to_line_end = false;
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
        self.clear_pending();
        CommandOutput {
            mode_changed: true,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn move_visual_block_horizontal(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        count: usize,
        forward: bool,
    ) -> CommandOutput {
        let current = match self.current_visual_position(context.snapshot) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let Some(row) = context.snapshot.rows.iter().find(|row| {
            row.carets.iter().any(|caret| {
                caret.point.text_offset == current.text_offset
                    && caret.point.affinity == current.affinity
            })
        }) else {
            return layout_error(LayoutMotionError::PositionNotInLayout(current));
        };
        // A logical boundary commonly has both upstream and downstream caret
        // stops at the same x. Vim `h`/`l` counts selected character cells,
        // not those duplicate affinities, so navigate the visually ordered
        // shaped clusters and choose the affinity that associates the cursor
        // with that cluster's visual-left edge.
        let associates =
            |cluster: &crate::layout::PositionedCluster, position: VisualPosition| match position
                .affinity
            {
                BoundaryAffinity::Downstream => {
                    cluster.text_range.start <= position.text_offset
                        && position.text_offset < cluster.text_range.end
                }
                BoundaryAffinity::Upstream => {
                    cluster.text_range.start < position.text_offset
                        && position.text_offset <= cluster.text_range.end
                }
            };
        let Some(index) = row
            .clusters
            .iter()
            .position(|cluster| associates(cluster, current))
        else {
            // Empty visual rows have no character cell for horizontal motion.
            if row.clusters.is_empty() {
                return CommandOutput::complete();
            }
            return layout_error(LayoutMotionError::PositionNotInLayout(current));
        };
        let target = if forward {
            index.saturating_add(count).min(row.clusters.len() - 1)
        } else {
            index.saturating_sub(count)
        };
        let cluster = &row.clusters[target];
        let position = if cluster.bidi_level % 2 == 0 {
            VisualPosition {
                text_offset: cluster.text_range.start,
                affinity: BoundaryAffinity::Downstream,
            }
        } else {
            VisualPosition {
                text_offset: cluster.text_range.end,
                affinity: BoundaryAffinity::Upstream,
            }
        };
        self.desired_x = None;
        self.preferred_column = None;
        let output = self.install_visual_position(document, context.snapshot, position);
        if output.status == CommandStatus::Complete {
            self.visual_to_line_end = false;
        }
        output
    }

    pub(super) fn swap_visual_block_endpoints(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        horizontal_only: bool,
    ) -> CommandOutput {
        let Some(selection) = self.visual_block.as_mut() else {
            return CommandOutput::unsupported("visual block selection is missing");
        };
        if horizontal_only {
            if let Err(error) = selection.swap_horizontal_corners(context.snapshot) {
                return visual_block_error(error);
            }
            self.visual_to_line_end = false;
        } else {
            std::mem::swap(&mut selection.anchor, &mut selection.active);
            std::mem::swap(&mut selection.anchor_x, &mut selection.active_x);
        }
        let position = VisualPosition {
            text_offset: selection.active.text_offset,
            affinity: selection.active.affinity,
        };
        let persistent = match active_visual_block_from_selection(document, selection) {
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
        self.cursor =
            normal_offset_for_visual(&document.hard_line_snapshot(), context.snapshot, position);
        self.boundary_affinity = position.affinity;
        self.visual_position = Some(position);
        self.active_visual_block = Some(persistent);
        self.visual_block_rebind_error = None;
        CommandOutput {
            cursor_moved: true,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn resolved_visual_block(
        &self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
    ) -> Result<ResolvedBlockSelection, VisualBlockError> {
        let selection = self
            .visual_block
            .as_ref()
            .ok_or(VisualBlockError::EmptyLayout)?;
        if self.visual_to_line_end {
            resolve_block_selection_to_line_end(
                selection,
                context.snapshot,
                &document.hard_line_snapshot(),
            )
        } else {
            resolve_block_selection(selection, context.snapshot, &document.hard_line_snapshot())
        }
    }

    pub(super) fn visual_block_repeat_shape(
        &self,
        resolved: &ResolvedBlockSelection,
    ) -> Result<VisualBlockRepeatShape, VisualBlockError> {
        let selection = self
            .visual_block
            .as_ref()
            .ok_or(VisualBlockError::EmptyLayout)?;
        // Store the distance between endpoint carets, not the inclusive outer
        // rectangle width. A one-cell block therefore has span zero and still
        // selects one wide destination cluster after fresh hit testing.
        let endpoint_x_span = (selection.active_x - selection.anchor_x).abs();
        if !endpoint_x_span.is_finite() {
            return Err(VisualBlockError::InvalidX);
        }
        Ok(VisualBlockRepeatShape {
            visual_row_count: resolved.rows.len().max(1),
            endpoint_x_span_bits: endpoint_x_span.to_bits(),
            to_line_end: self.visual_to_line_end,
        })
    }

    pub(super) fn leave_visual_block(&mut self) {
        self.remember_visual_block();
        self.mode = Mode::Normal;
        self.visual_to_line_end = false;
        self.visual_block = None;
        self.active_visual_block = None;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.clear_pending();
    }

    pub(super) fn visual_block_memory(&self) -> Option<VisualMemory> {
        if let Some(selection) = self.visual_block.as_ref() {
            return Some(VisualMemory {
                exclusive: false,
                mode: Mode::VisualBlock,
                anchor: selection.anchor.text_offset,
                active: selection.active.text_offset,
                to_line_end: self.visual_to_line_end,
                block: Some(BlockVisualMemory {
                    anchor_affinity: selection.anchor.affinity,
                    active_affinity: selection.active.affinity,
                    anchor_x: selection.anchor_x,
                    active_x: selection.active_x,
                }),
            });
        }
        let selection = self.active_visual_block?;
        Some(VisualMemory {
            exclusive: false,
            mode: Mode::VisualBlock,
            anchor: selection.anchor.offset(),
            active: selection.active.offset(),
            to_line_end: self.visual_to_line_end,
            block: Some(BlockVisualMemory {
                anchor_affinity: selection.anchor.affinity(),
                active_affinity: selection.active.affinity(),
                anchor_x: selection.anchor_x,
                active_x: selection.active_x,
            }),
        })
    }

    pub(super) fn remember_visual_block(&mut self) {
        if let Some(memory) = self.visual_block_memory() {
            self.marks.insert('<', memory.anchor.min(memory.active));
            self.marks.insert('>', memory.anchor.max(memory.active));
            self.set_line_end_mark('>', false);
            self.last_visual = Some(memory);
        }
    }

    pub(super) fn transition_visual_block_to_linear(
        &mut self,
        document: &Document,
        snapshot: &LayoutSnapshot,
        mode: Mode,
    ) -> CommandOutput {
        let Some(selection) = self.visual_block.as_ref() else {
            return CommandOutput::unsupported("visual block selection is missing");
        };
        let anchor_position = VisualPosition {
            text_offset: selection.anchor.text_offset,
            affinity: selection.anchor.affinity,
        };
        let active_position = VisualPosition {
            text_offset: selection.active.text_offset,
            affinity: selection.active.affinity,
        };
        let anchor =
            normal_offset_for_visual(&document.hard_line_snapshot(), snapshot, anchor_position);
        let active =
            normal_offset_for_visual(&document.hard_line_snapshot(), snapshot, active_position);
        self.mode = mode;
        self.set_selection_origin(SelectionOrigin::Command);
        self.selection_exclusive = false;
        self.visual_to_line_end = false;
        self.visual_anchor = Some(anchor);
        self.cursor = active;
        self.boundary_affinity = active_position.affinity;
        self.visual_position = Some(active_position);
        self.visual_block = None;
        self.active_visual_block = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.clear_pending();
        CommandOutput {
            cursor_moved: true,
            mode_changed: true,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn install_visual_memory_with_layout(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        memory: VisualMemory,
    ) -> CommandOutput {
        if memory.mode != Mode::VisualBlock {
            self.mode = memory.mode;
            self.selection_exclusive = memory.exclusive;
            self.visual_to_line_end = memory.to_line_end;
            self.visual_anchor = Some(normalize_normal_cursor_document(
                document,
                &document.hard_line_snapshot(),
                memory
                    .anchor
                    .min(document.projection().text_tree().byte_len()),
            ));
            self.cursor = normalize_normal_cursor_document(
                document,
                &document.hard_line_snapshot(),
                memory
                    .active
                    .min(document.projection().text_tree().byte_len()),
            );
            self.visual_block = None;
            self.active_visual_block = None;
            self.boundary_affinity = BoundaryAffinity::Downstream;
            self.visual_position = None;
            self.desired_x = None;
            self.preferred_column = None;
            self.clear_pending();
            return CommandOutput {
                cursor_moved: true,
                mode_changed: true,
                ..CommandOutput::complete()
            };
        }
        let Some(block) = memory.block else {
            return CommandOutput::unsupported("saved Visual Block geometry is missing");
        };
        let anchor_position = match layout_position_for_offset(
            context.snapshot,
            memory.anchor,
            block.anchor_affinity,
        ) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let active_position = match layout_position_for_offset(
            context.snapshot,
            memory.active,
            block.active_affinity,
        ) {
            Ok(position) => position,
            Err(error) => return layout_error(error),
        };
        let anchor = context
            .snapshot
            .caret_point(anchor_position.text_offset, anchor_position.affinity)
            .expect("resolved block anchor is an exact caret");
        let active = context
            .snapshot
            .caret_point(active_position.text_offset, active_position.affinity)
            .expect("resolved block active endpoint is an exact caret");
        let mut selection =
            match BlockSelection::new(anchor, active, block.anchor_x, block.active_x) {
                Ok(selection) => selection,
                Err(error) => return visual_block_error(error),
            };
        if let Err(error) = selection.update_inclusive_rectangle(context.snapshot) {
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
        self.mode = Mode::VisualBlock;
        self.visual_to_line_end = memory.to_line_end;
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
        self.desired_x = None;
        self.preferred_column = None;
        self.clear_pending();
        CommandOutput {
            cursor_moved: true,
            mode_changed: true,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn exchange_visual_with_layout(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
    ) -> CommandOutput {
        let Some(previous) = self.last_visual else {
            return CommandOutput {
                status: CommandStatus::Error("no previous visual selection".into()),
                ..CommandOutput::complete()
            };
        };
        let current = if self.mode == Mode::VisualBlock {
            self.visual_block_memory()
        } else {
            self.visual_anchor.map(|anchor| VisualMemory {
                exclusive: self.selection_exclusive,
                mode: self.mode,
                anchor,
                active: self.cursor,
                to_line_end: self.visual_to_line_end,
                block: None,
            })
        };
        let Some(current) = current else {
            return CommandOutput::unsupported("current Visual selection is missing");
        };
        let checkpoint = self.clone();
        let output = self.install_visual_memory_with_layout(document, context, previous);
        if output.status != CommandStatus::Complete {
            *self = checkpoint;
            return output;
        }
        self.last_visual = Some(current);
        self.update_visual_marks();
        output
    }

    pub(super) fn restore_visual_with_layout(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
    ) -> CommandOutput {
        let Some(memory) = self.last_visual else {
            return CommandOutput {
                status: CommandStatus::Error("no previous visual selection".into()),
                ..CommandOutput::complete()
            };
        };
        let checkpoint = self.clone();
        let output = self.install_visual_memory_with_layout(document, context, memory);
        if output.status != CommandStatus::Complete {
            *self = checkpoint;
        }
        output
    }

    pub(super) fn apply_visual_block_logical_motion(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        motion: LogicalMotion,
    ) -> CommandOutput {
        let checkpoint = self.clone();
        let mut output = self.apply_logical_motion(document, motion);
        if output.status != CommandStatus::Complete || !output.cursor_moved {
            return output;
        }
        let position = match layout_position_for_offset(
            context.snapshot,
            self.cursor,
            BoundaryAffinity::Downstream,
        ) {
            Ok(position) => position,
            Err(error) => {
                *self = checkpoint;
                return layout_error(error);
            }
        };
        let installed = self.install_visual_position(document, context.snapshot, position);
        if installed.status != CommandStatus::Complete {
            *self = checkpoint;
            return installed;
        }
        output.merge(installed);
        output
    }
}

fn visual_block_anchor_row(
    snapshot: &LayoutSnapshot,
    endpoint: VisualBlockEndpoint,
    anchor: TextAnchor,
) -> Result<Option<usize>, VisualBlockRebindError> {
    if !snapshot.coverage.contains_text_offset(anchor.offset()) {
        return Ok(None);
    }
    if let Some(row) = snapshot.rows.iter().position(|row| {
        row.carets.iter().any(|caret| {
            caret.point.text_offset == anchor.offset() && caret.point.affinity == anchor.affinity()
        })
    }) {
        return Ok(Some(row));
    }
    match snapshot.logical_endpoint_geometry(anchor.offset(), anchor.affinity()) {
        Ok(geometry) => Ok(Some(geometry.row_index)),
        Err(LayoutError::OutsideMaterializedCoverage) => Ok(None),
        Err(_) => Err(VisualBlockRebindError::EndpointNotInLayout {
            endpoint,
            offset: anchor.offset(),
            affinity: anchor.affinity(),
        }),
    }
}

pub(super) fn active_visual_block_from_selection(
    document: &Document,
    selection: &BlockSelection,
) -> Result<ActiveVisualBlock, DocumentError> {
    let (anchor_association, active_association) =
        if selection.anchor.text_offset <= selection.active.text_offset {
            (Association::AfterInsertion, Association::BeforeInsertion)
        } else {
            (Association::BeforeInsertion, Association::AfterInsertion)
        };
    Ok(ActiveVisualBlock {
        anchor: document
            .text_anchor(
                document.text_point(selection.anchor.text_offset)?,
                anchor_association,
                selection.anchor.affinity,
                DeletionRecovery::PreferFollowingThenPreceding,
            )
            .map_err(command_position_document_error)?,
        active: document
            .text_anchor(
                document.text_point(selection.active.text_offset)?,
                active_association,
                selection.active.affinity,
                DeletionRecovery::PreferFollowingThenPreceding,
            )
            .map_err(command_position_document_error)?,
        anchor_x: selection.anchor_x,
        active_x: selection.active_x,
    })
}
