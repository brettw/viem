//! Replay frames, macros and :normal targets across edits.
use super::*;

impl CommandInterpreter {
    pub(crate) fn begin_replay_frame(&mut self) -> bool {
        if self.compound_replay_depth >= COMPOUND_REPLAY_LIMIT {
            return false;
        }
        self.compound_replay_depth += 1;
        true
    }

    pub(crate) fn set_macro_recording_suppressed(&mut self, suppressed: bool) -> bool {
        std::mem::replace(&mut self.macro_recording_suppressed, suppressed)
    }

    pub(crate) fn end_replay_frame(&mut self) {
        debug_assert!(self.compound_replay_depth > 0);
        self.compound_replay_depth = self.compound_replay_depth.saturating_sub(1);
    }

    /// A macro, mapping, `:normal` or `:global` is replaying its inputs.
    pub(crate) fn in_compound_replay(&self) -> bool {
        self.compound_replay_depth > 0
    }

    pub(crate) fn finish_deferred_insert_normal_once(
        &mut self,
        document: &mut Document,
        output: &mut CommandOutput,
    ) {
        debug_assert_eq!(self.compound_replay_depth, 0);
        self.finish_insert_normal_once(document, output);
    }

    pub(crate) fn replay_needs_abort(&self) -> bool {
        self.mode != Mode::Normal
            || self.pending != Pending::None
            || self.register_pending
            || self.command_line_state.is_some()
            || self.visual_anchor.is_some()
            || self.visual_block.is_some()
            || self.visual_block_insert.is_some()
    }

    pub(crate) fn reopened_group_after_insert_normal_once(&self) -> bool {
        self.reopened_group_after_insert_normal_once
    }

    pub(crate) fn rejects_ex_normal_macro_recording(&self, event: &InputEvent) -> bool {
        self.mode == Mode::Normal
            && self.pending == Pending::None
            && !self.register_pending
            && self.mapping_pending.is_empty()
            && *event == InputEvent::Key(Key::Char('q'))
    }

    pub(super) fn execute_ex_normal(
        &mut self,
        document: &mut Document,
        request: &ExNormalRequest,
    ) -> CommandOutput {
        if self.compound_replay_depth >= COMPOUND_REPLAY_LIMIT {
            return CommandOutput {
                status: CommandStatus::Error(format!(
                    ":normal recursion limit ({COMPOUND_REPLAY_LIMIT}) reached"
                )),
                ..CommandOutput::complete()
            };
        }

        let Some(mut targets) = self.ex_normal_targets(document, request) else {
            return CommandOutput {
                status: CommandStatus::Error(
                    ":normal range could not be bound to stable document blocks".into(),
                ),
                ..CommandOutput::complete()
            };
        };

        let mapping_was_suppressed = self.set_mapping_suppressed(request.literal);
        let original_cursor = self.cursor;
        let original_revision = document.revision();
        let mut output = CommandOutput::complete();
        self.compound_replay_depth += 1;
        document.begin_edit_group();

        for index in 0..targets.len() {
            let Some(target) = targets[index] else {
                continue;
            };
            let Some(position) = ex_normal_target_position(document, target) else {
                targets[index] = None;
                continue;
            };
            self.prepare_ex_normal_target(document, target, position);

            let (line_output, map) = document.capture_position_maps(|document| {
                Ok::<_, std::convert::Infallible>(
                    self.execute_normal_event_text(document, &request.commands),
                )
            });
            let line_output = match line_output {
                Ok(line_output) => line_output,
                Err(never) => match never {},
            };
            let stop = command_status_stops_compound(&line_output.status);
            output.merge(line_output);
            let stop = stop || command_status_stops_compound(&output.status);

            if let Err(error) = rebase_ex_normal_targets(document, &mut targets[index + 1..], &map)
            {
                output.status = CommandStatus::Error(format!(
                    ":normal could not rebase its remaining range: {error}"
                ));
                break;
            }
            if stop {
                break;
            }
        }

        document.end_edit_group();
        self.compound_replay_depth -= 1;
        self.set_mapping_suppressed(mapping_was_suppressed);
        output.document_changed |= document.revision() != original_revision;
        output.cursor_moved |= self.cursor != original_cursor;
        if matches!(
            output.status,
            CommandStatus::Pending | CommandStatus::Cancelled
        ) {
            output.status = CommandStatus::Complete;
        }
        output
    }

