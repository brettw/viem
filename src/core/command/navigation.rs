//! Document addresses, jumps, marks and change list navigation.
use super::*;

impl CommandInterpreter {
    /// Normal and Visual `[x`/`]x`. Sections land on the first nonblank, as
    /// Vim's `beginline()` does without an operator.
    pub(super) fn move_bracket(
        &mut self,
        document: &Document,
        forward: bool,
        key: Key,
        count: usize,
    ) -> CommandOutput {
        let Some(motion) = (match key {
            Key::Char(key) => BracketMotion::from_keys(forward, key),
            _ => None,
        }) else {
            return CommandOutput::unsupported(format!("bracket motion {key:?}"));
        };
        let Some(target) = self.bracket_destination(document, motion, count, false) else {
            return CommandOutput {
                status: CommandStatus::SearchNotFound,
                ..CommandOutput::complete()
            };
        };
        let lines = document.hard_line_snapshot();
        let destination = if matches!(motion, BracketMotion::Section { .. }) {
            first_nonblank_document(document, &lines, target.offset)
        } else {
            target.offset
        };
        self.jump_to_offset(document, destination)
    }

    pub(super) fn bracket_destination(
        &self,
        document: &Document,
        motion: BracketMotion,
        count: usize,
        with_operator: bool,
    ) -> Option<bracket_motion::BracketTarget> {
        let lines = document.hard_line_snapshot();
        bracket_target(
            &lines,
            self.cursor.min(lines.text_length()),
            motion,
            count,
            document.addressable_hard_line_count().saturating_sub(1),
            with_operator,
            &self.vim_options.text("sections"),
            self.match_rules(),
        )
    }

    /// `go`: a jump to the [count] byte of the source artifact.
    pub(super) fn goto_byte(&mut self, document: &Document, count: usize) -> CommandOutput {
        self.jump_to_offset(document, byte_offset_target(document, count))
    }

    /// `gM`: the column at [count] percent of the line's width, or half of it.
    pub(super) fn move_to_line_percent(
        &mut self,
        document: &Document,
        percent: Option<usize>,
    ) -> CommandOutput {
        let old = self.cursor;
        let lines = document.hard_line_snapshot();
        self.cursor = normalize_normal_cursor_document(
            document,
            &lines,
            self.line_percent_target(document, old, percent),
        );
        self.preferred_column = None;
        self.visual_to_line_end = false;
        CommandOutput {
            cursor_moved: old != self.cursor,
            ..CommandOutput::complete()
        }
    }

    /// Vim's `coladvance()` to [percent] of the line's display width, counted
    /// in portable Unicode columns with tabs expanded.
    pub(super) fn line_percent_target(
        &self,
        document: &Document,
        origin: usize,
        percent: Option<usize>,
    ) -> usize {
        let lines = document.hard_line_snapshot();
        let Ok(line) = lines.line_at_offset(origin.min(lines.text_length())) else {
            return origin;
        };
        let content = line.content_range();
        let Ok(text) = lines.slice_utf8(content.clone()) else {
            return origin;
        };
        let tabstop = self.indentation_options().tabstop.max(1) as usize;
        let width = crate::document::indentation_end_column(0, &text, tabstop);
        let column = match percent {
            Some(percent @ 1..=100) => width * percent / 100,
            _ => width / 2,
        };
        let mut start = 0;
        let mut last = None;
        for (offset, grapheme) in text.grapheme_indices(true) {
            let end = crate::document::indentation_end_column(start, grapheme, tabstop);
            if end > column {
                return content.start + offset;
            }
            last = Some(offset);
            start = end;
        }
        content.start + last.unwrap_or(0)
    }

    fn jump_to_offset(&mut self, document: &Document, destination: usize) -> CommandOutput {
        let old = self.cursor;
        let lines = document.hard_line_snapshot();
        self.cursor = normalize_normal_cursor_document(document, &lines, destination);
        self.preferred_column = None;
        self.visual_to_line_end = false;
        let output = CommandOutput {
            cursor_moved: old != self.cursor,
            ..CommandOutput::complete()
        };
        self.record_successful_jump(document, old, output)
    }

