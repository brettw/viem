//! Parse operator operands and resolve motions to extents.
use super::navigation::{byte_offset_target, percentage_line};
use super::*;

impl CommandInterpreter {
    /// Apply a pending operator to a motion that names its own failure.
    pub(super) fn execute_operator_motion(
        &mut self,
        document: &mut Document,
        pending: PendingOperator,
        motion: OperatorMotion,
    ) -> Result<CommandOutput, DocumentError> {
        let count = match effective_operator_count(pending) {
            Ok(count) => count,
            Err(error) => return Ok(CommandOutput::count_error(error)),
        };
        let Some(extent) = self.resolve_operator_extent(document, pending.operator, motion, count)
        else {
            return Ok(CommandOutput {
                status: CommandStatus::SearchNotFound,
                ..CommandOutput::complete()
            });
        };
        self.apply_operator_motion_with_jump(
            document,
            pending.operator,
            extent,
            pending.register,
            motion,
            count,
        )
    }

    pub(super) fn start_operator(
        &mut self,
        operator: Operator,
        count: usize,
        count_explicit: bool,
    ) {
        self.pending = Pending::Operator(PendingOperator {
            operator,
            operator_count: count,
            operator_count_explicit: count_explicit,
            motion_count: None,
            register: self.requested_register.take(),
            g_prefix: false,
        });
    }

    pub(super) fn handle_operator_key(
        &mut self,
        document: &mut Document,
        key: Key,
        pending: PendingOperator,
    ) -> Result<CommandOutput, DocumentError> {
        // Prefixes and counts were consumed by the controller. Only the
        // terminal motion can reach this point.
        if !pending.g_prefix {
            if let Key::Char(command @ (';' | ',')) = key {
                let Some(mut find) = self.last_find.clone() else {
                    self.pending = Pending::None;
                    return Ok(CommandOutput {
                        status: CommandStatus::Error("no previous character find".into()),
                        ..CommandOutput::complete()
                    });
                };
                if command == ',' {
                    find.forward = !find.forward;
                }
                self.pending = Pending::None;
                return self.execute_operator_find(document, pending, find, true);
            }
            if let Key::Char(command @ ('n' | 'N')) = key {
                self.pending = Pending::None;
                return self.execute_operator_repeat_search(document, pending, command == 'N');
            }
        }
        if let Key::Char(command @ ('*' | '#')) = key {
            self.pending = Pending::None;
            return self.execute_operator_word_search(
                document,
                pending,
                command == '*',
                !pending.g_prefix,
            );
        }

        self.pending = Pending::None;
        if pending.g_prefix && matches!(key, Key::Char('n' | 'N')) {
            return self.execute_operator_motion(
                document,
                pending,
                OperatorMotion::SearchMatch(key == Key::Char('n')),
            );
        }
        let has_explicit_count = pending.operator_count_explicit || pending.motion_count.is_some();
        let count = match effective_operator_count(pending) {
            Ok(count) => count,
            Err(error) => return Ok(CommandOutput::count_error(error)),
        };
        if (pending.g_prefix && key == Key::Char('g'))
            || (!pending.g_prefix && has_explicit_count && key == Key::Char('G'))
            || (!pending.g_prefix && has_explicit_count && key == Key::Char('%'))
        {
            let motion = if key == Key::Char('%') {
                OperatorMotion::Percentage
            } else {
                OperatorMotion::FirstLine
            };
            return self.apply_physical_address_operator(
                document,
                pending.operator,
                motion,
                count,
                pending.register,
            );
        }
        let long_case_doubled = pending.g_prefix
            && pending.operator.is_g_prefixed()
            && key == Key::Char(pending.operator.doubled_key());
        if (key == Key::Char(pending.operator.doubled_key()) && !pending.g_prefix)
            || long_case_doubled
        {
            if pending.operator.is_format() && document.format().is_markdown() {
                return self.apply_mode_line_operator(
                    document,
                    pending.operator,
                    line_mode::LineShape::Whole,
                    count,
                    pending.register,
                );
            }
            let lines = document.hard_line_snapshot();
            let range = linewise_range(&lines, self.cursor, count);
            return self.apply_operator_with_repeat(
                document,
                pending.operator,
                MotionExtent {
                    range,
                    kind: MotionKind::Linewise,
                },
                pending.register,
                RepeatTarget::Lines,
                count,
            );
        }

        if pending.g_prefix && matches!(key, Key::Char('j' | 'k' | '0' | '^' | '$' | 'm')) {
            return Ok(layout_required("visual-row operator motion"));
        }

        let motion = if pending.g_prefix {
            match key {
                Key::Char('g') => Some(OperatorMotion::FirstLine),
                Key::Char('e') => Some(OperatorMotion::WordEndBackward(false)),
                Key::Char('E') => Some(OperatorMotion::WordEndBackward(true)),
                Key::Char('_') => Some(OperatorMotion::LastNonBlank),
                Key::Char('o') => Some(OperatorMotion::Byte),
                Key::Char('M') => Some(OperatorMotion::LinePercent(has_explicit_count)),
                _ => None,
            }
        } else if key == Key::Char('G') && has_explicit_count {
            Some(OperatorMotion::FirstLine)
        } else if key == Key::Char('%') && has_explicit_count {
            if !(1..=100).contains(&count) {
                return Ok(invalid_percentage(count));
            }
            Some(OperatorMotion::Percentage)
        } else {
            if matches!(key, Key::Char('h') | Key::Backspace | Key::Left)
                && self.vim_options.has_item(
                    "whichwrap",
                    match key {
                        Key::Char('h') => "h",
                        Key::Backspace => "b",
                        _ => "<",
                    },
                )
            {
                Some(OperatorMotion::WrappingLeft)
            } else if key == Key::Home && self.home_reaches_hard_line_start(document) {
                Some(OperatorMotion::LineStart)
            } else {
                operator_motion_for_key(key)
            }
        };
        let Some(motion) = motion else {
            return Ok(CommandOutput::unsupported("operator motion"));
        };
        let Some(extent) = self.resolve_operator_extent(document, pending.operator, motion, count)
        else {
            return Ok(CommandOutput::complete());
        };
        self.apply_operator_motion_with_jump(
            document,
            pending.operator,
            extent,
            pending.register,
            motion,
            count,
        )
    }

