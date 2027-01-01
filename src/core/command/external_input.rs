//! Pointer positioning, external edits and native paste placement.
use super::*;

impl CommandInterpreter {
    /// Sets the caret from a trusted view hit-test. Invalid byte or grapheme
    /// boundaries are rejected instead of being silently clamped.
    pub fn set_cursor(&mut self, document: &Document, offset: usize) -> bool {
        let lines = document.hard_line_snapshot();
        if lines.is_grapheme_boundary(offset) {
            self.mapping_pending.clear();
            self.retire_typing_context();
            self.invalidate_replace_restoration();
            self.cursor = normalize_normal_cursor_document(document, &lines, offset);
            self.position_revision = Some(document.revision());
            self.boundary_affinity = BoundaryAffinity::Downstream;
            self.visual_position = None;
            self.desired_x = None;
            self.preferred_column = None;
            true
        } else {
            false
        }
    }

    /// Places the caret from a native pointer hit-test while keeping Vim mode
    /// state authoritative in the command controller. A plain placement ends
    /// an active Visual selection but preserves Insert/Replace mode. Extending
    /// starts or updates a Visual Character selection from the pre-click
    /// cursor, matching the native shift-click/drag affordance without keeping
    /// a second frontend-owned selection.
    pub fn set_cursor_from_pointer(
        &mut self,
        document: &Document,
        offset: usize,
        affinity: BoundaryAffinity,
        extend_selection: bool,
    ) -> bool {
        let lines = document.hard_line_snapshot();
        if !lines.is_grapheme_boundary(offset) {
            return false;
        }
        let resume_native_insert = !extend_selection && self.is_native_selection();
        let character_origin = extend_selection
            .then(|| self.pointer_character_origin.clone())
            .flatten();
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.table_cells = None;
        self.table_tab_selection = false;

        self.invalidate_replace_restoration();
        self.retire_typing_context();
        if extend_selection {
            if !matches!(
                self.mode,
                Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
            ) {
                self.visual_anchor = Some(self.cursor);
                self.selection_return_mode = self.mode;
                self.set_selection_origin(SelectionOrigin::Mouse);
                self.selection_exclusive = self.selection_behavior == SelectionBehavior::Native;
            }
            self.mode = Mode::VisualCharacter;
        } else {
            self.mode = self.plain_pointer_mode();
            self.visual_anchor = None;
            self.selection_behavior = SelectionBehavior::Visual;
            self.selection_exclusive = false;
        }

        let (cursor, affinity) = Self::pointer_position(
            document,
            offset,
            affinity,
            self.mode,
            self.is_text_selection(),
        );
        let mut cursor = cursor;
        if self.is_native_selection() {
            if let Some(origin) = character_origin {
                let backwards = offset <= origin.start;
                self.visual_anchor = Some(if backwards { origin.end } else { origin.start });
                cursor = if backwards {
                    offset.min(origin.start)
                } else {
                    offset.max(origin.end)
                };
                self.pointer_character_origin = Some(origin);
            }
        }
        self.cursor = cursor;
        self.position_revision = Some(document.revision());
        self.boundary_affinity = affinity;
        self.visual_position = None;
        self.visual_block = None;
        self.active_visual_block = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.command_line_state = None;
        self.insert_normal_once = None;
        self.ctrl_o_just_started = false;
        self.clear_pending();
        if resume_native_insert && matches!(self.mode, Mode::Insert | Mode::Replace) {
            self.start_insert_session(
                if self.mode == Mode::Replace {
                    InsertPlacement::Replace
                } else {
                    InsertPlacement::Before
                },
                1,
                None,
            );
        }
        true
    }

    /// Select the complete logical document, including its final hard break.
    /// The host closes an active editing session before invoking this method.
    pub(crate) fn select_all(&mut self, document: &Document) -> Result<(), DocumentError> {
        let end = document.projection().text_tree().byte_len();
        document.text_point(0)?;
        document.text_point(end)?;
        self.set_cursor_from_pointer(document, 0, BoundaryAffinity::Downstream, false);
        self.mode = Mode::VisualCharacter;
        self.visual_anchor = Some(0);
        self.cursor = end;
        self.boundary_affinity = BoundaryAffinity::Upstream;
        self.visual_to_line_end = false;
        self.selection_exclusive = true;
        self.set_selection_origin(SelectionOrigin::Key);
        Ok(())
    }