    /// The coordinator's record of one committed change at `offset`, after
    /// every view has been rebased to the new revision. `new_unit` is false
    /// while the change continues the previous change's undo unit.
    pub(crate) fn note_change(
        &mut self,
        document: &Document,
        offset: usize,
        invoking: bool,
        unit: u64,
        new_unit: bool,
    ) {
        const CHANGE_LIST_CAPACITY: usize = 100;
        let continued = !new_unit
            && self
                .last_change_unit
                .is_some_and(|(previous, _)| previous == unit);
        if continued
            && self.last_change_unit.is_some_and(|(_, added)| added)
            && !self.changes.is_empty()
        {
            // The first change of the unit opened this entry; later ones in
            // the same unit leave it alone.
            if invoking {
                self.change_index = self.changes.len();
            }
            return;
        }
        let lines = document.hard_line_snapshot();
        let place = |offset: usize| {
            lines
                .line_at_offset(offset.min(lines.text_length()))
                .map(|line| {
                    (
                        line.index(),
                        offset - line.content_range().start.min(offset),
                    )
                })
                .ok()
        };
        let width = match self.text_width.effective() {
            0 => 79,
            width => width as usize,
        };
        let add = match (
            self.changes.last().and_then(|last| place(*last)),
            place(offset),
        ) {
            (Some((line, column)), Some((new_line, new_column))) => {
                line != new_line || column.abs_diff(new_column) > width
            }
            _ => true,
        };
        if add {
            let at_end = self.change_index >= self.changes.len();
            if self.changes.len() == CHANGE_LIST_CAPACITY {
                self.changes.remove(0);
                self.change_index = self.change_index.saturating_sub(1);
            }
            self.changes.push(offset);
            if at_end {
                self.change_index = self.changes.len();
            }
        } else if let Some(last) = self.changes.last_mut() {
            *last = offset;
        }
        self.last_change_unit = Some((unit, add));
        // The invoking view is always after the newest change, so `g;`
        // returns to it first.
        if invoking {
            self.change_index = self.changes.len();
        }
    }

    /// `g;` (older) and `g,` (newer): move through the change list.
    pub(super) fn move_in_change_list(
        &mut self,
        document: &Document,
        newer: bool,
        count: usize,
    ) -> CommandOutput {
        let error = |text: &str| CommandOutput {
            status: CommandStatus::Error(text.into()),
            ..CommandOutput::complete()
        };
        if self.changes.is_empty() {
            return error("E664: Changelist is empty");
        }
        let last = self.changes.len() - 1;
        let index = if newer {
            match self.change_index.checked_add(count) {
                Some(index) if index <= last => index,
                _ if self.change_index == last => return error("E663: At end of changelist"),
                _ => last,
            }
        } else {
            match self.change_index.checked_sub(count) {
                Some(index) => index.min(last),
                None if self.change_index == 0 => return error("E662: At start of changelist"),
                None => 0,
            }
        };
        self.change_index = index;
        let old = self.cursor;
        let lines = document.hard_line_snapshot();
        self.cursor = normalize_normal_cursor_document(
            document,
            &lines,
            self.changes[index].min(lines.text_length()),
        );
        self.preferred_column = None;
        CommandOutput {
            cursor_moved: old != self.cursor,
            ..CommandOutput::complete()
        }
    }

    pub(crate) fn change_list(&self) -> (&[usize], usize) {
        (&self.changes, self.change_index)
    }

    /// The grapheme under a Normal cursor, or the line break at an empty line.
    pub(super) fn grapheme_at_cursor(&self, document: &Document) -> String {
        let lines = document.hard_line_snapshot();
        lines
            .grapheme_range_at(self.cursor)
            .and_then(|range| lines.slice_utf8(range).ok())
            .unwrap_or_default()
    }

