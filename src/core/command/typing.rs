//! Insert and Replace payloads, source destinations and restoration journals.
use super::*;

impl CommandInterpreter {
    fn replace_payload_is_journalable(&self, input: &str) -> bool {
        self.mode == Mode::Replace
            && !input.contains('\n')
            && self
                .insert_session
                .as_ref()
                .is_some_and(|session| session.placement == InsertPlacement::Replace)
    }

    pub(super) fn insert_text(
        &mut self,
        document: &mut Document,
        input: &str,
    ) -> Result<CommandOutput, DocumentError> {
        if let Some(character) = input.chars().next().filter(|_| input.chars().count() == 1) {
            if let Some(output) = self.close_generated_comment(document, character)? {
                return Ok(output);
            }
        }
        self.generated_indent = None;
        let value = RegisterValue::characterwise(input);
        self.insert_register_payload(document, &value)
    }

    pub(super) fn pending_source_destination(
        &self,
        document: &Document,
    ) -> Result<Option<crate::document::SourcePoint>, DocumentError> {
        let Some(at) = self
            .insert_session
            .as_ref()
            .and_then(|session| session.source_destination)
        else {
            return Ok(None);
        };
        if at.document() != document.id() {
            return Err(DocumentError::WrongDocument);
        }
        if at.revision() != document.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: at.revision(),
                actual: document.revision(),
            });
        }
        document
            .source_point(at.offset())
            .map_err(|_| DocumentError::AmbiguousProjection)?;
        Ok(Some(at))
    }

    pub(super) fn retire_source_destination_at_floor(
        &mut self,
        document: &Document,
    ) -> Result<(), DocumentError> {
        let Some(at) = self.pending_source_destination(document)? else {
            return Ok(());
        };
        let floor = self
            .insert_session
            .as_ref()
            .and_then(|session| session.source_floor)
            .ok_or(DocumentError::AmbiguousProjection)?;
        if floor.document() != document.id() {
            return Err(DocumentError::WrongDocument);
        }
        if floor.revision() != document.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: floor.revision(),
                actual: document.revision(),
            });
        }
        document
            .source_point(floor.offset())
            .map_err(|_| DocumentError::AmbiguousProjection)?;
        if at.offset() <= floor.offset() && self.cursor > 0 {
            // Retaining an emptied source line protects the next insertion's
            // location. Once its temporary physical breaks are consumed,
            // backward keys resume their ordinary logical editing behavior.
            self.retire_source_destination();
        }
        Ok(())
    }

    pub(super) fn insert_hidden_source_payload(
        &mut self,
        document: &mut Document,
        value: &RegisterValue,
    ) -> Result<CommandOutput, DocumentError> {
        let at = self
            .pending_source_destination(document)?
            .ok_or(DocumentError::AmbiguousProjection)?;
        if value.text.is_empty() {
            return Ok(CommandOutput::complete());
        }
        let payload = FormattedTextPayload::new(
            &document.hard_line_snapshot(),
            value.text.clone(),
            value.hard_break_offsets().to_vec(),
        )
        .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
        let (prepared, caret, source) = document
            .prepare_insertion_at_source(
                at,
                payload,
                self.typing_style.named.as_ref(),
                &self.typing_style.values,
            )
            .map_err(command_document_error)?;
        if !self
            .rebase_insert_source_positions(prepared.text_position_map())
            .map_err(command_position_document_error)?
        {
            return Err(DocumentError::AmbiguousProjection);
        }
        let candidate = document.prepared_candidate_document(&prepared)?;
        let authored_start = candidate.visible_point_for_source(at.offset(), true)?;
        document
            .commit_model_transaction(prepared)
            .map_err(command_document_error)?;
        self.cursor = caret.offset();
        self.boundary_affinity = BoundaryAffinity::Upstream;
        self.typing_style.inherited = None;
        self.remember_physical_cursor(document, source.offset());
        if let Some(session) = self.insert_session.as_mut() {
            session.unit_floor = authored_start;
            session.source_destination = None;
            session.source_floor = None;
            session.record_inserted(value, None);
        }
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn insert_hidden_source_break(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandOutput, DocumentError> {
        let at = self
            .pending_source_destination(document)?
            .ok_or(DocumentError::AmbiguousProjection)?;
        self.commit_hidden_source_edit(
            document,
            at.offset()..at.offset(),
            "\n",
            EditSessionStep::IndentedEnter,
        )
    }

    pub(super) fn commit_hidden_source_edit(
        &mut self,
        document: &mut Document,
        range: Range<usize>,
        replacement: &str,
        step: EditSessionStep,
    ) -> Result<CommandOutput, DocumentError> {
        let removed = document.physical_source_text(range.clone())?;
        let prepared = document
            .prepare_model_request(ModelRequest::ReplacePhysicalSource {
                document: document.id(),
                revision: document.revision(),
                range,
                replacement: replacement.to_owned(),
            })
            .map_err(command_document_error)?;
        if !self
            .rebase_insert_source_positions(prepared.text_position_map())
            .map_err(command_position_document_error)?
        {
            return Err(DocumentError::AmbiguousProjection);
        }
        let changed = !prepared.is_no_op();
        document
            .commit_model_transaction(prepared)
            .map_err(command_document_error)?;
        let at = self
            .pending_source_destination(document)?
            .ok_or(DocumentError::AmbiguousProjection)?;
        self.cursor = document.visible_point_for_source(at.offset(), true)?;
        self.remember_physical_cursor(document, at.offset());
        if let Some(session) = self.insert_session.as_mut() {
            if replacement.is_empty() {
                session.record_deleted(&removed, step);
            } else {
                session.record_inserted(&RegisterValue::characterwise(replacement), Some(step));
            }
            if !document.source_insertion_requires_materialization(at)? {
                session.source_destination = None;
                session.source_floor = None;
            }
        }
        Ok(CommandOutput {
            document_changed: changed,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn insert_literal_text(
        &mut self,
        document: &mut Document,
        input: &str,
    ) -> Result<CommandOutput, DocumentError> {
        if let Some(character) = input.chars().next().filter(|_| input.chars().count() == 1) {
            if let Some(output) = self.close_generated_comment(document, character)? {
                return Ok(output);
            }
        }
        self.generated_indent = None;
        let value = external_text_register_value(document, input);
        self.insert_register_payload(document, &value)
    }

    pub(super) fn insert_register_payload(
        &mut self,
        document: &mut Document,
        value: &RegisterValue,
    ) -> Result<CommandOutput, DocumentError> {
        // The exact Insert Enter frontier is valid only until another input
        // commits. Replace frontiers retain their existing per-character stack.
        if self.mode == Mode::Insert && !value.text.is_empty() {
            self.invalidate_replace_restoration();
        }
        if self
            .insert_session
            .as_ref()
            .is_some_and(|session| session.source_destination.is_some())
        {
            return self.insert_hidden_source_payload(document, value);
        }
        if let Some(output) = self.paste_table_matrix(document, value, 1)? {
            return Ok(output);
        }
        let intent = value;
        let value = self.assist_typing_input_payload(
            document,
            self.cursor..self.cursor,
            self.markdown_typing_affinity(document),
            intent,
        )?;
        let input = value.text.as_str();
        if input.is_empty() {
            return Ok(CommandOutput::complete());
        }
        let floor_at_insertion = self
            .insert_session
            .as_ref()
            .is_some_and(|session| session.unit_floor == self.cursor);
        let lines = document.hard_line_snapshot();
        let payload = FormattedTextPayload::new(&lines, input, value.hard_break_offsets().to_vec())
            .expect("insert register payload has validated semantic breaks");
        let edit = FormattedPayloadEdit::new(self.cursor..self.cursor, payload)
            .with_boundary_affinity(self.markdown_typing_affinity(document));
        document.validate_typing_payload(&edit)?;
        if let Some(prepared) = value
            .clipboard_fragment()
            .map(|fragment| {
                document.prepare_clipboard_fragment(self.cursor..self.cursor, fragment, input)
            })
            .transpose()
            .map_err(command_document_error)?
            .flatten()
        {
            document
                .commit_model_transaction(prepared)
                .map_err(command_document_error)?;
            self.cursor += input.len();
        } else if document.format() == Format::Markdown
            && !self.typing_style.link_disabled
            && self.markdown_autodetect()
            && !self.native_paste
        {
            let (prepared, cursor, authored_start, exit_source) = document
                .prepare_markdown_typing_batch(
                    edit,
                    self.typing_style.named.as_ref(),
                    &self.typing_style.values,
                    self.typing_style.inherited.as_ref(),
                    self.input_assistance.literal,
                    self.markdown_typing_exit(document),
                )
                .map_err(command_document_error)?;
            let floor = self
                .insert_session
                .as_ref()
                .map(|session| {
                    if session.unit_floor == self.cursor {
                        Ok(authored_start)
                    } else {
                        prepared_cursor(
                            document,
                            &prepared,
                            session.unit_floor,
                            Association::BeforeInsertion,
                        )
                    }
                })
                .transpose()?;
            document
                .commit_model_transaction(prepared)
                .map_err(command_document_error)?;
            if let (Some(session), Some(floor)) = (self.insert_session.as_mut(), floor) {
                session.unit_floor = floor;
            }
            self.cursor = cursor;
            self.note_markdown_typing_exit(document, exit_source)?;
        } else if !self.typing_style.is_empty() {
            let prepare = if self.typing_style.link_disabled {
                Document::prepare_insertion_without_link
            } else {
                Document::prepare_insertion_with_typing_context
            };
            let (prepared, cursor, authored_start) = prepare(
                document,
                edit,
                self.typing_style.named.as_ref(),
                &self.typing_style.values,
                self.typing_style.inherited.as_ref(),
            )
            .map_err(command_document_error)?;
            // A replacement can create this Insert session earlier in the
            // same event. Supporting whitespace edits may then move its floor
            // (for example NBSP -> space), before coordinator anchors exist.
            let unit_floor = self
                .insert_session
                .as_ref()
                .map(|session| {
                    if session.unit_floor == self.cursor {
                        Ok(authored_start)
                    } else {
                        prepared_cursor(
                            document,
                            &prepared,
                            session.unit_floor,
                            Association::BeforeInsertion,
                        )
                    }
                })
                .transpose()?;
            document
                .commit_model_transaction(prepared)
                .map_err(command_document_error)?;
            if let (Some(session), Some(floor)) = (self.insert_session.as_mut(), unit_floor) {
                session.unit_floor = floor;
            }
            self.cursor = cursor;
        } else {
            self.cursor = commit_typing_payload(document, edit)?;
        }
        // The authored payload now supplies the adjacent typing context,
        // including when an explicit rich clipboard fragment was inserted.
        self.typing_style.inherited = None;
        self.finish_typing_caret(document)?;
        if let Some(session) = self.insert_session.as_mut().filter(|_| floor_at_insertion) {
            let lines = document.hard_line_snapshot();
            if !lines.is_grapheme_boundary(session.unit_floor) {
                // A typed combining mark can join the grapheme before the
                // insertion. The unit then starts with that grapheme, as
                // anchors map it when typing spans several events; replay
                // within one event (`.`) must not keep the interior start.
                session.unit_floor = lines
                    .previous_grapheme_boundary(session.unit_floor)
                    .ok_or(DocumentError::NotGraphemeBoundary(session.unit_floor))?;
            }
        }
        if let Some(session) = self.insert_session.as_mut() {
            session.record_inserted_intent(&value, intent, None);
        }
        Ok(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn finish_typing_caret(&mut self, document: &Document) -> Result<(), DocumentError> {
        let lines = document.hard_line_snapshot();
        if !lines.is_grapheme_boundary(self.cursor) {
            // The inserted suffix may join unchanged following combining
            // marks or regional indicators. The typing caret associates after
            // the resulting grapheme, not an interior UTF-8 insertion end.
            self.cursor = lines
                .next_grapheme_boundary(self.cursor)
                .ok_or(DocumentError::NotGraphemeBoundary(self.cursor))?;
        }
        Ok(())
    }

    pub(crate) fn insertion_boundary_affinity(&self) -> BoundaryAffinity {
        if self
            .insert_session
            .as_ref()
            .is_some_and(|session| session.last_inserted.text.ends_with('\n'))
        {
            // Enter creates a new paragraph context. Its first character
            // belongs to that empty paragraph; subsequent typing associates
            // with the newly inserted content on the upstream side.
            return BoundaryAffinity::Downstream;
        }
        let continuing = self.insert_session.as_ref().is_some_and(|session| {
            !session.last_inserted.text.is_empty()
                || matches!(
                    session.placement,
                    InsertPlacement::After | InsertPlacement::LineEnd
                )
        });
        if continuing {
            BoundaryAffinity::Upstream
        } else {
            self.boundary_affinity
        }
    }

    pub(super) fn invalidate_replace_restoration(&mut self) {
        if let Some(session) = self.insert_session.as_mut() {
            session.replace_journal.clear();
        }
    }

    pub(super) fn replace_text(
        &mut self,
        document: &mut Document,
        input: &str,
    ) -> Result<CommandOutput, DocumentError> {
        let value = RegisterValue::characterwise(input);
        self.replace_register_payload(document, &value)
    }

    pub(super) fn replace_literal_text(
        &mut self,
        document: &mut Document,
        input: &str,
    ) -> Result<CommandOutput, DocumentError> {
        let value = external_text_register_value(document, input);
        self.replace_register_payload(document, &value)
    }

    pub(super) fn replace_register_payload(
        &mut self,
        document: &mut Document,
        value: &RegisterValue,
    ) -> Result<CommandOutput, DocumentError> {
        let output = self.replace_payload_at_caret(document, value)?;
        if output.document_changed {
            // Replace typing writes at the caret, which materializes a
            // retained source-only row as Insert typing there does. Later
            // keys, such as Backspace restoring the replaced text, use the
            // caret and the replace journal rather than the retained row.
            self.retire_source_destination();
        }
        Ok(output)
    }

    fn replace_payload_at_caret(
        &mut self,
        document: &mut Document,
        value: &RegisterValue,
    ) -> Result<CommandOutput, DocumentError> {
        let intent = value;
        let previous = self
            .insert_session
            .as_ref()
            .and_then(|session| session.replace_journal.last());
        let target = previous
            .filter(|entry| entry.frontier() == Some(self.cursor))
            .and_then(|entry| entry.source_record.as_ref())
            .map_or(self.cursor, |record| record.next_target);
        let lines = document.hard_line_snapshot();
        let end = replacement_payload_end(&lines, target, intent);
        let value = self.assist_typing_input_payload(
            document,
            target..end,
            self.insertion_boundary_affinity(),
            intent,
        )?;
        let input = value.text.as_str();
        if input.is_empty() {
            return Ok(CommandOutput::complete());
        }
        let journalable = self.replace_payload_is_journalable(input);
        if journalable
            && (document.format().is_markdown()
                || !self.typing_style.is_empty()
                || self
                    .insert_session
                    .as_ref()
                    .and_then(|session| session.replace_journal.last())
                    .is_some_and(|entry| entry.source_record.is_some()))
        {
            let previous = self
                .insert_session
                .as_ref()
                .and_then(|session| session.replace_journal.last());
            let continuing = previous.is_some_and(|entry| entry.frontier() == Some(self.cursor));
            let target = if continuing {
                previous
                    .and_then(|entry| entry.source_record.as_ref())
                    .map_or(self.cursor, |record| record.next_target)
            } else {
                self.cursor
            };
            let (prepared, records) = document
                .prepare_recorded_replacement_with_typing_style(
                    self.cursor,
                    target,
                    input,
                    self.typing_style.named.as_ref(),
                    &self.typing_style.values,
                    self.insertion_boundary_affinity(),
                    self.typing_style.link_disabled,
                    document.format() == Format::Markdown && self.markdown_autodetect(),
                    self.input_assistance.literal,
                    self.markdown_typing_exit(document),
                )
                .map_err(command_document_error)?;
            let changed = !prepared.is_no_op();
            document
                .commit_model_transaction(prepared)
                .map_err(command_document_error)?;
            if let Some(last) = records.last() {
                self.cursor = last.after_cursor;
                self.note_markdown_typing_exit(document, last.exit_source)?;
            }
            // A combining mark can join the preceding character, leaving no
            // grapheme boundary at which to restore the original text.
            let lines = document.hard_line_snapshot();
            let has_legal_boundaries = records.iter().all(|record| {
                lines.is_grapheme_boundary(record.before_cursor)
                    && lines.is_grapheme_boundary(record.after_cursor)
            });
            if let Some(session) = self.insert_session.as_mut() {
                if !continuing || !has_legal_boundaries {
                    session.replace_journal.clear();
                }
                if has_legal_boundaries {
                    session
                        .replace_journal
                        .extend(records.into_iter().map(|record| ReplaceJournalEntry {
                            autoindent: false,
                            start: record.before_cursor,
                            inserted: record.inserted.clone(),
                            original: record.original.clone(),
                            source_record: Some(record),
                        }));
                }
                session.record_inserted_intent(&value, intent, None);
            }
            return Ok(CommandOutput {
                document_changed: changed,
                cursor_moved: true,
                ..CommandOutput::complete()
            });
        }
        if !journalable {
            // Newlines and externally established Replace sessions need
            // richer row-aware bookkeeping. Do not let a stale one-line
            // frontier restore unrelated content after such an operation.
            self.invalidate_replace_restoration();
        }
        // Resolve the entire text event in the pre-edit snapshot, then publish
        // it as one document transaction. This prevents an unrepresentable
        // later grapheme from committing an earlier prefix of the same IME or
        // paste event.
        let start = self.cursor;
        let lines = document.hard_line_snapshot();
        let (end, journal_entries) =
            replacement_payload_targets(document, &lines, start, &value, journalable);
        let before = document.revision();
        let payload = FormattedTextPayload::new(&lines, input, value.hard_break_offsets().to_vec())
            .expect("replacement register payload has validated semantic breaks");
        let edit = FormattedPayloadEdit::new(start..end, payload)
            .with_boundary_affinity(self.insertion_boundary_affinity());
        document.validate_typing_payload(&edit)?;
        if self.typing_style.link_disabled {
            let (prepared, caret, _) = document
                .prepare_insertion_without_link(
                    edit,
                    self.typing_style.named.as_ref(),
                    &self.typing_style.values,
                    self.typing_style.inherited.as_ref(),
                )
                .map_err(command_document_error)?;
            document
                .commit_model_transaction(prepared)
                .map_err(command_document_error)?;
            self.cursor = caret;
        } else if !self.typing_style.is_empty() {
            self.cursor = document
                .insert_with_typing_style(
                    edit,
                    self.typing_style.named.as_ref(),
                    &self.typing_style.values,
                )
                .map_err(command_document_error)?;
        } else {
            self.cursor = commit_typing_payload(document, edit)?;
        }
        self.finish_typing_caret(document)?;
        if let Some(session) = self.insert_session.as_mut() {
            session.record_inserted_intent(&value, intent, None);
            if journalable {
                let continues_frontier = session.replace_journal.last().is_none_or(|entry| {
                    entry.start.checked_add(entry.inserted.len()) == Some(start)
                });
                let has_legal_boundaries = journal_entries.iter().all(|entry| {
                    document
                        .hard_line_snapshot()
                        .is_grapheme_boundary(entry.start)
                        && entry
                            .start
                            .checked_add(entry.inserted.len())
                            .is_some_and(|end| {
                                document.hard_line_snapshot().is_grapheme_boundary(end)
                            })
                });
                if continues_frontier && has_legal_boundaries {
                    session.replace_journal.extend(journal_entries);
                } else {
                    session.replace_journal.clear();
                }
            }
        }
        let changed = document.revision() != before;
        Ok(CommandOutput {
            document_changed: changed,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }
}

pub(super) fn remove_inserted_suffix(value: &mut RegisterValue, removed: &str) {
    if let Some(new_length) = value.text.len().checked_sub(removed.len()) {
        if value.text.get(new_length..) == Some(removed) {
            value.truncate_inserted_payload(new_length);
            return;
        }
    }
    // A deletion which cannot be described as removing the active inserted
    // frontier ends that frontier. Later inserted text becomes the new `.`
    // candidate after the caller's undo break.
    *value = RegisterValue::characterwise("");
}

/// Resolve the complete replacement against its input snapshot before any
/// mutation, so one text event remains atomic even if later input is rejected.
fn replacement_payload_targets(
    _document: &Document,
    lines: &HardLineSnapshot,
    start: usize,
    value: &RegisterValue,
    journalable: bool,
) -> (usize, Vec<ReplaceJournalEntry>) {
    let mut end = start;
    let mut journal_entries = Vec::new();
    for (relative, inserted) in value.text.grapheme_indices(true) {
        // Semantic breaks insert without consuming the next grapheme. Literal
        // LF follows the same replacement rules as any other source character.
        if inserted == "\n" && value.hard_break_offsets().binary_search(&relative).is_ok() {
            continue;
        }
        let replaced = lines
            .grapheme_range_at(end)
            .filter(|range| !is_hard_line_separator(lines, range));
        if journalable {
            journal_entries.push(ReplaceJournalEntry {
                autoindent: false,
                source_record: None,
                start: start + relative,
                inserted: inserted.to_owned(),
                original: replaced.as_ref().map(|range| {
                    lines
                        .slice_utf8(range.clone())
                        .expect("validated replacement grapheme")
                }),
            });
        }
        if let Some(range) = replaced {
            end = range.end;
        }
    }
    (end, journal_entries)
}

pub(super) fn replacement_payload_end(
    lines: &HardLineSnapshot,
    start: usize,
    value: &RegisterValue,
) -> usize {
    let mut end = start;
    for (relative, inserted) in value.text.grapheme_indices(true) {
        let semantic_break =
            inserted == "\n" && value.hard_break_offsets().binary_search(&relative).is_ok();
        if semantic_break {
            continue;
        }
        let Some(range) = lines.grapheme_range_at(end) else {
            continue;
        };
        if !is_hard_line_separator(lines, &range) {
            end = range.end;
        }
    }
    end
}