    pub(super) fn resolve_operator_extent(
        &self,
        document: &Document,
        operator: Operator,
        motion: OperatorMotion,
        count: usize,
    ) -> Option<MotionExtent> {
        if operator == Operator::Change {
            if let OperatorMotion::WordForward(big) = motion {
                let lines = document.hard_line_snapshot();
                if lines
                    .grapheme_range_at(self.cursor)
                    .and_then(|range| document.projection().text_tree().slice(range).ok())
                    .is_some_and(|text| !text.chars().all(char::is_whitespace))
                {
                    let end = word_snapshot::end_with_keywords(
                        &lines,
                        self.cursor,
                        big,
                        count,
                        true,
                        self.vim_options.keywords(),
                    );
                    return Some(MotionExtent {
                        range: self.cursor..lines.next_grapheme_boundary(end).unwrap_or(end),
                        kind: MotionKind::Characterwise,
                    });
                }
            }
        }
        self.resolve_operator_motion(document, motion, count)
    }

    pub(super) fn resolve_operator_motion(
        &self,
        document: &Document,
        motion: OperatorMotion,
        count: usize,
    ) -> Option<MotionExtent> {
        let lines = document.hard_line_snapshot();
        let origin = self.cursor.min(lines.text_length());
        let local_destination = match motion {
            OperatorMotion::WrappingLeft => Some(lines.move_graphemes(origin, 0, count)),
            OperatorMotion::Left => Some(move_horizontal(
                &lines,
                origin,
                directional_count(count, false),
            )),
            OperatorMotion::Right => {
                Some(lines.move_graphemes(origin, line_end(&lines, origin), count))
            }
            OperatorMotion::LineStart => Some(line_start(&lines, origin)),
            _ => None,
        };
        if let Some(destination) = local_destination {
            return Some(MotionExtent {
                range: origin.min(destination)..origin.max(destination),
                kind: MotionKind::Characterwise,
            });
        }
        match motion {
            OperatorMotion::Byte => {
                let destination = byte_offset_target(document, count);
                return Some(MotionExtent {
                    range: origin.min(destination)..origin.max(destination),
                    kind: MotionKind::Characterwise,
                });
            }
            OperatorMotion::LinePercent(explicit) => {
                let destination =
                    self.line_percent_target(document, origin, explicit.then_some(count));
                return Some(MotionExtent {
                    range: origin.min(destination)..origin.max(destination),
                    kind: MotionKind::Characterwise,
                });
            }
            OperatorMotion::SearchMatch(forward) => {
                let range = self
                    .current_search_range(document, self.cursor, forward, count)
                    .ok()??;
                let end = if range.is_empty() {
                    lines
                        .next_grapheme_boundary(range.start)
                        .unwrap_or(range.end)
                } else {
                    range.end
                };
                return Some(MotionExtent {
                    range: range.start..end,
                    kind: MotionKind::Characterwise,
                });
            }
            OperatorMotion::Bracket(motion) => {
                let target = self.bracket_destination(document, motion, count, true)?;
                return Some(if target.inclusive {
                    let end = origin.max(target.offset);
                    MotionExtent {
                        range: origin.min(target.offset)
                            ..lines.next_grapheme_boundary(end).unwrap_or(end),
                        kind: MotionKind::Characterwise,
                    }
                } else {
                    exclusive_motion_extent_snapshot(document, &lines, origin, target.offset)
                });
            }
            _ => {}
        }
        if matches!(
            motion,
            OperatorMotion::Sentence(_) | OperatorMotion::MatchPair
        ) {
            let destination = match motion {
                OperatorMotion::Sentence(forward) => move_sentence(&lines, origin, forward, count),
                OperatorMotion::MatchPair => matching_pair(&lines, origin, self.match_rules())?,
                _ => unreachable!(),
            };
            let end = origin.max(destination);
            return Some(MotionExtent {
                range: origin.min(destination)..if motion == OperatorMotion::MatchPair {
                    lines.next_grapheme_boundary(end).unwrap_or(end)
                } else {
                    end
                },
                kind: MotionKind::Characterwise,
            });
        }
        let word_target = match motion {
            OperatorMotion::WordForward(big) => Some((
                word_snapshot::forward_with_keywords(
                    &lines,
                    origin,
                    big,
                    count,
                    self.vim_options.keywords(),
                ),
                false,
            )),
            OperatorMotion::WordBackward(big) => Some((
                word_snapshot::backward_with_keywords(
                    &lines,
                    origin,
                    big,
                    count,
                    self.vim_options.keywords(),
                ),
                false,
            )),
            OperatorMotion::WordEndBackward(big) => Some((
                word_snapshot::end_backward_with_keywords(
                    &lines,
                    origin,
                    big,
                    count,
                    self.vim_options.keywords(),
                ),
                true,
            )),
            OperatorMotion::WordEnd(big) => {
                let target = if let Some((_, _, cell)) = document.projection().table_cell_at(origin)
                {
                    // A table cell is the operator's semantic boundary. Copy only
                    // that cell while retaining the existing cell-local rules.
                    let text = lines.slice_utf8(cell.range.clone()).ok()?;
                    cell.range.start + move_word_end(&text, origin - cell.range.start, big, count)
                } else {
                    word_snapshot::end_with_keywords(
                        &lines,
                        origin,
                        big,
                        count,
                        false,
                        self.vim_options.keywords(),
                    )
                };
                Some((target, true))
            }
            _ => None,
        };
        if let Some((destination, inclusive)) = word_target {
            return Some(if inclusive {
                let end = origin.max(destination);
                MotionExtent {
                    range: origin.min(destination)
                        ..lines.next_grapheme_boundary(end).unwrap_or(end),
                    kind: MotionKind::Characterwise,
                }
            } else {
                exclusive_motion_extent_snapshot(document, &lines, origin, destination)
            });
        }
        let characterwise = |destination: usize, inclusive: bool| {
            let (start, mut end) = if destination < origin {
                (destination, origin)
            } else {
                (origin, destination)
            };
            if inclusive {
                end = lines.next_text_grapheme_boundary(end);
            }
            MotionExtent {
                range: start..end,
                kind: MotionKind::Characterwise,
            }
        };
        match motion {
            OperatorMotion::Left
            | OperatorMotion::WrappingLeft
            | OperatorMotion::Right
            | OperatorMotion::LineStart => {
                unreachable!("local operator motions returned before materializing text")
            }
            OperatorMotion::Down | OperatorMotion::Up => {
                let amount = directional_count(count, motion == OperatorMotion::Down);
                let destination = move_vertical(&lines, origin, amount);
                let first = line_start(&lines, origin.min(destination));
                let last = line_start(&lines, origin.max(destination));
                Some(MotionExtent {
                    range: first..line_range(&lines, last).end,
                    kind: MotionKind::Linewise,
                })
            }
            OperatorMotion::FirstNonBlank => {
                Some(characterwise(first_non_blank(&lines, origin), false))
            }
            OperatorMotion::LineEnd => {
                let mut destination = origin;
                for index in 0..count {
                    destination = last_grapheme_on_line(&lines, destination);
                    if index + 1 < count {
                        let Some(next) = next_line_start(&lines, destination) else {
                            break;
                        };
                        destination = next;
                    }
                }
                Some(characterwise(destination, true))
            }
            OperatorMotion::Column => Some(characterwise(
                position_at_column(&lines, line_start(&lines, origin), count.saturating_sub(1)),
                false,
            )),
            OperatorMotion::WordForward(_)
            | OperatorMotion::WordEnd(_)
            | OperatorMotion::WordBackward(_)
            | OperatorMotion::WordEndBackward(_) => {
                unreachable!("snapshot word motions returned before materializing text")
            }
            OperatorMotion::LastNonBlank => {
                let mut target = origin;
                for _ in 1..count {
                    let Some(next) = next_line_start(&lines, target) else {
                        break;
                    };
                    target = next;
                }
                Some(characterwise(last_non_blank(&lines, target), true))
            }
            OperatorMotion::Sentence(_)
            | OperatorMotion::MatchPair
            | OperatorMotion::Byte
            | OperatorMotion::LinePercent(_)
            | OperatorMotion::Bracket(_)
            | OperatorMotion::SearchMatch(_) => {
                unreachable!("snapshot motions returned before materializing text")
            }
            OperatorMotion::Paragraph(forward) => Some(exclusive_motion_extent(
                &lines,
                origin,
                text::move_document_paragraph(document, origin, forward, count),
            )),
            OperatorMotion::Percentage => {
                let target = nth_line_start(&lines, percentage_line(&lines, count)?);
                let first = line_start(&lines, origin.min(target));
                let last = line_start(&lines, origin.max(target));
                Some(MotionExtent {
                    range: first..line_range(&lines, last).end,
                    kind: MotionKind::Linewise,
                })
            }
            OperatorMotion::LastLine => {
                let target = nth_line_start(&lines, line_count(&lines));
                let first = line_start(&lines, origin.min(target));
                let last = line_start(&lines, origin.max(target));
                Some(MotionExtent {
                    range: first..line_range(&lines, last).end,
                    kind: MotionKind::Linewise,
                })
            }
            OperatorMotion::FirstLine => {
                let target = nth_line_start(&lines, count);
                let first = line_start(&lines, origin.min(target));
                let last = line_start(&lines, origin.max(target));
                Some(MotionExtent {
                    range: first..line_range(&lines, last).end,
                    kind: MotionKind::Linewise,
                })
            }
        }
    }