    pub(super) fn file_report(&self, document: &Document) -> String {
        let path = document
            .artifact_binding()
            .map(|binding| String::from_utf8_lossy(binding.path().as_bytes()).into_owned());
        let line = document
            .hard_line_snapshot()
            .line_at_offset(self.cursor)
            .map_or(0, |line| line.index())
            + 1;
        normal_info::file_report(&normal_info::FileReport {
            name: path.as_deref(),
            modified: document.is_dirty(),
            read_only: document.is_read_only(),
            line,
            line_count: document.addressable_hard_line_count(),
            empty: document.text_len() == 0,
        })
    }

    /// Delimiter matching follows the `%` and `M` flags of 'cpoptions'.
    pub(super) fn match_rules(&self) -> delimiter_match::MatchRules {
        delimiter_match::MatchRules::from_cpoptions(&self.vim_options.text("cpoptions"))
    }

    pub(super) fn match_pair_motion(&mut self, document: &Document) -> CommandOutput {
        let old = self.cursor;
        let Some(target) = matching_pair(
            &document.hard_line_snapshot(),
            self.cursor,
            self.match_rules(),
        ) else {
            return CommandOutput {
                status: CommandStatus::SearchNotFound,
                ..CommandOutput::complete()
            };
        };
        self.cursor = target;
        self.preferred_column = None;
        let output = CommandOutput {
            cursor_moved: old != target,
            ..CommandOutput::complete()
        };
        self.record_successful_jump(document, old, output)
    }

    pub(super) fn jump_to_mark(
        &mut self,
        document: &Document,
        name: char,
        linewise: bool,
    ) -> CommandOutput {
        if name.is_ascii_uppercase() && self.plan_compound_replay {
            return self.file_mark_request(name, linewise);
        }
        let name = marks::canonical_mark(name);
        let Some(marked) = self.mark_offset(name) else {
            return CommandOutput {
                status: CommandStatus::Error(format!("mark {name} is not set")),
                ..CommandOutput::complete()
            };
        };
        let lines = document.hard_line_snapshot();
        let target = if linewise {
            first_nonblank_document(
                document,
                &lines,
                marked.min(document.projection().text_tree().byte_len()),
            )
        } else {
            normalize_normal_cursor_document(
                document,
                &lines,
                marked.min(document.projection().text_tree().byte_len()),
            )
        };
        let origin = self.cursor;
        let moved = origin != target;
        self.cursor = target;
        let output = CommandOutput {
            cursor_moved: moved,
            ..CommandOutput::complete()
        };
        self.record_successful_jump(document, origin, output)
    }

    pub(super) fn record_successful_jump(
        &mut self,
        document: &Document,
        origin: usize,
        output: CommandOutput,
    ) -> CommandOutput {
        if output.cursor_moved {
            self.retire_typing_context();
            self.record_jump(document, origin, self.cursor);
        }
        output
    }

    pub(crate) fn record_native_jump(&mut self, document: &Document, origin: usize) {
        if origin != self.cursor {
            self.record_jump(document, origin, self.cursor);
        }
    }

    pub(super) fn record_jump(&mut self, document: &Document, from: usize, to: usize) {
        if self.global_replay_depth > 0 {
            return;
        }
        self.marks.insert('\'', from);
        self.previous_jump_anchor = document.text_point(from).ok().and_then(|point| {
            document
                .text_anchor(
                    point,
                    Association::AfterInsertion,
                    BoundaryAffinity::Downstream,
                    DeletionRecovery::PreferFollowingThenPreceding,
                )
                .ok()
        });
        self.jumps_revision = Some(document.revision());
        let lines = document.hard_line_snapshot();
        // `jumps[jump_index]` is the live location. A new jump after CTRL-O
        // discards the newer branch, and an ordinary motion since the last
        // jump replaces that live slot with its exact origin.
        if self.jump_index + 1 < self.jumps.len() {
            self.jumps.truncate(self.jump_index + 1);
        }
        if !self.jumps.is_empty() {
            self.jumps.pop();
        }
        let origin_line = lines
            .line_at_offset(from.min(lines.text_length()))
            .expect("a jump origin resolves to one hard line")
            .index();
        self.jumps.retain(|position| {
            lines
                .line_at_offset((*position).min(lines.text_length()))
                .expect("a retained jump resolves to one hard line")
                .index()
                != origin_line
        });
        self.jumps.push(from);
        const JUMP_LIST_CAPACITY: usize = 100;
        if self.jumps.len() > JUMP_LIST_CAPACITY {
            let excess = self.jumps.len() - JUMP_LIST_CAPACITY;
            self.jumps.drain(..excess);
        }
        // Keep one live destination in addition to Vim's 100 remembered jump
        // origins. It becomes an origin (and is deduplicated by hard line) at
        // the next jump.
        self.jumps.push(to);
        self.jump_index = self.jumps.len() - 1;
    }