    pub(super) fn ex_normal_targets(
        &self,
        document: &Document,
        request: &ExNormalRequest,
    ) -> Option<Vec<Option<ExNormalTarget>>> {
        if request.at_cursor {
            // Vim runs a range-less :normal where the cursor is.
            let line = request.range.lines.first().or(Some(&request.range.start))?;
            let cursor = self
                .cursor
                .min(document.projection().text_tree().byte_len());
            let hard_line = document.hard_line_at_offset(cursor)?;
            let source = document
                .projection()
                .source_insertion_point(cursor, true)
                .and_then(|offset| document.source_point(offset).ok());
            return Some(vec![Some(ExNormalTarget {
                anchor: document
                    .text_anchor(
                        document.text_point(cursor).ok()?,
                        Association::AfterInsertion,
                        self.boundary_affinity,
                        DeletionRecovery::PreferFollowingThenPreceding,
                    )
                    .ok()?,
                hard_line_id: document.projection().hard_line_id(hard_line)?,
                domain: line.domain,
                source,
                source_end: None,
            })]);
        }
        self.resolved_ex_range_units(document, &request.range)
            .ok()?
            .into_iter()
            .map(|line| {
                let start = line.position.text_offset;
                let hard_line_id = hard_line_id_at_start(document, start)?;
                let point = document.text_point(start).ok()?;
                Some(Some(ExNormalTarget {
                    anchor: document
                        .text_anchor(
                            point,
                            Association::AfterInsertion,
                            BoundaryAffinity::Downstream,
                            DeletionRecovery::PreferFollowingThenPreceding,
                        )
                        .ok()?,
                    hard_line_id,
                    domain: line.domain,
                    source: line
                        .source
                        .as_ref()
                        .and_then(|range| document.source_point(range.start).ok()),
                    source_end: line
                        .source
                        .as_ref()
                        .and_then(|range| document.source_point(range.end).ok()),
                }))
            })
            .collect()
    }

    pub(crate) fn prepare_ex_normal_line(&mut self, document: &Document, position: usize) {
        self.mode = Mode::Normal;
        debug_assert!(position <= document.projection().text_tree().byte_len());
        self.cursor = position;
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.physical_cursor = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_block = None;
        self.active_visual_block = None;
        self.visual_block_insert = None;
        self.command_line_state = None;
        self.insert_session = None;
        if self.compound_replay_depth == 0 {
            self.insert_normal_once = None;
        }
        self.clear_pending();
    }

    pub(crate) fn prepare_ex_normal_target(
        &mut self,
        document: &Document,
        target: ExNormalTarget,
        position: usize,
    ) {
        self.prepare_ex_normal_line(document, position);
        if let Some(source) = target.source {
            self.remember_physical_cursor(document, source.offset());
        }
    }

    fn execute_normal_event_text(
        &mut self,
        document: &mut Document,
        commands: &str,
    ) -> CommandOutput {
        let mut output = CommandOutput::complete();
        let mut failure = None;

        for key in mappings::script_keys(commands.as_bytes()) {
            if self.mode == Mode::Normal && self.pending == Pending::None && key == Key::Char('q') {
                failure = Some(CommandStatus::Unsupported(
                    ":normal macro recording is not supported".into(),
                ));
                break;
            }
            match self.handle(document, InputEvent::Key(key)) {
                Ok(next) => {
                    let stop = command_status_stops_compound(&next.status);
                    output.merge(next);
                    if stop || command_status_stops_compound(&output.status) {
                        failure = Some(output.status.clone());
                        break;
                    }
                }
                Err(error) => {
                    failure = Some(CommandStatus::Error(format!(
                        ":normal command failed after its successful prefix: {error}"
                    )));
                    break;
                }
            }
        }

        let abort = self.abort_incomplete_replay(document);
        let abort_failure =
            command_status_stops_compound(&abort.status).then(|| abort.status.clone());
        output.cursor_moved |= abort.cursor_moved;
        output.document_changed |= abort.document_changed;
        output.mode_changed |= abort.mode_changed;
        if let Some(outcome) = abort.ex_outcome {
            output.merge(CommandOutput {
                status: CommandStatus::Complete,
                ex_outcome: Some(outcome),
                ..CommandOutput::complete()
            });
        }
        output.status = failure.or(abort_failure).unwrap_or(CommandStatus::Complete);
        output
    }

