//! Dispatch one command, list insertion, or pointer paste against the active view.
use super::*;
use crate::command::CommandPositionAnchors;

#[cfg_attr(test, derive(Clone))]
pub(super) enum EditingInput {
    Command(InputEvent),
    ListParagraph,
    PointerPaste {
        point: (usize, BoundaryAffinity),
        clipboard: ClipboardCommandContext,
    },
}

struct InputPositions {
    commands: CommandInterpreter,
    anchors: CommandPositionAnchors,
    others: Vec<(ViewId, CommandPositionAnchors)>,
}

struct InputHistory {
    parent: HistoryLocation,
    before: HistoryRestorationSnapshot,
    depth: usize,
    generation: u64,
}

impl InputHistory {
    fn continues_group(&self, generation: u64) -> bool {
        self.depth > 0 && self.generation == generation
    }
}

impl<P: TextMeasurementProvider> Core<P> {
    #[cfg(test)]
    fn inject_input_panic(&mut self, event: &EditingInput, stage: InputPanicStage) {
        if !matches!((event, self.input_panic.as_ref()),
            (EditingInput::Command(input), Some((expected, requested))) if input == expected && stage == *requested)
        {
            return;
        }
        self.input_panic = None;
        if stage == InputPanicStage::AfterNestedCommand {
            let _abandoned = self.document.begin_command_checkpoint();
            self.document.insert(0, "abandoned").unwrap();
        }
        panic!("injected input publication panic at {stage:?}");
    }

    pub(super) fn dispatch_input(
        &mut self,
        view_id: ViewId,
        event: EditingInput,
        clipboard_context: Option<&ClipboardCommandContext>,
        emitted_replay: &mut Option<ReplayPlan>,
    ) -> Result<CoreOutcome, CoreError> {
        let kind = match event {
            EditingInput::PointerPaste { .. } => Publication::PointerPaste,
            _ => Publication::Input,
        };
        self.publish_atomically(view_id, kind, |core| {
            #[cfg(test)]
            let panic_event = event.clone();
            #[cfg(test)]
            core.inject_input_panic(&panic_event, InputPanicStage::BeforeDispatch);
            if kind == Publication::PointerPaste {
                core.finalize_style_edit_group()?;
            }
            core.install_buffer_commands(view_id);
            let parked = core.prepare_input_edit_group(view_id);
            let result =
                core.dispatch_grouped_input(view_id, event, clipboard_context, emitted_replay);
            core.restore_parked_edit_group(parked);
            #[cfg(test)]
            core.inject_input_panic(&panic_event, InputPanicStage::AfterDispatch);
            #[cfg(test)]
            core.inject_input_panic(&panic_event, InputPanicStage::AfterNestedCommand);
            result
        })
    }

