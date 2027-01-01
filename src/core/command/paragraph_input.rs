//! List and paragraph editing, including retraction of a temporary table exit.
use super::*;

impl CommandInterpreter {
    pub(crate) fn can_insert_list_paragraph(&self, document: &Document) -> bool {
        matches!(self.mode, Mode::Normal | Mode::Insert | Mode::Replace)
            && !self.command_input_pending()
            && !self.literal_input_pending()
            && self.visual_block_insert.is_none()
            && !self
                .insert_session
                .as_ref()
                .is_some_and(|session| session.source_destination.is_some())
            && document.can_insert_list_paragraph(self.cursor)
    }

    /// Native menus use the same semantic transaction as keyboard insertion,
    /// without passing through mappings or manufacturing a Vim input event.
    pub(crate) fn insert_list_paragraph_for_core(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandStep, DocumentError> {
        let output = self.insert_list_paragraph(document)?;
        self.finish_non_layout_dispatch(&output);
        self.position_revision = Some(document.revision());
        Ok(CommandStep {
            output,
            replay: None,
        })
    }

    pub(super) fn insert_list_paragraph(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandOutput, DocumentError> {
        if !self.can_insert_list_paragraph(document) {
            return Err(DocumentError::UnsupportedFormatting);
        }
        let request = ModelRequest::InsertListParagraph {
            document: document.id(),
            revision: document.revision(),
            at: self.cursor,
            affinity: self.insertion_boundary_affinity(),
        };
        // Validate before opening the Normal caret's new insertion session.
        let prepared = document
            .prepare_model_request(request)
            .map_err(command_document_error)?;
        let cursor = prepared_cursor(
            document,
            &prepared,
            self.cursor,
            Association::AfterInsertion,
        )?;
        let entered = self.mode == Mode::Normal;
        let prepared = if entered {
            self.enter_insert(document, InsertPlacement::Before, 1);
            document
                .prepare_model_request(ModelRequest::InsertListParagraph {
                    document: document.id(),
                    revision: document.revision(),
                    at: self.cursor,
                    affinity: self.insertion_boundary_affinity(),
                })
                .map_err(command_document_error)?
        } else {
            prepared
        };
        let changed = !prepared.is_no_op();
        let record = if changed && self.mode == Mode::Replace {
            Some(
                document
                    .recorded_source_replacement(
                        &prepared,
                        self.cursor,
                        cursor,
                        "\n".to_owned(),
                        None,
                    )
                    .map_err(command_document_error)?,
            )
        } else {
            None
        };
        document
            .commit_model_transaction(prepared)
            .map_err(command_document_error)?;
        self.cursor = cursor;
        self.note_paragraph_key(Key::AltEnter);
        if let (Some(session), Some(record)) = (self.insert_session.as_mut(), record) {
            session.replace_journal.push(ReplaceJournalEntry {
                autoindent: false,
                start: record.before_cursor,
                inserted: record.inserted.clone(),
                original: record.original.clone(),
                source_record: Some(record),
            });
        }
        Ok(CommandOutput {
            document_changed: changed,
            cursor_moved: true,
            mode_changed: entered,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn paragraph_key_request(
        &self,
        document: &Document,
        key: Key,
    ) -> Result<Option<ModelRequest>, DocumentError> {
        if matches!(key, Key::Tab | Key::BackTab) && self.mode == Mode::Insert {
            let unindent = key == Key::BackTab;
            // At a paragraph's first position the key moves that paragraph
            // into or out of a list rather than moving its owning item.
            if let Some(request) =
                document.list_paragraph_indent_key_request(self.cursor, unindent)?
            {
                return Ok(Some(request));
            }
            return document.list_item_indent_key_request(self.cursor, unindent);
        }
        if key == Key::AltEnter {
            if !self.can_insert_list_paragraph(document) {
                return Err(DocumentError::UnsupportedFormatting);
            }
            return Ok(Some(ModelRequest::InsertListParagraph {
                document: document.id(),
                revision: document.revision(),
                at: self.cursor,
                affinity: self.insertion_boundary_affinity(),
            }));
        }
        if key == Key::ShiftEnter {
            return Ok(Some(ModelRequest::InsertHardBreak {
                document: document.id(),
                revision: document.revision(),
                at: self.cursor,
                affinity: self.insertion_boundary_affinity(),
            }));
        }
        if !matches!(key, Key::Enter | Key::Backspace) {
            return Ok(None);
        }
        if key == Key::Enter {
            if let Some(request) = document.code_block_exit_request(self.cursor)? {
                return Ok(Some(request));
            }
        }
        if key == Key::Backspace
            && self.mode == Mode::Replace
            && self
                .insert_session
                .as_ref()
                .and_then(|session| session.replace_journal.last())
                .is_some_and(|entry| entry.frontier() == Some(self.cursor))
        {
            return Ok(None);
        }
        document.paragraph_boundary_reset_request(self.cursor, key == Key::Enter)
    }

    pub(super) fn note_paragraph_key(&mut self, key: Key) {
        self.invalidate_replace_restoration();
        if key != Key::ShiftEnter {
            self.retire_typing_context();
        }
        self.boundary_affinity = BoundaryAffinity::Downstream;
        if let Some(session) = self.insert_session.as_mut() {
            if matches!(key, Key::ShiftEnter | Key::AltEnter) {
                session.record_inserted(
                    &RegisterValue::characterwise("\n"),
                    Some(if key == Key::AltEnter {
                        EditSessionStep::ListParagraph
                    } else {
                        EditSessionStep::HardBreak
                    }),
                );
            } else {
                session.record_step(match key {
                    Key::Backspace => EditSessionStep::Backspace,
                    Key::Tab | Key::BackTab => EditSessionStep::ListIndent {
                        unindent: key == Key::BackTab,
                    },
                    _ => EditSessionStep::ListEnter,
                });
            }
        }
    }

    pub(super) fn apply_paragraph_key(
        &mut self,
        document: &mut Document,
        key: Key,
        request: ModelRequest,
    ) -> Result<CommandOutput, DocumentError> {
        let exits_code = matches!(request, ModelRequest::ExitCodeBlock { .. });
        let Some(prepared) = Self::prepare_paragraph_key(document, key, request)? else {
            return Ok(CommandOutput::complete());
        };
        let cursor = if matches!(key, Key::ShiftEnter | Key::AltEnter) {
            document
                .literal_terminal_break_cursor(self.cursor, 0)
                .unwrap_or(prepared_cursor(
                    document,
                    &prepared,
                    self.cursor,
                    Association::AfterInsertion,
                )?)
        } else {
            prepared_cursor(
                document,
                &prepared,
                self.cursor,
                if exits_code {
                    Association::AfterInsertion
                } else {
                    Association::BeforeInsertion
                },
            )?
        };
        let changed = !prepared.is_no_op();
        let record = if changed
            && (self.mode == Mode::Replace && matches!(key, Key::Enter | Key::AltEnter)
                || key == Key::ShiftEnter
                    && document
                        .literal_terminal_break_cursor(self.cursor, 0)
                        .is_some())
        {
            Some(
                document
                    .recorded_source_replacement(
                        &prepared,
                        self.cursor,
                        cursor,
                        "\n".to_owned(),
                        None,
                    )
                    .map_err(command_document_error)?,
            )
        } else {
            None
        };
        document
            .commit_model_transaction(prepared)
            .map_err(command_document_error)?;
        self.cursor = cursor;
        self.note_paragraph_key(key);
        if let (Some(session), Some(record)) = (self.insert_session.as_mut(), record) {
            session.replace_journal.push(ReplaceJournalEntry {
                autoindent: false,
                start: record.before_cursor,
                inserted: record.inserted.clone(),
                original: record.original.clone(),
                source_record: Some(record),
            });
        }
        Ok(CommandOutput {
            document_changed: changed,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    pub(super) fn prepare_paragraph_key(
        document: &Document,
        key: Key,
        request: ModelRequest,
    ) -> Result<Option<PreparedModelTransaction>, DocumentError> {
        let list_indent = matches!(
            &request,
            ModelRequest::IndentList { .. } | ModelRequest::IndentListParagraph { .. }
        );
        let unsupported_is_no_op =
            list_indent && matches!(key, Key::Tab | Key::BackTab | Key::Backspace);
        match document.prepare_model_request(request) {
            Ok(prepared) => Ok(Some(prepared)),
            // Reaching the list nesting limit, or an item with no suitable
            // parent/sibling, makes the structural key a harmless no-op.
            Err(ModelTransactionError::Document(DocumentError::UnsupportedFormatting))
                if unsupported_is_no_op =>
            {
                Ok(None)
            }
            Err(error) => Err(command_document_error(error)),
        }
    }

    /// Down from the last row of a table that ends the document opens a
    /// paragraph after it, in the following typing's undo unit.
    pub(super) fn exit_final_table_row(
        &mut self,
        document: &mut Document,
        (origin, affinity): (usize, BoundaryAffinity),
    ) -> Option<CommandOutput> {
        if self.insert_session.is_none() || !document.is_on_final_table_row(origin) {
            return None;
        }
        let (request, cursor) = document.table_exit_request(origin, false)?;
        let before = document.history_status().current;
        self.cursor = commit_table_exit(document, request, cursor).ok()?;
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        let status = document.history_status();
        if let Some(session) = self
            .insert_session
            .as_mut()
            .filter(|_| status.parent == Some(before))
        {
            session.table_exit = Some(TableExitRetraction {
                revision: document.revision(),
                at: cursor,
                origin,
                affinity,
                before,
                after: status.current,
            });
        }
        Some(CommandOutput {
            document_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        })
    }

    /// Remove the paragraph Down opened after a table when nothing changed
    /// since, returning the caret to the row it left. Undoing the exit's own
    /// unit restores the earlier history state, including a clean buffer.
    pub(super) fn retract_table_exit(&mut self, document: &mut Document) -> bool {
        let Some(exit) = self
            .insert_session
            .as_mut()
            .and_then(|session| session.table_exit.take())
        else {
            return false;
        };
        if exit.revision != document.revision()
            || self.cursor != exit.at
            || document.history_status().current != exit.after
            || document.try_undo_count(1).is_err()
        {
            return false;
        }
        debug_assert_eq!(document.history_status().current, exit.before);
        self.cursor = exit.origin;
        self.boundary_affinity = exit.affinity;
        self.visual_position = None;
        true
    }

    pub(super) fn table_exit_key(event: &InputEvent) -> Option<Key> {
        match event {
            InputEvent::Key(key @ (Key::Char('j' | 'k') | Key::Up | Key::Down)) => Some(*key),
            _ => None,
        }
    }

    /// Down or `j` in Normal from the last row of a table that ends the
    /// document opens a paragraph after it, as Down does in Insert, so there
    /// is always a line below the table. Moving away from that paragraph in
    /// Normal before anything changes removes it again; Up or `k` returns to
    /// the row it left.
    pub(super) fn finish_normal_table_exit(
        &mut self,
        document: &mut Document,
        checkpoint: &Self,
        key: Option<Key>,
        layout: Option<&LayoutSnapshot>,
        output: &mut CommandOutput,
    ) {
        if output.status != CommandStatus::Complete {
            return;
        }
        if let Some(exit) = self.normal_table_exit.take() {
            let unchanged = exit.revision == document.revision()
                && document.history_status().current == exit.after;
            if !unchanged {
                return;
            }
            if self.cursor == exit.at || self.mode != Mode::Normal || self.pending != Pending::None
            {
                self.normal_table_exit = Some(exit);
                return;
            }
            if document.try_undo_count(1).is_err() {
                return;
            }
            debug_assert_eq!(document.history_status().current, exit.before);
            let returning = matches!(key, Some(Key::Up | Key::Char('k')))
                && checkpoint.cursor == exit.at
                && checkpoint.count.is_none();
            let length = document.projection().text_tree().byte_len();
            if returning || self.cursor > length {
                self.cursor = exit.origin;
                self.boundary_affinity = exit.affinity;
            }
            self.visual_position = None;
            self.relocate_removed_table_exit_positions(document, &exit, length);
            output.document_changed = true;
            output.cursor_moved = true;
            return;
        }
        if !matches!(key, Some(Key::Down | Key::Char('j')))
            || checkpoint.mode != Mode::Normal
            || checkpoint.pending != Pending::None
            || checkpoint.register_pending
            || self.mode != Mode::Normal
            || self.pending != Pending::None
            || output.document_changed
            || !document.is_on_final_table_row(self.cursor)
            || !self.vertical_motion_stopped(document, checkpoint, layout)
        {
            return;
        }
        let Some((request, cursor)) = document.table_exit_request(self.cursor, false) else {
            return;
        };
        let (origin, affinity) = (self.cursor, self.boundary_affinity);
        let before = document.history_status().current;
        let Ok(cursor) = commit_table_exit(document, request, cursor) else {
            return;
        };
        self.cursor = cursor;
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        let status = document.history_status();
        if status.parent == Some(before) {
            self.normal_table_exit = Some(TableExitRetraction {
                revision: document.revision(),
                at: cursor,
                origin,
                affinity,
                before,
                after: status.current,
            });
        }
        output.document_changed = true;
        output.cursor_moved = true;
    }

    /// The removed paragraph was a suffix of the formatted text. Positions
    /// this event recorded on it, such as the origin of a jump, belong to
    /// the row the paragraph was opened from.
    fn relocate_removed_table_exit_positions(
        &mut self,
        document: &Document,
        exit: &TableExitRetraction,
        length: usize,
    ) {
        let relocate = |position: &mut usize| {
            if *position > length {
                *position = exit.origin;
            }
        };
        self.marks.values_mut().for_each(relocate);
        self.jumps.iter_mut().for_each(relocate);
        self.changes.iter_mut().for_each(relocate);
        if let Some(visual) = self.last_visual.as_mut() {
            relocate(&mut visual.anchor);
            relocate(&mut visual.active);
        }
        if self
            .previous_jump_anchor
            .is_some_and(|anchor| anchor.revision() != document.revision())
        {
            self.previous_jump_anchor = self
                .marks
                .get(&'\'')
                .and_then(|from| document.text_point(*from).ok())
                .and_then(|point| {
                    document
                        .text_anchor(
                            point,
                            Association::AfterInsertion,
                            BoundaryAffinity::Downstream,
                            DeletionRecovery::PreferFollowingThenPreceding,
                        )
                        .ok()
                });
        }
        if self.jumps_revision == Some(exit.revision) {
            self.jumps_revision = Some(document.revision());
        }
    }
}

pub(super) fn continue_list_with_cursor(
    document: &mut Document,
    at: usize,
    floor: Option<usize>,
    restore_split: bool,
) -> Result<
    (
        usize,
        Option<usize>,
        Option<crate::document::RecordedReplacement>,
    ),
    DocumentError,
> {
    let prepared = document
        .prepare_model_request(ModelRequest::ContinueList {
            document: document.id(),
            revision: document.revision(),
            at,
        })
        .map_err(command_document_error)?;
    let cursor = prepared_list_enter_cursor(document, &prepared, at)?;
    let floor = floor
        .map(|floor| prepared_cursor(document, &prepared, floor, Association::BeforeInsertion))
        .transpose()?;
    let record = if restore_split {
        Some(
            document
                .recorded_source_replacement(&prepared, at, cursor, "\n".to_owned(), None)
                .map_err(command_document_error)?,
        )
    } else {
        None
    };
    document
        .commit_model_transaction(prepared)
        .map_err(command_document_error)?;
    Ok((cursor, floor, record))
}

pub(super) fn prepared_list_enter_cursor(
    document: &Document,
    prepared: &PreparedModelTransaction,
    at: usize,
) -> Result<usize, DocumentError> {
    prepared_cursor(document, prepared, at, Association::AfterInsertion)
}

pub(super) fn commit_table_exit(
    document: &mut Document,
    request: ModelRequest,
    cursor: usize,
) -> Result<usize, DocumentError> {
    let prepared = document
        .prepare_model_request(request)
        .map_err(command_document_error)?;
    document.prepared_text_point(&prepared, cursor)?;
    document
        .commit_model_transaction(prepared)
        .map_err(command_document_error)?;
    Ok(cursor)
}

pub(super) fn prepare_open_line_with_cursor(
    document: &Document,
    at: usize,
    origin: usize,
    after: bool,
) -> Result<(PreparedModelTransaction, usize), DocumentError> {
    let prepared = document
        .prepare_model_request(ModelRequest::OpenLine {
            document: document.id(),
            revision: document.revision(),
            at,
            origin,
            after,
        })
        .map_err(command_document_error)?;
    let cursor = if let Some(cursor) = document.literal_terminal_break_cursor(at, 0) {
        if after {
            cursor
        } else {
            at
        }
    } else {
        prepared_cursor(
            document,
            &prepared,
            at,
            if after {
                Association::AfterInsertion
            } else {
                Association::BeforeInsertion
            },
        )?
    };
    document.prepared_text_point(&prepared, cursor)?;
    Ok((prepared, cursor))
}