    /// Native line navigation cancels unfinished input without executing its
    /// Escape-time count expansion, deferred block edit, or command line. The
    /// coordinator closes the existing undo unit before calling this method.
    /// This is deliberately outside input dispatch and macro recording.
    pub(crate) fn go_to_line(&mut self, document: &Document, line: u64) -> CommandOutput {
        let old_mode = self.mode;
        self.retire_typing_context();
        self.mode = Mode::Normal;
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_to_line_end = false;
        self.visual_block = None;
        self.active_visual_block = None;
        self.visual_block_rebind_error = None;
        self.visual_source_anchor = None;
        self.physical_cursor = None;
        self.command_line_state = None;
        self.insert_session = None;
        self.visual_block_insert = None;
        self.insert_normal_once = None;
        self.ctrl_o_just_started = false;
        self.generated_indent = None;
        self.restored_indent = None;
        self.clear_pending();
        self.position_revision = Some(document.revision());
        let line = usize::try_from(line).unwrap_or(usize::MAX).max(1);
        let mut output = self.goto_physical_line_with_column(document, line, false);
        output.mode_changed = old_mode != Mode::Normal;
        output
    }

    /// Publish a text commit performed by a non-keyboard core input source,
    /// such as an IME composition. Insert/Replace modes retain a boundary
    /// caret; character-shaped modes normalize it to their associated item.
    pub(crate) fn note_external_text_commit(
        &mut self,
        document: &Document,
        caret_offset: usize,
        replaced_empty_range: bool,
        inserted_text: &str,
        input_intent: &str,
    ) -> Result<(), DocumentError> {
        document.text_point(caret_offset)?;
        self.cursor = if matches!(self.mode, Mode::Insert | Mode::Replace) {
            caret_offset
        } else {
            let lines = document.hard_line_snapshot();
            normalize_normal_cursor_document(document, &lines, caret_offset)
        };
        self.position_revision = Some(document.revision());
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.visual_block = None;
        self.active_visual_block = None;
        self.clear_pending();

        if let Some(session) = self.insert_session.as_mut() {
            session.replace_journal.clear();
            session.unit_floor = self.cursor;
            let inserted_value = external_text_register_value(document, inserted_text);
            if !inserted_value.text.is_empty() {
                session.preserve_normal_repeat = false;
            }
            if replaced_empty_range && self.mode == Mode::Insert {
                if let Some(program) = session.repeat_program.as_mut() {
                    program.append_text(&external_text_register_value(document, input_intent));
                }
                session
                    .last_inserted
                    .append_inserted_payload(&inserted_value);
            } else {
                session.repeat_program = None;
                session
                    .last_inserted
                    .append_inserted_payload(&inserted_value);
            }
        }
        Ok(())
    }

    pub(crate) fn accept_external_source_insertion(
        &mut self,
        document: &Document,
        authored_start: usize,
        source_caret: crate::document::SourcePoint,
    ) {
        debug_assert_eq!(source_caret.document(), document.id());
        debug_assert_eq!(source_caret.revision(), document.revision());
        self.boundary_affinity = BoundaryAffinity::Upstream;
        self.typing_style.inherited = None;
        self.remember_physical_cursor(document, source_caret.offset());
        if let Some(session) = self.insert_session.as_mut() {
            session.unit_floor = authored_start;
            session.source_destination = None;
            session.source_floor = None;
        }
    }

    pub(crate) fn pointer_paste_requires_layout(
        &self,
        document: &Document,
        clipboard: &ClipboardCommandContext,
    ) -> bool {
        self.register_is_blockwise_with_context(document, Some('+'), Some(clipboard))
    }

    pub(crate) fn paste_at_pointer_for_core(
        &mut self,
        document: &mut Document,
        layout: Option<&LayoutCommandContext<'_>>,
        pointer: (usize, BoundaryAffinity),
        clipboard: &ClipboardCommandContext,
    ) -> Result<CommandStep, DocumentError> {
        let previous = std::mem::replace(&mut self.clipboard_context, clipboard.clone());
        let result =
            self.paste_platform_clipboard(document, layout, Key::PasteClipboard, Some(pointer));
        self.clipboard_context = previous;
        result.map(|output| CommandStep {
            output,
            replay: None,
        })
    }
}