    fn dispatch_grouped_input(
        &mut self,
        view_id: ViewId,
        event: EditingInput,
        clipboard_context: Option<&ClipboardCommandContext>,
        emitted_replay: &mut Option<ReplayPlan>,
    ) -> Result<CoreOutcome, CoreError> {
        // Construct the large snapshots in place. Returning them together
        // through Result copies the interpreter even on a simple motion.
        let commands = &self.views[&view_id].commands;
        let anchors = commands.capture_position_anchors(&self.document)?;
        let history = InputHistory {
            parent: self.document.history_status().current,
            depth: self.document.edit_group_depth(),
            generation: self.document.edit_group_generation(),
            before: commands
                .substitute_confirmation_history(&self.document)
                .cloned()
                .unwrap_or_else(|| anchors.history_snapshot()),
        };
        let others = self.capture_view_anchors(
            self.views.keys().copied().filter(|id| *id != view_id),
            CommandInterpreter::capture_position_anchors,
        )?;
        let positions = InputPositions {
            commands: commands.clone(),
            anchors,
            others,
        };
        let (input, pointer_paste) = match &event {
            EditingInput::Command(input) => (Some(input), None),
            EditingInput::PointerPaste { clipboard, .. } => (None, Some(clipboard)),
            EditingInput::ListParagraph => (None, None),
        };
        let mut composition_changes = Vec::new();
        if pointer_paste.is_some() {
            self.discard_completion(view_id);
            if self.views[&view_id].composition.is_some() {
                composition_changes = self
                    .handle_composition_event(view_id, CompositionEvent::Cancel)?
                    .composition_changes;
            }
        }
        let was_visual_block = self.views[&view_id]
            .commands
            .active_visual_block_endpoint_offsets()
            .is_some();
        let (requires_layout, layout_intent, target_geometry_only) = {
            let target_view = self
                .views
                .get(&view_id)
                .expect("view existence checked above");
            let requires_layout = input.is_some_and(|input| {
                target_view.commands.requires_layout_for_input(
                    &self.document,
                    input,
                    clipboard_context,
                )
            }) || pointer_paste.is_some_and(|clipboard| {
                target_view
                    .commands
                    .pointer_paste_requires_layout(&self.document, clipboard)
            });
            let intent = if pointer_paste.is_some()
                || input.is_some_and(|input| {
                    target_view.commands.layout_input_preserves_viewport(input)
                }) {
                ImmediateLayoutIntent::PreserveViewport
            } else {
                ImmediateLayoutIntent::RevealCaret
            };
            (
                requires_layout,
                intent,
                input.is_some_and(|input| {
                    target_view.commands.is_ex_address_layout_input(input)
                        || target_view
                            .commands
                            .is_counted_viewport_alignment_input(input)
                }),
            )
        };
        let layout_is_stale = if requires_layout {
            self.ensure_command_layout(view_id, layout_intent, target_geometry_only)?
        } else {
            false
        };
        self.retire_syntax_baseline_anchors();
        let target_view = self
            .views
            .get_mut(&view_id)
            .expect("view existence checked above");
        update_viewport_anchor(&self.document, target_view);
        if pointer_paste.is_some()
            || matches!(
                input,
                Some(InputEvent::Key(
                    crate::command::Key::PasteClipboard
                        | crate::command::Key::PasteClipboardMatchingStyle
                ))
            )
        {
            if let Some(viewport) = &mut target_view.viewport_anchor {
                // A paste at the first visible boundary should grow
                // down the page, like incremental typing. Other views
                // still follow their existing text after insertion.
                viewport.anchor = self.document.text_anchor(
                    self.document.text_point(viewport.anchor.offset())?,
                    Association::BeforeInsertion,
                    viewport.anchor.affinity(),
                    viewport.anchor.deletion_recovery(),
                )?;
            }
        }
        let before = self.document.revision();
        let old_viewport_top = target_view.layout.viewport_top();
        let (command_result, committed_position_map) =
            self.document
                .capture_position_maps(|document| -> Result<_, CoreError> {
                    let mut context = if requires_layout {
                        let snapshot = target_view
                            .layout
                            .snapshot()
                            .expect("required layout was just made exact");
                        let viewport = Viewport::new(
                            target_view.layout.viewport_top(),
                            target_view.layout.height(),
                        )?;
                        Some(
                            LayoutCommandContext::new(
                                snapshot,
                                target_view.layout.wrap(),
                                viewport,
                            )
                            .with_viewport_left(target_view.layout.viewport_left()),
                        )
                    } else {
                        None
                    };
                    let step = match event {
                        EditingInput::Command(input) => target_view.commands.handle_for_core(
                            document,
                            input,
                            context.as_mut(),
                            clipboard_context,
                        )?,
                        EditingInput::PointerPaste { point, clipboard } => {
                            target_view.commands.paste_at_pointer_for_core(
                                document,
                                context.as_ref(),
                                point,
                                &clipboard,
                            )?
                        }
                        EditingInput::ListParagraph => target_view
                            .commands
                            .insert_list_paragraph_for_core(document)?,
                    };
                    Ok(match context {
                        Some(context) => (
                            step,
                            context.viewport().top,
                            context.viewport_command(),
                            context.requested_viewport_left(),
                        ),
                        None => (step, old_viewport_top, false, None),
                    })
                });
        // Always finish the capture before propagating a controller
        // error. A failed model operation contributes no transition;
        // a compound command which deliberately retains earlier
        // commits still leaves a complete exact map available to the
        // coordinator once its error policy is published.
        let (step, viewport_top, viewport_command, requested_left) = command_result?;
        let CommandStep {
            output: command,
            replay,
        } = step;
        if matches!(command.status, CommandStatus::NeedsMoreLayout(_)) {
            debug_assert_eq!(self.document.revision(), before);
            return Ok(CoreOutcome {
                command: Some(command),
                layout_changed: layout_is_stale,
                ..CoreOutcome::default()
            });
        }
        *emitted_replay = replay;
        target_view.layout.set_viewport_top(viewport_top)?;
        let mut option_layout_changed = false;
        let mut buffer_whitespace_changed = false;
        if let Some(ex) = command.ex_outcome.as_ref() {
            for effect in &ex.option_effects {
                match (&effect.name, &effect.new_value) {
                    (_, ExOptionValue::VisibleWhitespace(_)) => {
                        option_layout_changed = true;
                    }
                    (_, ExOptionValue::Indentation(value)) => {
                        if let ExOptionValue::Indentation(old) = &effect.old_value {
                            buffer_whitespace_changed |=
                                old.effective().tabstop != value.effective().tabstop;
                            option_layout_changed |= buffer_whitespace_changed;
                        }
                    }
                    (ExOptionName::Wrap, ExOptionValue::Boolean(value)) => {
                        let changed = target_view.layout.wrap() != *value;
                        option_layout_changed |= changed;
                        if changed {
                            cancel_active_layout_work(target_view);
                        }
                        target_view.layout.set_wrap(*value);
                    }
                    _ => {}
                }
            }
        }
        let changed = self.document.revision() != before;
        // Ordinary edits keep the viewport's text anchor. Pinning the
        // editing baseline would turn intentional paragraph/font changes
        // into scrolling of otherwise unchanged surrounding content.
        let cursor_moved = command.cursor_moved;
        if !changed && (cursor_moved || viewport_command || command.revealed_search_match.is_some())
        {
            target_view.diff_edit_viewport = None;
        }
        let history_navigation = command.history_navigation;
        // Search prompts temporarily change mode while retaining the
        // rectangle and its exact layout. Release dense geometry only
        // when the command actually discards that selection.
        let command_requests_relayout =
            was_visual_block && target_view.commands.visual_block().is_none();
        let command_requests_reveal = command.revealed_search_match.is_some()
            || (!viewport_command || changed) && (changed || cursor_moved);
        let command_presentation_intent = if command_requests_reveal && changed {
            ImmediateLayoutIntent::PreserveViewportAndRevealCaret
        } else if command_requests_reveal {
            ImmediateLayoutIntent::RevealCaret
        } else {
            ImmediateLayoutIntent::PreserveViewport
        };
        let viewport_changed = target_view.layout.viewport_top() != old_viewport_top;
        let remains_in_edit = target_view.commands.holds_input_edit_group(&self.document);
        if let Some(floor) = self.replay_undo_floor {
            debug_assert!(
                history_navigation || self.document.edit_group_depth() >= floor,
                "compound replay closed its coordinator-owned undo group"
            );
        } else if remains_in_edit {
            self.edit_group_owner = Some(view_id);
        } else if self.edit_group_owner == Some(view_id) {
            self.document.close_edit_group();
            self.edit_group_owner = None;
        }
        let mut outcome = CoreOutcome {
            command: Some(command),
            document_changed: changed,
            composition_changes,
            layout_changed: layout_is_stale
                || changed
                || option_layout_changed
                || command_requests_relayout
                || command_requests_reveal
                || viewport_changed,
            ..CoreOutcome::default()
        };
        let mut rebased = Vec::new();
        if changed {
            // The source publication is the invalidation point for
            // every attached view, not only the invoking one.
            self.cancel_all_active_layout_work();
            let revision = self.document.revision();
            if committed_position_map.document() != self.document.id()
                || committed_position_map.source_revision() != before
                || committed_position_map.target_revision() != revision
            {
                return Err(CoreError::Position(PositionError::WrongSnapshot {
                    expected: revision,
                    actual: committed_position_map.target_revision(),
                }));
            }
            let map = committed_position_map;
            rebased = self.rebase_input_views(view_id, &positions, &map, cursor_moved)?;
            outcome.position_map = Some(map);
        }
        self.publish_input_history(
            view_id,
            &history,
            changed,
            history_navigation,
            remains_in_edit,
        )?;
        if let Some(map) = outcome.position_map.as_ref() {
            self.rebase_viewport_anchors(map)?;
        }
        // All fallible controller/history publication checks have
        // succeeded. Presentation sessions can now be invalidated.
        for (id, commands) in rebased {
            self.views
                .get_mut(&id)
                .expect("prepared view remains attached during serial dispatch")
                .commands = commands;
        }
        if let Some(map) = &outcome.position_map {
            self.publish_input_marks(view_id, &history, map, history_navigation);
        }
        if changed {
            for (id, view) in &mut self.views {
                if *id == view_id {
                    continue;
                }
                if let Some(session) = view.composition.take() {
                    view.composition_layout = None;
                    outcome.composition_changes.push(ViewCompositionChange {
                        view: *id,
                        outcome: ViewCompositionOutcome::Invalidated {
                            reason: CompositionCancelReason::ExternalDocumentChange,
                            base_revision: session.base_revision(),
                            current_revision: self.document.revision(),
                        },
                    });
                }
            }
        }
        self.publish_buffer_commands(view_id);
        if let Some(left) = requested_left {
            // Horizontal `z` commands own the new origin; materialize
            // sparse long-line geometry for it like explicit scrolling.
            let top = self.views[&view_id].layout.viewport_top();
            let previous = self.views[&view_id].layout.viewport_left();
            match self.materialize_requested_viewport(view_id, left, top) {
                Ok(()) => {
                    outcome.layout_changed |=
                        self.views[&view_id].layout.viewport_left() != previous
                }
                Err(error) => self.record_presentation_error(view_id, error),
            }
        }
        if buffer_whitespace_changed && !changed {
            for id in self
                .views
                .keys()
                .copied()
                .filter(|id| *id != view_id)
                .collect::<Vec<_>>()
            {
                let result = self
                    .materialize_immediate_viewport(id, ImmediateLayoutIntent::PreserveViewport)
                    .and_then(|_| self.rematerialize_active_composition(id, false));
                if let Err(error) = result {
                    self.record_presentation_error(id, error);
                }
            }
        }
        let presentation_result = if changed {
            self.materialize_views_after_document_change(
                view_id,
                if history_navigation {
                    ImmediateLayoutIntent::PreserveViewport
                } else {
                    command_presentation_intent
                },
            );
            if history_navigation {
                self.reveal_history_change(
                    view_id,
                    outcome
                        .position_map
                        .as_ref()
                        .expect("changed history has a position map"),
                    history.parent.node,
                )
            } else {
                Ok(())
            }
        } else if option_layout_changed || command_requests_relayout {
            self.materialize_immediate_viewport(view_id, command_presentation_intent)
        } else if command_requests_reveal && self.open_collapsed_at_caret(view_id).unwrap_or(false)
        {
            // The caret moved onto collapsed context, which is now shown.
            self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::RevealCaret)
        } else if command_requests_reveal {
            let reveal = {
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("invoking view remains attached during serial dispatch");
                viewport::reveal_caret_row(&self.document, view)
            };
            match reveal {
                Ok(()) => {
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("invoking view remains attached during serial dispatch");
                    update_viewport_anchor(&self.document, view);
                    Ok(())
                }
                Err(LayoutError::OutsideMaterializedCoverage) => {
                    self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::RevealCaret)
                }
                Err(error) => Err(CoreError::Layout(error)),
            }
        } else if target_geometry_only
            && !viewport_command
            && self.views[&view_id]
                .layout
                .snapshot()
                .is_some_and(|snapshot| {
                    snapshot.missing_viewport_edges(
                        old_viewport_top,
                        self.views[&view_id].layout.height(),
                    ) != (false, false)
                })
        {
            self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::PreserveViewport)
        } else {
            let view = self
                .views
                .get_mut(&view_id)
                .expect("invoking view remains attached during serial dispatch");
            update_viewport_anchor(&self.document, view);
            Ok(())
        };
        if let Err(error) = presentation_result {
            // Model/controller publication is complete. Retain the
            // previous immutable snapshot and surface only a view
            // presentation diagnostic, matching the existing commit
            // failure policy.
            self.record_presentation_error(view_id, error);
        }
        Ok(outcome)
    }

    fn publish_input_marks(
        &mut self,
        view_id: ViewId,
        history: &InputHistory,
        map: &PositionMap,
        history_navigation: bool,
    ) {
        if map.domain() != crate::document::PositionDomain::FormattedText {
            return;
        }
        let mut ranges = map.replacements().map(|(_, new)| new);
        let Some(mut range) = ranges.next() else {
            return;
        };
        let mut offset = range.start;
        for next in ranges {
            offset = next.start;
            range = range.start.min(next.start)..range.end.max(next.end);
        }
        // Offsets of the acting projection, translated into each view's.
        let acting_kind = self.document.kind_for(self.views[&view_id].presentation);
        let previous_focus = self.document.focus();
        let semantic_marks = (!history_navigation)
            .then(|| {
                self.views[&view_id]
                    .commands
                    .affected_change_marks(&self.document)
            })
            .flatten();
        let continuing = history.continues_group(self.document.edit_group_generation())
            && matches!(
                self.views[&view_id].commands.mode(),
                Mode::Insert | Mode::Replace
            );
        for view in self.views.values_mut() {
            let kind = self.document.kind_for(view.presentation);
            let translate = |offset| self.document.translate_offset(acting_kind, kind, offset);
            let (Some(start), Some(end)) = (translate(range.start), translate(range.end)) else {
                continue;
            };
            let semantic_marks = semantic_marks.as_ref().and_then(|range| {
                Some(crate::command::AffectedMarks {
                    start: translate(range.start)?,
                    end: translate(range.end)?,
                })
            });
            self.document.set_focus(view.presentation);
            view.commands.note_affected_range(
                &self.document,
                start.min(end)..start.max(end),
                continuing,
                !history_navigation,
            );
            if let Some(range) = semantic_marks {
                view.commands.publish_affected_change_marks(range);
            }
        }
        self.document.set_focus(previous_focus);
        if !history_navigation {
            // Every view of the buffer shares the change list (`g;`).
            // Typing that continues an open edit group stays one unit.
            let generation = self.document.edit_group_generation();
            let new_unit = !history.continues_group(generation);
            for (id, view) in &mut self.views {
                let kind = self.document.kind_for(view.presentation);
                let Some(offset) = self.document.translate_offset(acting_kind, kind, offset) else {
                    continue;
                };
                self.document.set_focus(view.presentation);
                view.commands.note_change(
                    &self.document,
                    offset,
                    *id == view_id,
                    generation,
                    new_unit,
                );
            }
            self.document.set_focus(previous_focus);
        }
    }

    /// Validate every view against its own projection before installing
    /// any of the inactive controllers.
    fn rebase_input_views(
        &mut self,
        view_id: ViewId,
        positions: &InputPositions,
        map: &PositionMap,
        cursor_moved: bool,
    ) -> Result<Vec<(ViewId, CommandInterpreter)>, CoreError> {
        let before = map.source_revision();
        let commands = &mut self
            .views
            .get_mut(&view_id)
            .expect("invoking view remains attached")
            .commands;
        if !commands.rebase_unchanged_persistent_positions(
            &self.document,
            &positions.commands,
            &positions.anchors,
            map,
            cursor_moved,
        )? {
            return Err(CoreError::Position(PositionError::WrongSnapshot {
                expected: before,
                actual: positions.anchors.revision(),
            }));
        }
        let mut rebased = Vec::with_capacity(positions.others.len());
        for &(id, ref anchors) in &positions.others {
            let mut commands = self
                .views
                .get(&id)
                .expect("captured view remains attached during serial dispatch")
                .commands
                .clone();
            let transition = self.view_transition(id, map, anchors.revision());
            if !commands.apply_position_map(anchors, &transition)? {
                // Captures and the map are both prepared against
                // `before`; a mismatch means the serial coordinator
                // invariant was violated. Do not partially publish
                // any of the prepared controller states.
                return Err(CoreError::Position(PositionError::WrongSnapshot {
                    expected: before,
                    actual: anchors.revision(),
                }));
            }
            let previous = self.document.focus();
            self.focus_view(id);
            let recovered = commands
                .recover_physical_cursor_display(&self.document)
                .and_then(|_| {
                    commands
                        .capture_position_anchors(&self.document)
                        .map(|_| ())
                })
                .and_then(|()| commands.recover_physical_cursor_display(&self.document));
            commands.follow_format_line_mode(self.document.format());
            self.document.set_focus(previous);
            recovered?;
            rebased.push((id, commands));
        }
        Ok(rebased)
    }

    fn publish_input_history(
        &mut self,
        view_id: ViewId,
        history: &InputHistory,
        changed: bool,
        history_navigation: bool,
        remains_in_edit: bool,
    ) -> Result<(), CoreError> {
        if changed && history_navigation {
            let restoration = self
                .document
                .history_restoration_between(
                    history.parent.node,
                    self.document.history_status().current.node,
                )?
                .expect("history navigation traverses a recorded edge");
            let commands = &mut self
                .views
                .get_mut(&view_id)
                .expect("invoking view remains attached")
                .commands;
            commands.apply_history_restoration(&self.document, &restoration)?;
            commands.follow_format_line_mode(self.document.format());
            // Undo/redo closes even a transient Insert Ctrl-O group. The
            // replay driver will open its next segment after publication.
            self.document.close_edit_group();
            self.edit_group_owner = None;
            self.edit_group_restoration = None;
            self.replay_undo_floor = None;
            return Ok(());
        }

        let generation = self.document.edit_group_generation();
        let open = self.edit_group_restoration.as_ref();
        let commands = &self.views[&view_id].commands;
        if changed {
            let before = open
                .filter(|group| {
                    history.continues_group(generation) && group.generation == generation
                })
                .map_or(&history.before, |group| &group.before);
            let after = commands.capture_history_restoration(&self.document)?;
            self.document.attach_history_restoration(
                self.document.history_status().current.node,
                HistoryRestoration::new(before.clone(), after),
            )?;
        } else if !remains_in_edit {
            // Escape can finish the group with a different caret and no edit.
            if let Some(group) = open {
                let current = self.document.history_status().current;
                if current != group.parent {
                    let after = commands.capture_history_restoration(&self.document)?;
                    self.document.attach_history_restoration(
                        current.node,
                        HistoryRestoration::new(group.before.clone(), after),
                    )?;
                }
            }
        }
        if remains_in_edit {
            if !open.is_some_and(|group| group.generation == generation) {
                let began_here =
                    history.depth == 0 && generation == history.generation.saturating_add(1);
                // Insert Ctrl-O starts a new group *after* the Normal command.
                // Its baseline must include the command's edits and motion.
                let resumed = began_here && commands.reopened_group_after_insert_normal_once();
                let (before, parent) = if !resumed
                    && open.is_none()
                    && (generation == history.generation || began_here)
                {
                    (history.before.clone(), history.parent)
                } else {
                    (
                        commands.capture_history_restoration(&self.document)?,
                        self.document.history_status().current,
                    )
                };
                self.edit_group_restoration = Some(OpenGroupRestoration {
                    generation,
                    parent,
                    before,
                });
            }
        } else if self.replay_undo_floor.is_none() {
            self.edit_group_restoration = None;
        }
        Ok(())
    }
}