    pub(super) fn navigate_jump(
        &mut self,
        document: &Document,
        newer: bool,
        count: usize,
    ) -> CommandOutput {
        if self.jumps.is_empty() {
            return CommandOutput {
                status: CommandStatus::Error("jump list is empty".into()),
                ..CommandOutput::complete()
            };
        }
        let old = self.cursor;
        // Vim snapshots the live cursor when CTRL-O first leaves the newest
        // position. Once traversal is within the list, ordinary cursor motion
        // does not rewrite the historical entry under the traversal index.
        if !newer && self.jump_index + 1 == self.jumps.len() {
            self.jumps[self.jump_index] = old;
        }
        let old_index = self.jump_index;
        for _ in 0..count {
            if newer {
                if self.jump_index + 1 >= self.jumps.len() {
                    break;
                }
                self.jump_index += 1;
            } else {
                if self.jump_index == 0 {
                    break;
                }
                self.jump_index -= 1;
            }
        }
        self.cursor = normalize_normal_cursor_document(
            document,
            &document.hard_line_snapshot(),
            self.jumps[self.jump_index].min(document.projection().text_tree().byte_len()),
        );
        CommandOutput {
            status: if self.jump_index == old_index {
                CommandStatus::Error(if newer {
                    "already at newest jump".into()
                } else {
                    "already at oldest jump".into()
                })
            } else {
                CommandStatus::Complete
            },
            cursor_moved: old != self.cursor,
            ..CommandOutput::complete()
        }
    }
}

/// The text position of the [count] source byte (`go`, `:goto`). Positions
/// past the end land on the last addressable line, as Vim's `goto_byte()` does.
pub(super) fn byte_offset_target(document: &Document, count: usize) -> usize {
    let source_length = document.source_byte_len();
    let source = count.saturating_sub(1).min(source_length);
    let lines = document.hard_line_snapshot();
    let mapped = document
        .source_point(source)
        .ok()
        .and_then(|point| {
            document
                .map_source_point(point, BoundaryAffinity::Downstream)
                .ok()
        })
        .map(|mapped| mapped.text().offset());
    match mapped {
        Some(offset) if offset < lines.text_length() => offset,
        _ => {
            let last = nth_line_start(&lines, document.addressable_hard_line_count());
            last_grapheme_on_line(&lines, last)
        }
    }
}

/// A completed command whose only effect is a message for the native output surface.
pub(super) fn info_message(text: String) -> CommandOutput {
    let mut outcome = ExOutcome::default();
    outcome
        .frontend_requests
        .push(ExFrontendRequest::Info(ex_execute::ExInfoRequest::Message(
            text,
        )));
    CommandOutput {
        ex_outcome: Some(outcome),
        ..CommandOutput::complete()
    }
}

pub(super) fn percentage_line(lines: &HardLineSnapshot, percent: usize) -> Option<usize> {
    (1..=100).contains(&percent).then(|| {
        line_count(lines)
            .saturating_mul(percent)
            .div_ceil(100)
            .max(1)
    })
}

pub(super) fn physical_percentage_line(document: &Document, percent: usize) -> Option<usize> {
    (1..=100).contains(&percent).then(|| {
        document
            .physical_source_line_number_count()
            .saturating_mul(percent)
            .div_ceil(100)
            .max(1)
    })
}

pub(super) fn invalid_percentage(percent: usize) -> CommandOutput {
    CommandOutput {
        status: CommandStatus::Error(format!(
            "percentage must be between 1 and 100, got {percent}"
        )),
        ..CommandOutput::complete()
    }
}