    pub(super) fn abort_incomplete_replay(&mut self, document: &mut Document) -> CommandOutput {
        let incomplete = self.mode != Mode::Normal
            || self.pending != Pending::None
            || self.register_pending
            || self.command_line_state.is_some()
            || self.visual_anchor.is_some()
            || self.visual_block.is_some()
            || self.visual_block_insert.is_some();
        if !incomplete {
            return CommandOutput::complete();
        }
        match self.handle(document, InputEvent::Key(Key::Escape)) {
            Ok(mut output) => {
                output.status = CommandStatus::Complete;
                output
            }
            Err(error) => CommandOutput {
                status: CommandStatus::Error(format!(
                    "could not abort an incomplete replayed command: {error}"
                )),
                ..CommandOutput::complete()
            },
        }
    }

    pub(super) fn play_macro(
        &mut self,
        document: &mut Document,
        requested: Option<char>,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        let Some(name) = requested.or(self.last_macro) else {
            return Ok(CommandOutput {
                status: CommandStatus::Error("no previous macro".into()),
                ..CommandOutput::complete()
            });
        };
        let Some(events) = self.registers.macro_events(name) else {
            return Ok(CommandOutput {
                status: CommandStatus::Error(format!("macro {name} is empty")),
                ..CommandOutput::complete()
            });
        };
        if events.is_empty() {
            return Ok(CommandOutput {
                status: CommandStatus::Error(format!("macro {name} is empty")),
                ..CommandOutput::complete()
            });
        }
        if self.compound_replay_depth >= COMPOUND_REPLAY_LIMIT {
            return Ok(CommandOutput {
                status: CommandStatus::Error(format!(
                    "macro recursion limit ({COMPOUND_REPLAY_LIMIT}) reached"
                )),
                ..CommandOutput::complete()
            });
        }
        let iterations = count.max(1);
        let replay_too_large = events
            .len()
            .checked_mul(iterations)
            .is_none_or(|total| total > MACRO_REPLAY_EVENT_LIMIT);
        if replay_too_large {
            return Ok(CommandOutput::count_error(
                CountError::ReplayEventBudgetExceeded {
                    count: iterations,
                    events_per_iteration: events.len(),
                    limit: MACRO_REPLAY_EVENT_LIMIT,
                },
            ));
        }
        self.last_macro = Some(name);
        if self.plan_compound_replay {
            self.pending_replay = Some(ReplayPlan::Macro(MacroReplayPlan {
                register: name,
                iterations,
                events: events.to_vec(),
            }));
            return Ok(CommandOutput::complete());
        }
        self.compound_replay_depth += 1;
        let previous_macro = self.executing_macro.replace(name);
        document.begin_edit_group();
        let mut output = CommandOutput::complete();
        let mut failure_status = None;
        'replay: for _ in 0..iterations {
            for event in &events {
                match self.handle(document, event.clone()) {
                    Ok(next) => {
                        let stop = command_status_stops_compound(&next.status);
                        output.merge(next);
                        if stop || command_status_stops_compound(&output.status) {
                            failure_status = Some(output.status.clone());
                            break 'replay;
                        }
                    }
                    Err(error) => {
                        failure_status = Some(CommandStatus::Error(format!(
                            "macro {name} stopped after its successful prefix: {error}"
                        )));
                        break 'replay;
                    }
                }
            }
        }
        if failure_status.is_some() {
            let abort = self.abort_incomplete_replay(document);
            output.cursor_moved |= abort.cursor_moved;
            output.document_changed |= abort.document_changed;
            output.mode_changed |= abort.mode_changed;
            if let Some(outcome) = abort.ex_outcome {
                output.merge(CommandOutput {
                    status: CommandStatus::Complete,
                    ex_outcome: Some(outcome),
                    ..CommandOutput::complete()
                });
            }
        }
        document.end_edit_group();
        self.compound_replay_depth -= 1;
        self.executing_macro = previous_macro;
        if let Some(status) = failure_status {
            output.status = status;
        }
        Ok(output)
    }
}

