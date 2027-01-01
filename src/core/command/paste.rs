//! Put structured register contents at a cursor or over a linear selection.
use super::repetition::TextRepetitionError;
use super::*;

impl CommandInterpreter {
    pub(super) fn visual_paste(
        &mut self,
        document: &mut Document,
        preserve_unnamed: bool,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        self.visual_paste_impl(document, preserve_unnamed, count, false)
    }

    pub(super) fn visual_paste_impl(
        &mut self,
        document: &mut Document,
        preserve_unnamed: bool,
        count: usize,
        native: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let remembered = self.visual_anchor.map(|anchor| VisualMemory {
            exclusive: self.selection_exclusive,
            mode: self.mode,
            anchor,
            active: self.cursor,
            to_line_end: self.visual_to_line_end,
            block: None,
        });
        let shape = self.visual_repeat_shape(document);
        let extent = self.visual_extent(document);
        let lines = document.hard_line_snapshot();
        let register_name = self.requested_register.take().unwrap_or('"');
        let register = match self.require_register_value(document, register_name) {
            Ok(register) => register,
            Err(output) => return Ok(output),
        };
        if let Some(output) = self.paste_table_matrix(document, &register, count)? {
            return Ok(output);
        }
        if !native
            && matches!(register_name, '*' | '+')
            && count == 1
            && self.puts_clipboard_markdown(document, &register)
        {
            // `P` keeps every register; `p` deletes into the unnamed one.
            let put = clipboard::MarkdownPut {
                selected: true,
                editing: false,
                after: false,
                replaced: (!preserve_unnamed).then_some(None),
                pointer_affinity: None,
            };
            if let Some(output) = self.paste_platform_markdown(document, &register, put)? {
                return Ok(output);
            }
        }
        let register = match checked_register_repetition(&register, count) {
            Ok(register) => register,
            Err(error) => return Ok(error.into_command_output()),
        };
        let replaced = register_value(document, &lines, &extent, None);
        let deletion_class = ordinary_deletion_class(&lines, &extent);
        let selection_was_linewise = extent.kind == MotionKind::Linewise;
        let register_is_linewise = register.kind == RegisterKind::Linewise;
        let selection_kept_following_line = selection_was_linewise
            && lines
                .capture(extent.range.clone())
                .expect("a resolved Visual extent is a valid payload range")
                .break_offsets()
                .last()
                .is_some_and(|offset| *offset + 1 == extent.range.len());
        if native
            && (register.clipboard_fragment().is_some()
                || !selection_was_linewise && register_is_linewise)
        {
            return self.paste_platform_lines_over_selection(
                document,
                &register,
                selection_kept_following_line,
            );
        }
        let native_kept_empty_line =
            native && selection_was_linewise && selection_kept_following_line;
        let (mut fragment, cursor_policy) = match (selection_was_linewise, register_is_linewise) {
            (true, _) if native => (
                StructuredFragment::from_register(&register),
                VisualPasteCursor::Start,
            ),
            (false, true) => (
                linewise_fragment_for_character_selection(&register),
                VisualPasteCursor::FirstNonBlank { relative: 1 },
            ),
            (true, _) => (
                fragment_for_linewise_selection(&register, selection_kept_following_line),
                VisualPasteCursor::FirstNonBlank { relative: 0 },
            ),
            (false, false) => (
                StructuredFragment::from_register(&register),
                if register.hard_break_offsets().is_empty() && !register.text.is_empty() {
                    VisualPasteCursor::LastInsertedGrapheme
                } else {
                    VisualPasteCursor::Start
                },
            ),
        };
        // The native helper changes selected lines to one empty line before
        // putting above it. Retain that line even when another line follows.
        if native && selection_was_linewise && selection_kept_following_line {
            fragment.hard_break_offsets.push(fragment.text.len());
            fragment.text.push('\n');
        }
        let value = if fragment.text == register.text
            && fragment.hard_break_offsets == register.hard_break_offsets()
        {
            register
        } else {
            RegisterValue::try_new(
                fragment.text,
                RegisterKind::Characterwise,
                fragment.hard_break_offsets,
            )
            .expect("Visual put constructs valid semantic-break offsets")
        };
        let register = self.assist_input_payload(
            document,
            extent.range.clone(),
            BoundaryAffinity::Downstream,
            &value,
        )?;
        let fragment = StructuredFragment::from_register(&register);
        let inserted_payload = FormattedTextPayload::new(
            &lines,
            fragment.text.clone(),
            fragment.hard_break_offsets.clone(),
        )
        .expect("Visual put carries validated semantic-break offsets");
        let edit = FormattedPayloadEdit::new(extent.range.clone(), inserted_payload);
        document.validate_typing_payload(&edit)?;
        let inserted_len = edit.payload().text().len();
        let before_revision = document.revision();
        let private = register
            .clipboard_fragment()
            .map(|payload| {
                document.prepare_clipboard_fragment(extent.range.clone(), payload, &fragment.text)
            })
            .transpose()
            .map_err(command_document_error)?
            .flatten();
        let prepared = match private {
            Some(prepared) => prepared,
            None => document
                .prepare_formatted_payload_request(FormattedPayloadEditRequest::new(
                    document.id(),
                    document.revision(),
                    vec![edit.clone()],
                ))
                .map_err(command_document_error)?,
        };
        let mapped_start = prepared_cursor(
            document,
            &prepared,
            extent.range.start,
            Association::BeforeInsertion,
        )?;
        let native_insertion_end = if native {
            Some(prepared_payload_caret(document, &prepared, &edit)?)
        } else {
            None
        };
        document
            .commit_model_transaction(prepared)
            .map_err(command_document_error)?;
        self.last_visual = remembered.map(|remembered| {
            Self::visual_memory_for_result_range(
                document,
                remembered,
                mapped_start..mapped_start.saturating_add(inserted_len),
            )
        });
        self.update_visual_marks();
        if native {
            self.delete_register(Some('-'), replaced, deletion_class);
        } else if !preserve_unnamed {
            self.delete_register(None, replaced, deletion_class);
        }
        let new_lines = document.hard_line_snapshot();
        let cursor_target = if native {
            let end = native_insertion_end.expect("native paste prepared its caret");
            if native_kept_empty_line {
                new_lines
                    .previous_grapheme_boundary(end)
                    .unwrap_or(mapped_start)
            } else {
                end
            }
        } else {
            match cursor_policy {
                VisualPasteCursor::Start => mapped_start,
                VisualPasteCursor::FirstNonBlank { relative } => first_nonblank_document(
                    document,
                    &new_lines,
                    mapped_start
                        .saturating_add(relative)
                        .min(document.projection().text_tree().byte_len()),
                ),
                VisualPasteCursor::LastInsertedGrapheme => new_lines
                    .previous_text_grapheme_boundary(mapped_start.saturating_add(inserted_len))
                    .unwrap_or(mapped_start),
            }
        };
        self.cursor = normalize_normal_cursor_document(document, &new_lines, cursor_target);
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.leave_visual();
        let changed = document.revision() != before_revision;
        if changed && !self.replaying {
            // Vim implements Visual put as a put followed by deletion of the
            // selected area. Dot repeats that final, selection-shaped delete.
            // `P` uses the black-hole register so the unnamed register remains
            // intact; `p` performs an ordinary deletion.
            self.last_repeat = Some(RepeatAction::VisualOperator {
                command: VisualOperatorRepeat {
                    operator: if native {
                        Operator::Change
                    } else {
                        Operator::Delete
                    },
                    shape,
                    application_count: 1,
                    register: if native {
                        Some('-')
                    } else {
                        preserve_unnamed.then_some('_')
                    },
                },
                edits: None,
            });
        }
        Ok(CommandOutput {
            document_changed: changed,
            cursor_moved: true,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn paste(
        &mut self,
        document: &mut Document,
        before: bool,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        self.paste_impl(document, before, count, false)
    }

    pub(super) fn paste_impl(
        &mut self,
        document: &mut Document,
        before: bool,
        count: usize,
        follow: bool,
    ) -> Result<CommandOutput, DocumentError> {
        self.paste_impl_with_placement(document, before, count, follow, None)
    }

    pub(super) fn paste_impl_with_placement(
        &mut self,
        document: &mut Document,
        before: bool,
        count: usize,
        follow: bool,
        pointer_affinity: Option<BoundaryAffinity>,
    ) -> Result<CommandOutput, DocumentError> {
        let name = self.requested_register.take().unwrap_or('"');
        let value = match self.require_register_value(document, name) {
            Ok(value) => value,
            Err(output) => return Ok(output),
        };
        if let Some(output) = self.paste_table_matrix(document, &value, count)? {
            return Ok(output);
        }
        if value.text.is_empty() {
            return Ok(CommandOutput::complete());
        }
        // Clipboard text puts exactly as Native Paste interprets it, at the
        // put command's own position.
        if matches!(name, '*' | '+')
            && count == 1
            && self.mode == Mode::Normal
            && self.puts_clipboard_markdown(document, &value)
        {
            let put = clipboard::MarkdownPut {
                selected: false,
                editing: false,
                after: !before,
                replaced: None,
                pointer_affinity,
            };
            if let Some(output) = self.paste_platform_markdown(document, &value, put)? {
                if !self.replaying {
                    self.last_repeat = Some(RepeatAction::Paste {
                        before,
                        follow,
                        count,
                        register: name,
                    });
                }
                return Ok(output);
            }
        }
        if pointer_affinity.is_none()
            && self.line_mode == LineMode::PhysicalSource
            && value.kind == RegisterKind::Linewise
        {
            return self.paste_physical_lines(document, before, count, follow, name, value);
        }
        let lines = document.hard_line_snapshot();
        let mut repeated = match checked_register_repetition(&value, count) {
            Ok(repeated) => repeated,
            Err(error) => return Ok(error.into_command_output()),
        };
        if pointer_affinity.is_none()
            && value.kind == RegisterKind::Linewise
            && self.mode == Mode::Normal
        {
            let rich = value
                .clipboard_fragment()
                .map(|fragment| {
                    document.prepare_rich_linewise_put(self.cursor, before, fragment, count)
                })
                .transpose()
                .map_err(command_document_error)?
                .flatten();
            // Without rich source (or inside code), Markdown still places each
            // copy on a line opened like `o`/`O`, so every container keeps the
            // new lines that the caret's line owns.
            let put = match rich {
                Some(put) => Some(put),
                None => match register_lines(&value) {
                    Some(copy) if document.format().is_markdown() => {
                        let origin = line_end(&document.hard_line_snapshot(), self.cursor);
                        let copy = self.assist_input_payload(
                            document,
                            origin..origin,
                            BoundaryAffinity::Upstream,
                            &copy,
                        )?;
                        document
                            .prepare_plain_linewise_put(
                                self.cursor,
                                before,
                                &copy.text,
                                copy.hard_break_offsets(),
                                count,
                            )
                            .map_err(command_document_error)?
                    }
                    _ => None,
                },
            };
            if let Some((prepared, start, end)) = put {
                document
                    .commit_model_transaction(prepared)
                    .map_err(command_document_error)?;
                self.cursor = if follow {
                    normalize_normal_cursor_document(document, &document.hard_line_snapshot(), end)
                } else {
                    first_nonblank_document(document, &document.hard_line_snapshot(), start)
                };
                if !self.replaying {
                    self.last_repeat = Some(RepeatAction::Paste {
                        before,
                        follow,
                        count,
                        register: name,
                    });
                }
                return Ok(CommandOutput {
                    document_changed: true,
                    cursor_moved: true,
                    ..CommandOutput::complete()
                });
            }
        }
        let mut content_start_offset = 0;
        let position = match value.kind {
            RegisterKind::Characterwise if before || self.cursor >= lines.text_length() => {
                self.cursor
            }
            RegisterKind::Characterwise => {
                // Preserve put's flat UAX #29 placement, including a literal CR
                // immediately before a marked LF.
                let start = lines.floor_text_grapheme_boundary(self.cursor);
                let end = lines.next_text_grapheme_boundary(start);
                if is_hard_line_separator(&lines, &(start..end)) {
                    self.cursor
                } else {
                    end
                }
            }
            RegisterKind::Linewise if pointer_affinity.is_some() => self.cursor,
            RegisterKind::Linewise if before => line_start(&lines, self.cursor),
            RegisterKind::Linewise => {
                let at = line_range(&lines, self.cursor).end;
                if at == document.projection().text_tree().byte_len()
                    && line_end(&lines, self.cursor) == at
                {
                    repeated = match linewise_register_at_eof(repeated, count) {
                        Ok(repeated) => repeated,
                        Err(error) => return Ok(error.into_command_output()),
                    };
                    content_start_offset = 1;
                }
                at
            }
            RegisterKind::Blockwise => {
                return Ok(CommandOutput::unsupported(
                    "Normal-mode blockwise paste requires display-space placement",
                ));
            }
        };
        if matches!(self.mode, Mode::Insert | Mode::Replace) {
            // gVim resumes the exact insertion boundary. Use ordinary typing
            // context (including affinity and pending rich choices), even in
            // Replace mode: native Paste inserts rather than overwrites.
            self.cursor = position;
            let output = self.insert_register_payload(document, &repeated)?;
            if !self.replaying {
                self.last_repeat = Some(RepeatAction::Paste {
                    before,
                    follow,
                    count,
                    register: name,
                });
            }
            return Ok(output);
        }
        repeated = self.assist_input_payload(
            document,
            position..position,
            pointer_affinity.unwrap_or(BoundaryAffinity::Downstream),
            &repeated,
        )?;
        let payload = FormattedTextPayload::new(
            &lines,
            repeated.text.clone(),
            repeated.hard_break_offsets().to_vec(),
        )
        .expect("register values carry validated semantic-break offsets");
        let edit = FormattedPayloadEdit::new(position..position, payload);
        let edit = match pointer_affinity {
            Some(affinity) => edit.with_boundary_affinity(affinity),
            None => edit,
        };
        document.validate_typing_payload(&edit)?;
        let insertion_end = if let Some(prepared) = repeated
            .clipboard_fragment()
            .map(|fragment| {
                document.prepare_clipboard_fragment(position..position, fragment, &repeated.text)
            })
            .transpose()
            .map_err(command_document_error)?
            .flatten()
        {
            let cursor = prepared_payload_caret(document, &prepared, &edit)?;
            document
                .commit_model_transaction(prepared)
                .map_err(command_document_error)?;
            cursor
        } else {
            commit_typing_payload(document, edit)?
        };
        let target = if follow {
            insertion_end
        } else {
            match value.kind {
                RegisterKind::Characterwise => document
                    .hard_line_snapshot()
                    .previous_grapheme_boundary(insertion_end)
                    .unwrap_or(position),
                RegisterKind::Linewise => {
                    let lines = document.hard_line_snapshot();
                    let line = lines
                        .line_at_offset(position)
                        .map_err(|_| DocumentError::AmbiguousProjection)?;
                    // Source projection can absorb the prefixed separator into
                    // an existing blank boundary. Advance only over a retained
                    // break, never one byte into the first inserted grapheme.
                    let start = if content_start_offset != 0 && line.content_range().end == position
                    {
                        line.linewise_range().end
                    } else {
                        position
                    };
                    first_nonblank_document(document, &lines, start)
                }
                RegisterKind::Blockwise => unreachable!("blockwise paste returned above"),
            }
        };
        self.cursor = if matches!(self.mode, Mode::Insert | Mode::Replace) {
            target
        } else {
            normalize_normal_cursor_document(document, &document.hard_line_snapshot(), target)
        };
        if !self.replaying {
            self.last_repeat = Some(RepeatAction::Paste {
                before,
                follow,
                count,
                register: name,
            });
        }
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn paste_after_and_follow(
        &mut self,
        document: &mut Document,
        before: bool,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        self.paste_impl(document, before, count, true)
    }
}

#[derive(Clone, Debug)]
pub(super) struct StructuredFragment {
    pub(super) text: String,
    pub(super) hard_break_offsets: Vec<usize>,
}

impl StructuredFragment {
    pub(super) fn literal(text: String) -> Self {
        Self {
            text,
            hard_break_offsets: Vec::new(),
        }
    }

    pub(super) fn from_register(value: &RegisterValue) -> Self {
        Self {
            text: value.text.clone(),
            hard_break_offsets: value.hard_break_offsets().to_vec(),
        }
    }

    pub(super) fn append(&mut self, other: Self) {
        let base = self.text.len();
        self.text.push_str(&other.text);
        self.hard_break_offsets.extend(
            other
                .hard_break_offsets
                .into_iter()
                .map(|offset| base + offset),
        );
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VisualPasteCursor {
    Start,
    FirstNonBlank { relative: usize },
    LastInsertedGrapheme,
}

fn fragment_ends_in_hard_break(fragment: &StructuredFragment) -> bool {
    fragment
        .text
        .len()
        .checked_sub(1)
        .is_some_and(|offset| fragment.hard_break_offsets.last() == Some(&offset))
}

fn ensure_fragment_trailing_hard_break(fragment: &mut StructuredFragment, required: bool) {
    let has_trailing = fragment_ends_in_hard_break(fragment);
    match (required, has_trailing) {
        (true, false) => {
            fragment.hard_break_offsets.push(fragment.text.len());
            fragment.text.push('\n');
        }
        (false, true) => {
            fragment.text.pop();
            fragment.hard_break_offsets.pop();
        }
        _ => {}
    }
}

fn linewise_fragment_for_character_selection(register: &RegisterValue) -> StructuredFragment {
    let mut register_fragment = StructuredFragment::from_register(register);
    ensure_fragment_trailing_hard_break(&mut register_fragment, true);
    let mut fragment = StructuredFragment {
        text: String::from("\n"),
        hard_break_offsets: vec![0],
    };
    fragment.append(register_fragment);
    fragment
}

fn fragment_for_linewise_selection(
    register: &RegisterValue,
    retain_trailing_hard_break: bool,
) -> StructuredFragment {
    let mut fragment = StructuredFragment::from_register(register);
    ensure_fragment_trailing_hard_break(&mut fragment, retain_trailing_hard_break);
    fragment
}

#[derive(Clone, Debug)]
pub(super) struct PlannedFormattedEdit {
    pub(super) range: Range<usize>,
    pub(super) fragment: StructuredFragment,
}

impl PlannedFormattedEdit {
    pub(super) fn literal(range: Range<usize>, text: String) -> Self {
        Self {
            range,
            fragment: StructuredFragment::literal(text),
        }
    }

    pub(super) fn from_register(range: Range<usize>, value: &RegisterValue) -> Self {
        Self {
            range,
            fragment: StructuredFragment::from_register(value),
        }
    }
}

pub(super) fn commit_planned_formatted_edits(
    commands: &CommandInterpreter,
    document: &mut Document,
    snapshot: &HardLineSnapshot,
    plans: Vec<PlannedFormattedEdit>,
    target: usize,
    association: Association,
) -> Result<usize, DocumentError> {
    document.validate_hard_line_snapshot(snapshot)?;
    let target_anchor = document
        .text_anchor(
            document.text_point(target)?,
            association,
            BoundaryAffinity::Downstream,
            DeletionRecovery::PreferFollowingThenPreceding,
        )
        .map_err(command_position_document_error)?;
    let mut insertions = BTreeMap::<usize, StructuredFragment>::new();
    let mut normalized = Vec::with_capacity(plans.len());
    for plan in plans {
        if plan.range.is_empty() {
            if plan.fragment.text.is_empty() {
                continue;
            }
            insertions
                .entry(plan.range.start)
                .and_modify(|fragment| fragment.append(plan.fragment.clone()))
                .or_insert(plan.fragment);
        } else {
            normalized.push(plan);
        }
    }
    normalized.extend(
        insertions
            .into_iter()
            .map(|(at, fragment)| PlannedFormattedEdit {
                range: at..at,
                fragment,
            }),
    );
    let edits = normalized
        .into_iter()
        .map(|plan| {
            let value = RegisterValue::try_new(
                plan.fragment.text,
                RegisterKind::Characterwise,
                plan.fragment.hard_break_offsets,
            )
            .expect("command payload plans contain validated break markers");
            let value = commands.assist_input_payload(
                document,
                plan.range.clone(),
                BoundaryAffinity::Downstream,
                &value,
            )?;
            let payload = FormattedTextPayload::new(
                snapshot,
                value.text.clone(),
                value.hard_break_offsets().to_vec(),
            )
            .expect("command payload plans contain validated break markers");
            Ok(FormattedPayloadEdit::new(plan.range, payload))
        })
        .collect::<Result<Vec<_>, DocumentError>>()?;
    let (result, map) =
        document.capture_position_maps(|document| document.apply_formatted_payload_edits(edits));
    result?;
    let mapped = map
        .map_text_anchor(target_anchor)
        .expect("a command-local anchor matches the committed position map");
    Ok(mapped
        .value()
        .expect("the command target uses deletion recovery")
        .offset())
}

/// A linewise value's lines without their final semantic break, or `None`
/// when the value does not end in one (a literal LF is content).
fn register_lines(value: &RegisterValue) -> Option<RegisterValue> {
    let end = value
        .text
        .len()
        .checked_sub(1)
        .filter(|offset| value.is_hard_break(*offset))?;
    let mut breaks = value.hard_break_offsets().to_vec();
    breaks.pop();
    RegisterValue::try_new(value.text[..end].to_owned(), value.kind, breaks).ok()
}

pub(super) fn script_block_row_with_padding(
    input: &RegisterValue,
    row: &str,
    count: usize,
) -> String {
    let width = input
        .explicit_block_width()
        .unwrap_or(0)
        .saturating_mul(count);
    let padding = width.saturating_sub(registers::block_cells(row));
    let mut result = row.to_owned();
    result.extend(std::iter::repeat_n(' ', padding));
    result
}

pub(super) fn linewise_register_at_eof(
    input: RegisterValue,
    count: usize,
) -> Result<RegisterValue, TextRepetitionError> {
    let mut content_end = input.text.len();
    let mut hard_break_offsets = input.hard_break_offsets().to_vec();
    if content_end
        .checked_sub(1)
        .is_some_and(|offset| input.is_hard_break(offset))
    {
        content_end -= 1;
        hard_break_offsets.pop();
    }
    let Some(capacity) = content_end.checked_add(1) else {
        return Err(TextRepetitionError::new(count));
    };
    let mut output = String::new();
    if output.try_reserve_exact(capacity).is_err() {
        return Err(TextRepetitionError::new(count));
    }
    output.push('\n');
    output.push_str(&input.text[..content_end]);
    for offset in &mut hard_break_offsets {
        *offset = offset
            .checked_add(1)
            .ok_or_else(|| TextRepetitionError::new(count))?;
    }
    hard_break_offsets.insert(0, 0);
    Ok(
        RegisterValue::try_new(output, input.kind, hard_break_offsets)
            .expect("prefixing a semantic hard break preserves register validity"),
    )
}