    pub(super) fn execute_operator_mark(
        &mut self,
        document: &mut Document,
        pending: PendingOperator,
        name: char,
        linewise: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let name = marks::canonical_mark(name);
        let Some(marked) = self.mark_offset(name) else {
            return Ok(CommandOutput {
                status: CommandStatus::Error(format!("mark {name} is not set")),
                ..CommandOutput::complete()
            });
        };
        let (extent, destination) = operator_mark_extent(
            &document.hard_line_snapshot(),
            self.cursor,
            marked.min(document.projection().text_tree().byte_len()),
            linewise,
        );
        let count = match effective_operator_count(pending) {
            Ok(count) => count,
            Err(error) => return Ok(CommandOutput::count_error(error)),
        };
        self.apply_operator_target_with_jump(
            document,
            pending.operator,
            extent,
            pending.register,
            OperatorTarget {
                repeat: RepeatTarget::Mark { name, linewise },
                count,
                jump_destination: Some(destination),
            },
        )
    }

    pub(super) fn execute_text_object_operator(
        &mut self,
        document: &mut Document,
        pending: PendingOperator,
        scope: TextObjectScope,
        key: char,
    ) -> Result<CommandOutput, DocumentError> {
        let Some(kind) = TextObjectKind::from_vim_key(key) else {
            return Ok(CommandOutput::unsupported(format!(
                "unknown text object {key}"
            )));
        };
        let count = match effective_operator_count(pending) {
            Ok(count) => count,
            Err(error) => return Ok(CommandOutput::count_error(error)),
        };
        let range = match resolve_document_text_object(
            document,
            self.cursor,
            TextObject { scope, kind },
            count,
            self.vim_options.keywords(),
            self.match_rules(),
        ) {
            Ok(range) => range,
            Err(error) => {
                return Ok(CommandOutput {
                    status: CommandStatus::Error(format!(
                        "text object could not be resolved: {error:?}"
                    )),
                    ..CommandOutput::complete()
                })
            }
        };
        self.apply_operator_with_repeat(
            document,
            pending.operator,
            text_object_extent(document, TextObject { scope, kind }, range),
            pending.register,
            RepeatTarget::TextObject(TextObject { scope, kind }),
            count,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OperatorMotion {
    Left,
    WrappingLeft,
    Right,
    Down,
    Up,
    LineStart,
    FirstNonBlank,
    LineEnd,
    Column,
    WordForward(bool),
    WordEnd(bool),
    WordBackward(bool),
    WordEndBackward(bool),
    LastNonBlank,
    Sentence(bool),
    Paragraph(bool),
    MatchPair,
    Percentage,
    LastLine,
    FirstLine,
    /// `go`: the [count] byte of the source artifact.
    Byte,
    /// `gM`: a percentage of the line's text width, half without a count.
    LinePercent(bool),
    Bracket(BracketMotion),
    /// `gn`/`gN`: the next or previous match of the last search pattern.
    SearchMatch(bool),
}

fn operator_motion_for_key(key: Key) -> Option<OperatorMotion> {
    match key {
        Key::Char('h') | Key::Left | Key::Backspace => Some(OperatorMotion::Left),
        Key::Char('l') | Key::Right | Key::Char(' ') => Some(OperatorMotion::Right),
        Key::Char('j') | Key::Down | Key::Enter => Some(OperatorMotion::Down),
        Key::Char('+') => Some(OperatorMotion::Down),
        Key::Char('k') | Key::Up => Some(OperatorMotion::Up),
        Key::Char('-') => Some(OperatorMotion::Up),
        Key::Char('0') => Some(OperatorMotion::LineStart),
        Key::Char('^') | Key::Home => Some(OperatorMotion::FirstNonBlank),
        Key::Char('$') | Key::End => Some(OperatorMotion::LineEnd),
        Key::Char('|') => Some(OperatorMotion::Column),
        Key::Char('w') => Some(OperatorMotion::WordForward(false)),
        Key::Char('W') => Some(OperatorMotion::WordForward(true)),
        Key::Char('e') => Some(OperatorMotion::WordEnd(false)),
        Key::Char('E') => Some(OperatorMotion::WordEnd(true)),
        Key::Char('b') => Some(OperatorMotion::WordBackward(false)),
        Key::Char('B') => Some(OperatorMotion::WordBackward(true)),
        Key::Char('(') => Some(OperatorMotion::Sentence(false)),
        Key::Char(')') => Some(OperatorMotion::Sentence(true)),
        Key::Char('{') => Some(OperatorMotion::Paragraph(false)),
        Key::Char('}') => Some(OperatorMotion::Paragraph(true)),
        Key::Char('%') => Some(OperatorMotion::MatchPair),
        Key::Char('G') => Some(OperatorMotion::LastLine),
        _ => None,
    }
}

/// `/` or `?` starting an operator search; `g??` is instead the doubled Rot13 operator.
pub(super) fn operator_search_command(key: Key, operator: Operator) -> Option<char> {
    match key {
        Key::Char(command @ ('/' | '?')) if command != operator.doubled_key() => Some(command),
        _ => None,
    }
}

pub(super) fn effective_operator_count(pending: PendingOperator) -> Result<usize, CountError> {
    pending
        .operator_count
        .checked_mul(pending.motion_count.unwrap_or(1))
        .map(|count| count.max(1))
        .ok_or(CountError::Overflow)
}

pub(super) fn operator_mark_extent(
    lines: &HardLineSnapshot,
    origin: usize,
    marked: usize,
    linewise: bool,
) -> (MotionExtent, usize) {
    let destination = if linewise {
        first_non_blank(lines, marked)
    } else {
        normalize_normal_cursor(lines, marked)
    };
    if linewise {
        let first = line_start(lines, origin.min(destination));
        let last = line_start(lines, origin.max(destination));
        (
            MotionExtent {
                range: first..line_range(lines, last).end,
                kind: MotionKind::Linewise,
            },
            destination,
        )
    } else {
        (
            exclusive_motion_extent(lines, origin, destination),
            destination,
        )
    }
}

/// Resolve Vim's exclusive motion rules into one half-open operator extent.
/// A forward motion to column zero excludes the newline immediately before
/// the destination unless the start-of-line exception promotes it to a
/// linewise motion. Backward exclusive motions use the ordinary ordered span.
fn exclusive_motion_extent(
    lines: &HardLineSnapshot,
    origin: usize,
    destination: usize,
) -> MotionExtent {
    if destination < origin && origin == line_start(lines, origin) {
        if destination <= first_non_blank(lines, destination) {
            return MotionExtent {
                range: line_start(lines, destination)..origin,
                kind: MotionKind::Linewise,
            };
        }
        return MotionExtent {
            range: destination
                ..lines
                    .previous_text_grapheme_boundary(origin)
                    .unwrap_or(origin),
            kind: MotionKind::Characterwise,
        };
    }
    if destination > origin && destination == line_start(lines, destination) {
        if origin <= first_non_blank(lines, origin) {
            return MotionExtent {
                range: line_start(lines, origin)..destination,
                kind: MotionKind::Linewise,
            };
        }
        return MotionExtent {
            range: origin
                ..lines
                    .previous_text_grapheme_boundary(destination)
                    .unwrap_or(destination),
            kind: MotionKind::Characterwise,
        };
    }
    MotionExtent {
        range: origin.min(destination)..origin.max(destination),
        kind: MotionKind::Characterwise,
    }
}

fn exclusive_motion_extent_snapshot(
    document: &Document,
    lines: &HardLineSnapshot,
    origin: usize,
    destination: usize,
) -> MotionExtent {
    if destination < origin && origin == line_start(lines, origin) {
        if destination <= first_nonblank_document(document, lines, destination) {
            return MotionExtent {
                range: line_start(lines, destination)..origin,
                kind: MotionKind::Linewise,
            };
        }
        return MotionExtent {
            range: destination..lines.previous_grapheme_boundary(origin).unwrap_or(origin),
            kind: MotionKind::Characterwise,
        };
    }
    if destination > origin && destination == line_start(lines, destination) {
        if origin <= first_nonblank_document(document, lines, origin) {
            return MotionExtent {
                range: line_start(lines, origin)..destination,
                kind: MotionKind::Linewise,
            };
        }
        return MotionExtent {
            range: origin
                ..lines
                    .previous_grapheme_boundary(destination)
                    .unwrap_or(destination),
            kind: MotionKind::Characterwise,
        };
    }
    MotionExtent {
        range: origin.min(destination)..origin.max(destination),
        kind: MotionKind::Characterwise,
    }
}

pub(super) fn exclusive_search_extent(
    document: &Document,
    origin: usize,
    destination: usize,
) -> MotionExtent {
    let lines = document.hard_line_snapshot();
    if destination > origin && destination == line_start(&lines, destination) {
        if origin <= first_nonblank_document(document, &lines, origin) {
            return MotionExtent {
                range: line_start(&lines, origin)..destination,
                kind: MotionKind::Linewise,
            };
        }
        return MotionExtent {
            range: origin
                ..lines
                    .previous_grapheme_boundary(destination)
                    .unwrap_or(destination),
            kind: MotionKind::Characterwise,
        };
    }
    MotionExtent {
        range: origin.min(destination)..origin.max(destination),
        kind: MotionKind::Characterwise,
    }
}