fn hard_line_id_at_start(document: &Document, start: usize) -> Option<u64> {
    let line = document.hard_line_at_offset(start)?;
    document.projection().hard_line_id(line)
}

pub(crate) fn ex_normal_target_position(
    document: &Document,
    target: ExNormalTarget,
) -> Option<usize> {
    if let Some(source) = target.source {
        if source.document() != document.id() || source.revision() != document.revision() {
            return None;
        }
        let position = document
            .visible_point_for_source(source.offset(), true)
            .ok()?;
        // Rebasing already removed deleted or merged physical source lines.
        // Otherwise the containing hard line's identity shows when an earlier
        // edit deleted the target's line or merged it into its predecessor.
        if target.is_physical_line() {
            return Some(position);
        }
        let line = document.hard_line_at_offset(position)?;
        return (document.projection().hard_line_id(line) == Some(target.hard_line_id))
            .then_some(position);
    }
    let line = document.hard_line_at_offset(target.anchor.offset())?;
    (document.projection().hard_line_id(line) == Some(target.hard_line_id))
        .then_some(target.anchor.offset())
}

impl ExNormalTarget {
    pub(super) fn is_physical_line(&self) -> bool {
        self.domain == ex_addresses::ExLineDomain::PhysicalSource && self.source_end.is_some()
    }
}

/// Rebase a physical source line as Vim rebases a marked line, judged from
/// the source edit alone:
/// - It is deleted when the edit removes all of its content and terminator and
///   leaves nothing where it began, as `:d` does. New text there keeps it, as
///   replacing the whole line in place does.
/// - It is merged into its predecessor when original text now precedes it on
///   its line, or when the edit consumed its leading break and the new text
///   before it starts no line of its own.
///
/// A split Markdown paragraph, which starts the line with a new break and an
/// escaped space, therefore leaves it intact, unlike that paragraph's
/// formatted hard line identity. A substitution that joins it with an empty
/// replacement looks like deleting its predecessor; only a confirmed :global,
/// which knows its matches, tells the two apart.
pub(super) fn rebase_physical_line(
    document: &Document,
    target: &ExNormalTarget,
    source_map: &PositionMap,
) -> Result<Option<(crate::document::SourcePoint, crate::document::SourcePoint)>, PositionError> {
    let (Some(start), Some(end)) = (target.source, target.source_end) else {
        return Ok(None);
    };
    let leading_break = start
        .offset()
        .checked_sub(1)
        .map(|offset| {
            crate::document::SourcePoint::new(
                start.document(),
                start.revision(),
                start.part(),
                offset,
                source_map.source_len(),
            )
        })
        .transpose()?;
    let break_survives = match leading_break {
        Some(leading_break) => source_map.source_range_survives(leading_break, start)?,
        None => true,
    };
    // An unterminated last line also owns its leading break, so emptying it
    // leaves it in place.
    let first = leading_break
        .filter(|_| end.offset() == source_map.source_len())
        .unwrap_or(start);
    let inverse = source_map.inverted()?;
    let inserted_at = |offset: usize| -> Result<bool, PositionError> {
        match (
            document.source_point(offset),
            document.source_point(offset + 1),
        ) {
            (Ok(from), Ok(to)) => Ok(!inverse.source_range_survives(from, to)?),
            _ => Ok(false),
        }
    };
    let map = |association| -> Result<Option<crate::document::SourcePoint>, PositionError> {
        Ok(
            match source_map.map_source_point(
                start,
                association,
                DeletionRecovery::PreferFollowingThenPreceding,
            )? {
                MappingOutcome::Exact(point)
                | MappingOutcome::Moved(point)
                | MappingOutcome::RecoveredFromProvenance(point) => Some(point),
                MappingOutcome::CollapsedByDeletion(_)
                | MappingOutcome::Ambiguous(_)
                | MappingOutcome::Unresolvable(_) => None,
            },
        )
    };
    if !source_map.source_range_survives(first, end)? {
        let replaced_in_place = break_survives
            && map(Association::BeforeInsertion)?
                .map_or(Ok(false), |point| inserted_at(point.offset()))?;
        if !replaced_in_place {
            return Ok(None);
        }
    }
    // Lines inserted at the target's start come before it.
    let Some(start) = map(Association::AfterInsertion)? else {
        return Ok(None);
    };
    let Ok(line) = document.physical_line_source_range(start.offset()) else {
        return Ok(None);
    };
    let (Ok(line_start), Ok(line_end)) = (
        document.source_point(line.start),
        document.source_point(line.end),
    ) else {
        return Ok(None);
    };
    if line.start < start.offset() {
        if inverse.source_range_survives(line_start, start)? {
            return Ok(None);
        }
        let new_break = match line.start.checked_sub(1) {
            Some(offset) => inserted_at(offset)?,
            None => false,
        };
        if !break_survives && !new_break {
            return Ok(None);
        }
    }
    Ok(Some((line_start, line_end)))
}

