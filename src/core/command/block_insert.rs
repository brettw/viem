//! Collect deferred block input and apply it across selected rows.
use super::block_operators::visual_block_deletion_class;
use super::insert_session::inserted_input_unit;
use super::repetition::checked_text_repetition;
use super::*;

impl CommandInterpreter {
    pub(super) fn begin_visual_block_insert(
        &mut self,
        document: &Document,
        context: &LayoutCommandContext<'_>,
        kind: VisualBlockInsertKind,
        count: usize,
    ) -> Result<CommandOutput, DocumentError> {
        document.require_modifiable()?;
        let resolved = match self.resolved_visual_block(document, context) {
            Ok(resolved) => resolved,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let repeat_shape = match self.visual_block_repeat_shape(&resolved) {
            Ok(shape) => shape,
            Err(error) => return Ok(visual_block_error(error)),
        };
        let requested_register = self.requested_register.take();
        if kind == VisualBlockInsertKind::Change {
            if let Err(output) = self.require_register_write(requested_register) {
                return Ok(output);
            }
        }
        let replaced = (kind == VisualBlockInsertKind::Change)
            .then(|| block_register_value(document, &resolved, requested_register));
        let mut rows = Vec::with_capacity(resolved.rows.len());
        for row in &resolved.rows {
            let ranges = row
                .ranges
                .iter()
                .filter(|range| !range.is_empty())
                .cloned()
                .collect::<Vec<_>>();
            if matches!(
                kind,
                VisualBlockInsertKind::Insert | VisualBlockInsertKind::Change
            ) && ranges.is_empty()
            {
                // Vim's block I/c semantics leave lines which do not extend
                // into the rectangle unchanged. A always appends at the
                // nearest legal row-end caret instead.
                continue;
            }
            let insertion_offset = match kind {
                VisualBlockInsertKind::Insert => row.visual_left.point.text_offset,
                VisualBlockInsertKind::Append => row.visual_right.point.text_offset,
                // A logical edit cannot persist a display-space side. The
                // first selected logical segment is the unambiguous insertion
                // boundary for the replacement batch.
                VisualBlockInsertKind::Change => ranges[0].start,
            };
            rows.push(VisualBlockInsertRow {
                insertion_offset,
                ranges,
            });
        }
        let cursor_target = rows.first().map_or(self.cursor, |row| row.insertion_offset);
        let count = if kind == VisualBlockInsertKind::Change {
            1
        } else {
            count
        };
        self.visual_block_insert = Some(VisualBlockInsertSession {
            kind,
            document_id: document.id(),
            revision: document.revision(),
            rows,
            payload: String::new(),
            literal_ranges: Vec::new(),
            cancel_collection: false,
            count,
            register: requested_register,
            replaced,
            cursor_target,
            repeat_shape,
        });
        self.mode = Mode::Insert;
        self.cursor = cursor_target;
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_block = None;
        self.active_visual_block = None;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.insert_session = None;
        self.clear_pending();
        Ok(CommandOutput {
            cursor_moved: true,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn handle_visual_block_insert_key(
        &mut self,
        document: &mut Document,
        key: Key,
    ) -> Result<CommandOutput, DocumentError> {
        if matches!(key, Key::Escape | Key::Ctrl('[')) {
            self.register_pending = false;
            return self.finish_visual_block_insert(document);
        }
        if !self.register_pending && matches!(key, Key::Ctrl('e' | 'E' | 'y' | 'Y')) {
            return self.copy_adjacent_character(document, matches!(key, Key::Ctrl('e' | 'E')));
        }
        if self.register_pending {
            self.register_pending = false;
            let Key::Char(name) = key else {
                return Ok(CommandOutput::unsupported("Ctrl-R expects a register"));
            };
            if name == '=' && self.expression_input.is_none() {
                return Ok(self.begin_expression_register(None));
            }
            if !is_valid_register(name) {
                return Ok(CommandOutput::unsupported("invalid register"));
            }
            let value = match self.require_register_value(document, name) {
                Ok(value) => value,
                Err(output) => return Ok(output),
            };
            if value.text.contains('\n') {
                return Ok(CommandOutput::unsupported(
                    "Visual Block insertion cannot collect a multiline register",
                ));
            }
            return Ok(self.collect_visual_block_payload(&value.text));
        }

        match key {
            Key::Char(character) => Ok(self.collect_visual_block_payload(&character.to_string())),
            Key::Tab => Ok(self.collect_visual_block_payload("\t")),
            Key::Backspace => {
                let session = self
                    .visual_block_insert
                    .as_mut()
                    .expect("deferred block insert checked above");
                if let Some((start, _)) = session.payload.grapheme_indices(true).next_back() {
                    session.truncate_payload(start);
                }
                Ok(CommandOutput::complete())
            }
            Key::Ctrl('w' | 'W') => {
                let session = self
                    .visual_block_insert
                    .as_mut()
                    .expect("deferred block insert checked above");
                match ctrl_w_delete_range_with_keywords(
                    &session.payload,
                    0..session.payload.len(),
                    session.payload.len(),
                    self.vim_options.keywords(),
                ) {
                    Ok(range) => session.truncate_payload(range.start),
                    Err(error) => {
                        return Ok(CommandOutput {
                            status: CommandStatus::Error(format!(
                                "Visual Block Ctrl-W motion failed: {error:?}"
                            )),
                            ..CommandOutput::complete()
                        });
                    }
                }
                Ok(CommandOutput::complete())
            }
            Key::Ctrl('u' | 'U') => {
                self.visual_block_insert
                    .as_mut()
                    .expect("deferred block insert checked above")
                    .truncate_payload(0);
                Ok(CommandOutput::complete())
            }
            Key::Ctrl('r' | 'R') => {
                self.register_pending = true;
                Ok(CommandOutput::pending())
            }
            Key::Enter | Key::ShiftEnter | Key::AltEnter => Ok(CommandOutput::unsupported(
                "Visual Block insertion cannot contain a hard line break",
            )),
            Key::DocumentStart
            | Key::DocumentEnd
            | Key::BackTab
            | Key::ParagraphStart
            | Key::ParagraphEnd
            | Key::NextParagraph
            | Key::Delete
            | Key::Left
            | Key::Right
            | Key::WordLeft
            | Key::WordRight
            | Key::Up
            | Key::Down
            | Key::Home
            | Key::End
            | Key::PageUp
            | Key::PageDown
            | Key::Ctrl(_)
            | Key::ModifiedNavigation { .. }
            | Key::Function { .. } => Ok(CommandOutput::unsupported(
                "cursor motion is unavailable while a deferred Visual Block insertion is collected",
            )),
            Key::Escape => unreachable!("handled above"),
            Key::NativeAction(_)
            | Key::Keypad { .. }
            | Key::SelectAll
            | Key::CopySelection
            | Key::PasteClipboard
            | Key::PasteClipboardMatchingStyle => self.handle_key(document, key),
        }
    }

    pub(super) fn collect_visual_block_payload(&mut self, input: &str) -> CommandOutput {
        if input.contains('\n') {
            return CommandOutput::unsupported(
                "Visual Block insertion cannot contain a hard line break",
            );
        }
        self.visual_block_insert
            .as_mut()
            .expect("payload collection requires a deferred block insert")
            .payload
            .push_str(input);
        CommandOutput::complete()
    }

    pub(super) fn finish_visual_block_insert(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandOutput, DocumentError> {
        let session = self
            .visual_block_insert
            .take()
            .expect("deferred block insert checked by caller");
        if session.document_id != document.id() {
            self.visual_block_insert = Some(session);
            return Err(DocumentError::WrongDocument);
        }
        if session.revision != document.revision() {
            let actual = session.revision;
            self.visual_block_insert = Some(session);
            return Err(DocumentError::WrongSnapshot {
                expected: document.revision(),
                actual,
            });
        }

        let payload = match checked_text_repetition(&session.payload, session.count) {
            Ok(payload) => payload,
            Err(error) => {
                self.visual_block_insert = Some(session);
                return Ok(error.into_command_output());
            }
        };
        let edits = match session.kind {
            VisualBlockInsertKind::Insert | VisualBlockInsertKind::Append => {
                merge_same_boundary_insertions(
                    session
                        .rows
                        .iter()
                        .map(|row| {
                            TextEdit::new(
                                row.insertion_offset..row.insertion_offset,
                                payload.clone(),
                            )
                        })
                        .collect(),
                )
            }
            VisualBlockInsertKind::Change => {
                if session.cancel_collection {
                    session
                        .rows
                        .iter()
                        .enumerate()
                        .flat_map(|(index, row)| {
                            block_session_replacement_edits(
                                std::slice::from_ref(row),
                                if index == 0 { &payload } else { "" },
                            )
                        })
                        .collect()
                } else {
                    block_session_replacement_edits(&session.rows, &payload)
                }
            }
        };
        let edits = edits
            .into_iter()
            .map(|edit| {
                let value = RegisterValue::try_new(
                    edit.replacement,
                    RegisterKind::Characterwise,
                    Vec::new(),
                )
                .expect("deferred block input is literal text");
                let literal_ranges = session.repeated_literal_ranges(value.text.len());
                let value = self.assist_input_payload_with_literals(
                    document,
                    edit.range.clone(),
                    BoundaryAffinity::Downstream,
                    &value,
                    &literal_ranges,
                )?;
                Ok(TextEdit::new(edit.range, value.text))
            })
            .collect::<Result<Vec<_>, DocumentError>>()?;
        let inserted = edits
            .iter()
            .find(|edit| !edit.replacement.is_empty())
            .map(|edit| {
                inserted_input_unit(
                    &RegisterValue::try_new(
                        &edit.replacement,
                        RegisterKind::Characterwise,
                        Vec::new(),
                    )
                    .expect("deferred input contains only literal content"),
                    &session.payload,
                )
            });
        let before = document.revision();
        // Deferred collection commits once, here, regardless of row count.
        // A quoted return in Mac fileformat is LF content, not a hard break.
        let lines = document.hard_line_snapshot();
        document.apply_formatted_payload_edits(
            edits
                .into_iter()
                .map(|edit| {
                    let payload = FormattedTextPayload::new(&lines, edit.replacement, Vec::new())
                        .expect("deferred input contains only literal content");
                    FormattedPayloadEdit::new(edit.range, payload)
                })
                .collect(),
        )?;
        let changed = document.revision() != before;
        if session.kind == VisualBlockInsertKind::Change {
            if let Some(replaced) = session.replaced {
                self.delete_register(
                    session.register,
                    replaced,
                    visual_block_deletion_class(session.rows.len()),
                );
            }
        }
        self.mode = Mode::Normal;
        self.insert_session = None;
        self.cursor = normalize_normal_cursor_document(
            document,
            &document.hard_line_snapshot(),
            session
                .cursor_target
                .min(document.projection().text_tree().byte_len()),
        );
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        if !self.replaying {
            self.last_repeat = if session.kind != VisualBlockInsertKind::Change && !changed {
                // A successful empty block I/A replaces an older dot command
                // with an explicit no-op, matching ordinary empty Insert.
                Some(RepeatAction::Noop)
            } else {
                Some(RepeatAction::VisualBlock(VisualBlockRepeat {
                    shape: session.repeat_shape,
                    action: VisualBlockRepeatAction::Insert {
                        kind: session.kind,
                        payload: session.payload.clone(),
                        literal_ranges: session.literal_ranges.clone(),
                        cancel_collection: session.cancel_collection,
                        application_count: session.count,
                        register: session.register,
                    },
                }))
            };
        }
        if changed {
            if let Some(inserted) = inserted {
                self.registers.set_last_insert(inserted);
            }
        }
        self.clear_pending();
        Ok(CommandOutput {
            document_changed: changed,
            cursor_moved: true,
            mode_changed: true,
            ..CommandOutput::complete()
        })
    }
}

fn block_session_replacement_edits(rows: &[VisualBlockInsertRow], payload: &str) -> Vec<TextEdit> {
    let mut edits = Vec::new();
    for row in rows {
        let mut ranges = row.ranges.iter();
        if let Some(first) = ranges.next() {
            edits.push(TextEdit::new(first.clone(), payload));
            edits.extend(ranges.map(|range| TextEdit::new(range.clone(), "")));
        } else if !payload.is_empty() {
            edits.push(TextEdit::new(
                row.insertion_offset..row.insertion_offset,
                payload,
            ));
        }
    }
    merge_same_boundary_insertions(edits)
}

/// `Document::apply_edits` deliberately rejects two insertion patches at the
/// same logical boundary. Soft-wrap/bidi rows can share such a boundary, so
/// combine their row payloads deterministically before preparing the batch.
pub(super) fn merge_same_boundary_insertions(edits: Vec<TextEdit>) -> Vec<TextEdit> {
    let mut insertions = BTreeMap::<usize, String>::new();
    let mut merged = Vec::with_capacity(edits.len());
    for edit in edits {
        if edit.range.is_empty() {
            if !edit.replacement.is_empty() {
                insertions
                    .entry(edit.range.start)
                    .or_default()
                    .push_str(&edit.replacement);
            }
        } else {
            merged.push(edit);
        }
    }
    merged.extend(
        insertions
            .into_iter()
            .map(|(at, replacement)| TextEdit::new(at..at, replacement)),
    );
    merged
}
