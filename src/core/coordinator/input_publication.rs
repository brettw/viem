//! One publication boundary for a native transaction or one input replay step.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Publication {
    Native,
    Input,
    PointerPaste,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rollback {
    FailedCommand,
    RetryLayout,
    CancelledPaste,
    Interrupted,
}

impl Publication {
    fn rollback(self, result: &Result<CoreOutcome, CoreError>) -> Option<Rollback> {
        match result {
            Err(CoreError::InputPanic) => Some(Rollback::Interrupted),
            Err(_) if self == Self::PointerPaste => Some(Rollback::CancelledPaste),
            Err(_) => Some(Rollback::FailedCommand),
            Ok(outcome) if self != Self::Native => {
                let command = outcome.command.as_ref()?;
                if matches!(command.status, CommandStatus::NeedsMoreLayout(_)) {
                    Some(Rollback::RetryLayout)
                } else if self == Self::PointerPaste
                    && (command.status != CommandStatus::Complete || !command.cursor_moved)
                {
                    Some(Rollback::CancelledPaste)
                } else {
                    None
                }
            }
            Ok(_) => None,
        }
    }
}

/// Only model/controller state participates in input publication. Layout
/// snapshots remain disposable, and no document-sized layout cache is cloned.
struct InputPublicationCheckpoint {
    document: crate::document::DocumentCommandCheckpoint,
    buffer_commands: BufferCommandState,
    buffer_marks_kind: crate::document::ProjectionKind,
    views: BTreeMap<ViewId, InputViewCheckpoint>,
    edit_group_owner: Option<ViewId>,
    edit_group_restoration: Option<OpenGroupRestoration>,
    style_edit_group: Option<OpenStyleEditGroup>,
    replay_undo_floor: Option<usize>,
    queued_replay: Option<ReplayPlan>,
}

struct InputViewCheckpoint {
    commands: CommandInterpreter,
    composition: Option<CompositionSession>,
    completion: Option<crate::command::completion::CompletionSession>,
    viewport_anchor: Option<ViewportTextAnchor>,
    viewport_left: f32,
    viewport_top: f32,
    wrap: bool,
}

impl<P: TextMeasurementProvider> Core<P> {
    /// Model changes remain tentative until view rebasing and history capture
    /// finish. A compound replay publishes each successful step independently.
    pub(super) fn publish_atomically(
        &mut self,
        view_id: ViewId,
        kind: Publication,
        publish: impl FnOnce(&mut Self) -> Result<CoreOutcome, CoreError>,
    ) -> Result<CoreOutcome, CoreError> {
        let checkpoint = self.begin_input_publication();
        // Pointer paste tentatively cancels marked text or completion. Keep
        // its displayed layout by moving it, without copying a layout cache.
        let preview = if kind == Publication::PointerPaste {
            self.views
                .get_mut(&view_id)
                .and_then(|view| view.composition_layout.take())
        } else {
            None
        };
        let mut result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| publish(self)))
            .unwrap_or(Err(CoreError::InputPanic));
        if let Some(reason) = kind.rollback(&result) {
            self.rollback_input_publication(view_id, checkpoint, reason);
            if kind == Publication::PointerPaste && reason != Rollback::Interrupted {
                self.views
                    .get_mut(&view_id)
                    .expect("validated input view")
                    .composition_layout = preview;
                if let Ok(outcome) = &mut result {
                    // Cancelling marked text was tentative too.
                    outcome.composition_changes.clear();
                }
            }
        } else {
            self.document.commit_command_checkpoint(checkpoint.document);
        }
        result
    }

    fn begin_input_publication(&mut self) -> InputPublicationCheckpoint {
        InputPublicationCheckpoint {
            document: self.document.begin_command_checkpoint(),
            buffer_commands: self.buffer_commands.clone(),
            buffer_marks_kind: self.buffer_marks_kind,
            views: self
                .views
                .iter()
                .map(|(id, view)| {
                    (
                        *id,
                        InputViewCheckpoint {
                            commands: view.commands.clone(),
                            composition: view.composition.clone(),
                            completion: view.completion.clone(),
                            viewport_anchor: view.viewport_anchor,
                            viewport_left: view.layout.viewport_left(),
                            viewport_top: view.layout.viewport_top(),
                            wrap: view.layout.wrap(),
                        },
                    )
                })
                .collect(),
            edit_group_owner: self.edit_group_owner,
            edit_group_restoration: self.edit_group_restoration.clone(),
            style_edit_group: self.style_edit_group.clone(),
            replay_undo_floor: self.replay_undo_floor,
            queued_replay: self.queued_replay.clone(),
        }
    }

    fn rollback_input_publication(
        &mut self,
        invoking: ViewId,
        checkpoint: InputPublicationCheckpoint,
        reason: Rollback,
    ) {
        if reason == Rollback::Interrupted {
            self.document
                .rollback_interrupted_command_checkpoint(checkpoint.document);
        } else {
            self.document
                .rollback_command_checkpoint(checkpoint.document);
        }
        self.buffer_commands = checkpoint.buffer_commands;
        self.buffer_marks_kind = checkpoint.buffer_marks_kind;
        self.edit_group_owner = checkpoint.edit_group_owner;
        self.edit_group_restoration = checkpoint.edit_group_restoration;
        self.style_edit_group = checkpoint.style_edit_group;
        self.replay_undo_floor = checkpoint.replay_undo_floor;
        self.queued_replay = checkpoint.queued_replay;
        for (id, saved) in checkpoint.views {
            let view = self
                .views
                .get_mut(&id)
                .expect("input does not detach views");
            match reason {
                Rollback::FailedCommand if id == invoking => {
                    view.commands.restore_failed_command(saved.commands)
                }
                Rollback::RetryLayout if id == invoking => view
                    .commands
                    .restore_pending_layout_checkpoint(&saved.commands),
                _ => view.commands = saved.commands,
            }
            view.composition = saved.composition;
            view.completion = saved.completion;
            view.viewport_anchor = saved.viewport_anchor;
            view.layout.set_wrap(saved.wrap);
            view.layout
                .set_viewport_top(saved.viewport_top)
                .expect("captured finite viewport");
            view.layout
                .set_viewport_left(saved.viewport_left)
                .expect("captured finite viewport");
            // NeedsMoreLayout rolls back an uncommitted input while retaining
            // its unchanged geometry. Keep validated wrap checkpoints so a
            // retry can continue locally; failed-edit revisions or restored
            // configuration changes still retire incompatible checkpoints.
            if reason == Rollback::Interrupted {
                cancel_active_layout_work(view);
                view.composition_layout = None;
                view.layout.discard_tentative_publication();
                view.engine.clear_caches();
                view.long_line_checkpoints = LongLineCheckpointCache::default();
            } else {
                let requirements = inspect_layout_provider(&view.engine);
                view.long_line_checkpoints.discard_stale(
                    &self.document,
                    &view.layout,
                    requirements,
                );
            }
        }
    }
}