pub(crate) fn rebase_ex_normal_targets(
    document: &Document,
    targets: &mut [Option<ExNormalTarget>],
    map: &PositionMap,
) -> Result<(), PositionError> {
    for slot in targets {
        let Some(mut target) = *slot else {
            continue;
        };
        if let Some(source) = target.source {
            target.source = match map.source_position_map() {
                Some(source_map) if target.is_physical_line() => {
                    match rebase_physical_line(document, &target, source_map)? {
                        Some((start, end)) => {
                            target.source_end = Some(end);
                            Some(start)
                        }
                        None => {
                            *slot = None;
                            continue;
                        }
                    }
                }
                Some(source_map) => match source_map.map_source_point(
                    source,
                    Association::AfterInsertion,
                    DeletionRecovery::PreferFollowingThenPreceding,
                )? {
                    MappingOutcome::Exact(point)
                    | MappingOutcome::Moved(point)
                    | MappingOutcome::RecoveredFromProvenance(point) => Some(point),
                    MappingOutcome::CollapsedByDeletion(_)
                    | MappingOutcome::Ambiguous(_)
                    | MappingOutcome::Unresolvable(_) => {
                        *slot = None;
                        continue;
                    }
                },
                None if source.revision() == document.revision() => Some(source),
                None => {
                    *slot = None;
                    continue;
                }
            };
        }
        let mapped = match map.map_text_anchor(target.anchor)? {
            MappingOutcome::Exact(anchor)
            | MappingOutcome::Moved(anchor)
            | MappingOutcome::RecoveredFromProvenance(anchor) => anchor,
            MappingOutcome::CollapsedByDeletion(_)
            | MappingOutcome::Ambiguous(_)
            | MappingOutcome::Unresolvable(_) => {
                if target.source.is_none() {
                    *slot = None;
                    continue;
                }
                let at = document
                    .visible_point_for_source(target.source.unwrap().offset(), true)
                    .map_err(|_| PositionError::ArithmeticOverflow)?;
                document
                    .text_anchor(
                        document
                            .text_point(at)
                            .map_err(|_| PositionError::ArithmeticOverflow)?,
                        Association::AfterInsertion,
                        BoundaryAffinity::Downstream,
                        DeletionRecovery::PreferFollowingThenPreceding,
                    )
                    .map_err(|_| PositionError::ArithmeticOverflow)?
            }
        };
        let retained = document
            .hard_line_at_offset(mapped.offset())
            .and_then(|line| document.projection().hard_line_id(line))
            == Some(target.hard_line_id);
        if !retained && target.source.is_none() {
            *slot = None;
            continue;
        }
        target.anchor = mapped;
        *slot = Some(target);
    }
    Ok(())
}

pub(crate) fn command_status_stops_compound(status: &CommandStatus) -> bool {
    matches!(
        status,
        CommandStatus::NeedsMoreLayout(_)
            | CommandStatus::SearchNotFound
            | CommandStatus::CountError(_)
            | CommandStatus::Unsupported(_)
            | CommandStatus::Error(_)
            | CommandStatus::RegisterReadError(_)
            | CommandStatus::RegisterWriteError(_)
            | CommandStatus::ExError(_)
            | CommandStatus::VisualBlockError(_)
    )
}
