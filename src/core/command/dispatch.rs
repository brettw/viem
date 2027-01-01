//! Input entry points, per-event checkpoints, rollback and modal dispatch.
use super::screen_motion::layout_position_for_offset;
use super::*;

impl CommandInterpreter {
    pub fn handle(
        &mut self,
        document: &mut Document,
        event: InputEvent,
    ) -> Result<CommandOutput, DocumentError> {
        self.track_headless_marks(document, |commands, document| {
            commands.handle_untracked(document, event)
        })
    }

    fn handle_untracked(
        &mut self,
        document: &mut Document,
        event: InputEvent,
    ) -> Result<CommandOutput, DocumentError> {
        if let InputEvent::Key(Key::NativeAction(action)) = event {
            return self.native_action(document, action, None);
        }
        if matches!(event, InputEvent::Key(Key::CopySelection)) {
            return self.copy_platform_selection(document, None);
        }
        if let InputEvent::Key(key @ (Key::PasteClipboard | Key::PasteClipboardMatchingStyle)) =
            event
        {
            return self.paste_platform_clipboard(document, None, key, None);
        }
        if let Some(output) = self.handle_mapping(document, &event)? {
            return Ok(output);
        }
        if let Some(output) = self.handle_cmd_key(document, &event) {
            return Ok(output);
        }
        if let Some((mut output, consumed)) = self.handle_abbreviation(document, &event)? {
            if !consumed {
                self.expanding_abbreviation = true;
                let next = self.handle(document, event);
                self.expanding_abbreviation = false;
                output.merge(next?);
            }
            return Ok(output);
        }
        let event = self.normalized_input_event(event);
        let image_navigation = self.is_inline_image_navigation(&event);
        let image_navigation_revision = document.revision();
        let model_checkpoint = document.begin_command_checkpoint();
        let checkpoint = self.clone();
        if !self.literal_input_pending()
            && matches!(
                &event,
                InputEvent::Key(
                    Key::Left
                        | Key::Right
                        | Key::WordLeft
                        | Key::WordRight
                        | Key::Up
                        | Key::Down
                        | Key::Home
                        | Key::End
                        | Key::PageUp
                        | Key::PageDown
                )
            )
        {
            self.retire_typing_context();
        }
        let edit_group_depth = document.edit_group_depth();
        let explicit_boundary_affinity = matches!(self.mode, Mode::Insert | Mode::Replace)
            && matches!(event, InputEvent::Key(Key::Home | Key::End))
            || !self.handles_literal_input(&event) && Self::is_paragraph_navigation_input(&event);
        self.record_event(&event);
        let vertical_key = Self::table_exit_key(&event);
        let result = self
            .handle_table_input(document, &event)
            .and_then(|table_output| {
                if table_output.is_some() {
                    return Ok(table_output);
                }
                self.handle_selection_input(document, &event, None)
            })
            .and_then(|output| match output {
                Some(output) => Ok(output),
                None => self.dispatch_event(document, event),
            });
        let result = result.and_then(|mut output| {
            self.select_image_after_navigation(
                document,
                &checkpoint,
                image_navigation_revision,
                image_navigation,
                &mut output,
            )?;
            Ok(output)
        });
        match result {
            Ok(mut output) => {
                if !explicit_boundary_affinity {
                    self.finish_non_layout_dispatch(&output);
                }
                self.finish_select_visual_once(&output);
                self.finish_insert_normal_once(document, &mut output);
                self.finish_event(document, &checkpoint, vertical_key, None, &mut output);
                document.commit_command_checkpoint(model_checkpoint);
                Ok(output)
            }
            Err(error) => {
                document.rollback_command_checkpoint(model_checkpoint);
                self.rollback_failed_event(document, checkpoint, edit_group_depth);
                Err(error)
            }
        }
    }

    /// Handle one headless command with externally captured clipboard state.
    /// The context is installed only for this event and is never retained as
    /// buffer state.
    pub fn handle_with_clipboard_context(
        &mut self,
        document: &mut Document,
        event: InputEvent,
        clipboard: &ClipboardCommandContext,
    ) -> Result<CommandOutput, DocumentError> {
        let previous = std::mem::replace(&mut self.clipboard_context, clipboard.clone());
        let result = self.handle(document, event);
        self.clipboard_context = previous;
        result
    }

    /// Interprets one event against an exact immutable layout revision.
    /// [`Self::handle`] remains available for headless callers; commands that
    /// intrinsically require rows or viewport geometry report `Unsupported`
    /// there instead of inventing geometry.
    pub fn handle_with_layout(
        &mut self,
        document: &mut Document,
        event: InputEvent,
        context: &mut LayoutCommandContext<'_>,
    ) -> Result<CommandOutput, DocumentError> {
        self.track_headless_marks(document, |commands, document| {
            commands.handle_with_layout_untracked(document, event, context)
        })
    }

    fn handle_with_layout_untracked(
        &mut self,
        document: &mut Document,
        event: InputEvent,
        context: &mut LayoutCommandContext<'_>,
    ) -> Result<CommandOutput, DocumentError> {
        if matches!(event, InputEvent::Key(Key::CopySelection)) {
            return self.copy_platform_selection(document, Some(context));
        }
        if let InputEvent::Key(key @ (Key::PasteClipboard | Key::PasteClipboardMatchingStyle)) =
            event
        {
            return self.paste_platform_clipboard(document, Some(context), key, None);
        }
        let model_checkpoint = document.begin_command_checkpoint();
        let checkpoint = self.clone();
        let edit_group_depth = document.edit_group_depth();
        let viewport = context.viewport;
        context.viewport_command = false;
        let image_navigation = self.is_inline_image_navigation(&event);
        let image_navigation_revision = document.revision();
        self.line_layout = Some(context.snapshot.clone());
        let vertical_key = Self::table_exit_key(&event);
        let result = self.handle_with_layout_inner(document, event, context);
        self.line_layout = None;
        let result = result.and_then(|mut output| {
            self.select_image_after_navigation(
                document,
                &checkpoint,
                image_navigation_revision,
                image_navigation,
                &mut output,
            )?;
            Ok(output)
        });
        match result {
            Ok(mut output) => {
                if matches!(output.status, CommandStatus::NeedsMoreLayout(_)) {
                    document.rollback_command_checkpoint(model_checkpoint);
                    self.restore_pending_layout_checkpoint(&checkpoint);
                    context.viewport = viewport;
                    context.viewport_command = false;
                    return Ok(output);
                }
                self.finish_event(
                    document,
                    &checkpoint,
                    vertical_key,
                    Some(context.snapshot),
                    &mut output,
                );
                document.commit_command_checkpoint(model_checkpoint);
                Ok(output)
            }
            Err(error) => {
                context.viewport = viewport;
                context.viewport_command = false;
                document.rollback_command_checkpoint(model_checkpoint);
                self.rollback_failed_event(document, checkpoint, edit_group_depth);
                Err(error)
            }
        }
    }

    /// Execute exactly one input event for the serial core coordinator, with
    /// exact layout when the event needs it and the turn's clipboard capture.
    /// A macro or `:normal` command is returned as an internal continuation
    /// instead of recursively entering the headless interpreter.
    pub(crate) fn handle_for_core(
        &mut self,
        document: &mut Document,
        event: InputEvent,
        layout: Option<&mut LayoutCommandContext<'_>>,
        clipboard: Option<&ClipboardCommandContext>,
    ) -> Result<CommandStep, DocumentError> {
        debug_assert!(self.pending_replay.is_none());
        self.plan_compound_replay = true;
        let previous = clipboard
            .map(|clipboard| std::mem::replace(&mut self.clipboard_context, clipboard.clone()));
        let result = match layout {
            Some(layout) => self.handle_with_layout(document, event, layout),
            None => self.handle(document, event),
        };
        if let Some(previous) = previous {
            self.clipboard_context = previous;
        }
        self.plan_compound_replay = false;
        let replay = self.pending_replay.take();
        result.map(|output| CommandStep { output, replay })
    }

    fn handle_with_layout_inner(
        &mut self,
        document: &mut Document,
        event: InputEvent,
        context: &mut LayoutCommandContext<'_>,
    ) -> Result<CommandOutput, DocumentError> {
        if context.snapshot.document_id != document.id()
            || context.snapshot.document_revision != document.revision()
        {
            return Ok(CommandOutput {
                status: CommandStatus::Error("stale layout context".to_owned()),
                ..CommandOutput::complete()
            });
        }
        if let InputEvent::Key(Key::NativeAction(action)) = event {
            return self.native_action(document, action, Some(context));
        }
        if self.mapping_applies(&event) && !self.plan_compound_replay {
            return Ok(CommandOutput::unsupported(
                "key mappings with a supplied layout require the core coordinator",
            ));
        }
        if let Some(output) = self.handle_mapping(document, &event)? {
            return Ok(output);
        }
        if let Some(output) = self.handle_cmd_key(document, &event) {
            return Ok(output);
        }
        if let Some((mut output, consumed)) = self.handle_abbreviation(document, &event)? {
            // The expansion changed the text, so the supplied layout is stale;
            // trigger keys (blanks, punctuation, <CR>, <Esc>) need none.
            if !consumed {
                self.expanding_abbreviation = true;
                let next = self.handle(document, event);
                self.expanding_abbreviation = false;
                output.merge(next?);
            }
            return Ok(output);
        }
        let event = self.normalized_input_event(event);
        let paragraph_navigation = Self::is_paragraph_navigation_input(&event);
        self.record_event(&event);
        let event = match event {
            InputEvent::Key(key @ Key::Keypad { .. }) => {
                InputEvent::Key(self.normalized_input_key(key))
            }
            other => other,
        };
        if self.substitute_confirmation.is_some() {
            if let Some(motion) = substitute_confirmation::scroll_motion(&event) {
                return Ok(self.scroll_substitute_confirmation(document, context, motion));
            }
            return Ok(self.handle_substitute_confirmation(document, event));
        }
        if let Some(output) = self.handle_table_input(document, &event)? {
            return Ok(output);
        }
        if let Some(output) = self.handle_selection_input(document, &event, Some(context))? {
            self.finish_select_visual_once(&output);
            return Ok(output);
        }
        // The layout is authoritative for the current view's wrap setting.
        // Keeping this synchronized makes `:set wrap?` accurate even when the
        // host changed wrapping outside the Ex command line.
        self.wrap = context.wrap;
        if self.handles_literal_input(&event)
            || self.is_cancel_input(&event)
            || self.is_register_cancel_input(&event)
            || self.insert_control_g_pending()
        {
            let output = self.dispatch_event(document, event)?;
            self.finish_non_layout_dispatch(&output);
            return Ok(output);
        }
        if let InputEvent::Text(input) = &event {
            if self.mode == Mode::VisualBlock && self.pending == Pending::ReplaceVisualBlock {
                self.pending = Pending::None;
                let Some(grapheme) = one_extended_grapheme(input) else {
                    return Ok(CommandOutput::unsupported(
                        "visual block r expects one grapheme",
                    ));
                };
                let replacement =
                    RegisterValue::try_new(grapheme, RegisterKind::Characterwise, Vec::new())
                        .expect("pending Visual Block literal grapheme has valid break metadata");
                return self.apply_visual_block_replace(document, context, &replacement);
            }
        }
        if let InputEvent::Key(key) = event {
            if let Some(mut output) = self.try_handle_layout_key(document, key, context)? {
                self.finish_select_visual_once(&output);
                self.finish_insert_normal_once(document, &mut output);
                return Ok(output);
            }
            let command_line_block_enter = key == Key::Enter
                && self.mode == Mode::CommandLine
                && self
                    .command_line_state
                    .as_ref()
                    .is_some_and(|state| state.return_mode == Mode::VisualBlock);
            let checkpoint = command_line_block_enter.then(|| self.clone());
            let mut output = self.handle_key(document, key)?;
            if command_line_block_enter
                && self.mode == Mode::VisualBlock
                && output.cursor_moved
                && output.status == CommandStatus::Complete
            {
                let position = match layout_position_for_offset(
                    context.snapshot,
                    self.cursor,
                    BoundaryAffinity::Downstream,
                ) {
                    Ok(position) => position,
                    Err(error) => {
                        *self = checkpoint.expect("block command line saved a checkpoint");
                        return Ok(layout_error(error));
                    }
                };
                let installed = self.install_visual_position(document, context.snapshot, position);
                if installed.status != CommandStatus::Complete {
                    *self = checkpoint.expect("block command line saved a checkpoint");
                    return Ok(installed);
                }
                output.merge(installed);
            }
            if !paragraph_navigation
                && !(command_line_block_enter && self.mode == Mode::VisualBlock)
            {
                self.finish_non_layout_dispatch(&output);
            }
            self.finish_insert_normal_once(document, &mut output);
            return Ok(output);
        }
        let mut output = self.dispatch_event(document, event)?;
        if !paragraph_navigation {
            self.finish_non_layout_dispatch(&output);
        }
        self.finish_insert_normal_once(document, &mut output);
        Ok(output)
    }

    fn rollback_failed_event(
        &mut self,
        document: &mut Document,
        checkpoint: Self,
        edit_group_depth: usize,
    ) {
        self.restore_failed_command(checkpoint);
        document.restore_edit_group_depth(edit_group_depth);
        self.position_revision = Some(document.revision());
    }

    pub(crate) fn restore_failed_command(&mut self, checkpoint: Self) {
        let cancel_pending = checkpoint.pending != Pending::None
            || checkpoint.register_pending
            || checkpoint.literal_input_pending();
        *self = checkpoint;
        if cancel_pending {
            self.clear_pending();
        } else {
            // A register prefix belongs to the semantic command which just
            // failed. Restoring it would silently retarget the next command.
            self.requested_register = None;
        }
    }

    pub(super) fn record_event(&mut self, event: &InputEvent) {
        self.record_status_input(event);
        // Ctrl-G U applies only to the immediately following horizontal key.
        if !matches!(event, InputEvent::Key(Key::Left | Key::Right))
            && !matches!(event, InputEvent::Text(text) if text.is_empty())
        {
            self.insert_controls.join_next_horizontal = false;
        }
        self.reopened_group_after_insert_normal_once = false;
        let stops_recording = self.recording.is_some()
            && self.substitute_confirmation.is_none()
            && self.mode == Mode::Normal
            && self.pending == Pending::None
            && *event == InputEvent::Key(Key::Char('q'));
        if self.compound_replay_depth == 0 && !self.macro_recording_suppressed && !stops_recording {
            if let Some((_, events)) = self.recording.as_mut() {
                events.push(event.clone());
            }
        }
    }

    pub(super) fn dispatch_event(
        &mut self,
        document: &mut Document,
        event: InputEvent,
    ) -> Result<CommandOutput, DocumentError> {
        if self.substitute_confirmation.is_some() {
            return Ok(self.handle_substitute_confirmation(document, event));
        }
        match event {
            InputEvent::Text(text) => self.handle_text(document, text),
            InputEvent::Key(key) => self.handle_key(document, key),
        }
    }

    fn try_handle_controller_only_text(
        &mut self,
        document: &Document,
        input: &str,
    ) -> Option<CommandOutput> {
        if self.literal_input_pending() {
            return None;
        }
        if self.mode == Mode::CommandLine {
            if self.command_line_register_pending() {
                return Some(self.handle_command_line_register_text(document, input));
            }
            if let Some(state) = self.command_line_state.as_mut() {
                state.buffer.insert(input);
            }
            self.invalidate_changed_incremental_navigation();
            return Some(CommandOutput::pending());
        }

        let Pending::Find {
            forward,
            till,
            count,
        } = self.pending
        else {
            return None;
        };
        if !matches!(
            self.mode,
            Mode::Normal | Mode::VisualCharacter | Mode::VisualLine
        ) {
            return None;
        }

        self.pending = Pending::None;
        let Some(grapheme) = one_extended_grapheme(input) else {
            return Some(CommandOutput::unsupported(
                "pending text command expects one grapheme",
            ));
        };
        Some(self.execute_find(
            document,
            FindState {
                needle: grapheme.to_owned(),
                forward,
                till,
            },
            count,
            true,
        ))
    }

    fn is_paragraph_navigation_input(event: &InputEvent) -> bool {
        matches!(
            event,
            InputEvent::Key(
                Key::ParagraphStart
                    | Key::ParagraphEnd
                    | Key::NextParagraph
                    | Key::ModifiedNavigation {
                        key: NavigationKey::ParagraphStart
                            | NavigationKey::ParagraphEnd
                            | NavigationKey::NextParagraph,
                        ..
                    }
            )
        )
    }

    pub(super) fn finish_non_layout_dispatch(&mut self, output: &CommandOutput) {
        if output.cursor_moved || output.document_changed {
            self.boundary_affinity = BoundaryAffinity::Downstream;
            self.visual_position = None;
            self.desired_x = None;
        }
    }

    /// A Normal/Visual register prefix applies to exactly one complete
    /// command, even when that command has no register operand. Keep it while
    /// a syntactically valid multi-key command is pending, then discard it at
    /// the same completion boundary as the command itself.
    /// Run after a headless or layout-backed event has succeeded. A layout
    /// retry restores its checkpoint before any of these effects are published.
    fn finish_event(
        &mut self,
        document: &mut Document,
        checkpoint: &Self,
        vertical_key: Option<Key>,
        layout: Option<&LayoutSnapshot>,
        output: &mut CommandOutput,
    ) {
        if output.status != CommandStatus::Pending
            && self.pending == Pending::None
            && !self.register_pending
        {
            self.clipboard_copy_as_seen = false;
            self.expression_input = None;
            if self.mode != Mode::CommandLine {
                self.requested_register = None;
            }
        }
        self.finish_normal_table_exit(document, checkpoint, vertical_key, layout, output);
        self.position_revision = Some(document.revision());
        self.finish_clipboard_writes(output);
        self.invalidate_changed_incremental_navigation();
    }

    pub(super) fn finish_insert_normal_once(
        &mut self,
        document: &mut Document,
        output: &mut CommandOutput,
    ) {
        if self.ctrl_o_just_started {
            self.ctrl_o_just_started = false;
            return;
        }
        // `@` and `:normal` are one Normal command for Insert Ctrl-O. Their
        // coordinator-owned child events must not return to Insert midway
        // through the replay.
        if self.compound_replay_depth > 0
            || (self.plan_compound_replay && self.pending_replay.is_some())
        {
            return;
        }
        let Some(return_mode) = self.insert_normal_once else {
            return;
        };
        if output.status == CommandStatus::Pending
            || self.pending != Pending::None
            || self.register_pending
            || self.mode == Mode::CommandLine
        {
            return;
        }
        self.insert_normal_once = None;
        if self.mode == Mode::Normal {
            self.mode = return_mode;
            document.begin_edit_group();
            self.reopened_group_after_insert_normal_once = true;
            if let Some(session) = self.insert_session.as_mut() {
                if output.document_changed && self.last_repeat.is_some() {
                    session.preserve_normal_repeat = true;
                }
                session.unit_floor = self.cursor;
            }
            output.mode_changed = true;
        }
    }

    pub(super) fn handle_text(
        &mut self,
        document: &mut Document,
        input: String,
    ) -> Result<CommandOutput, DocumentError> {
        if self.literal_input_pending() {
            return self.handle_literal_text(document, &input);
        }
        if self.insert_control_g_pending() {
            return self.handle_insert_control_text(document, &input);
        }
        // A bulk Text event can contain the Ctrl-G U operand and more text;
        // the recursive continuation consumes the newly installed join flag.
        if !input.is_empty() {
            self.insert_controls.join_next_horizontal = false;
        }
        if let Some(output) = self.try_handle_controller_only_text(document, &input) {
            return Ok(output);
        }
        if self.visual_block_insert.is_some() {
            return Ok(self.collect_visual_block_payload(&input));
        }
        if matches!(
            self.pending,
            Pending::ReplaceCharacter { .. }
                | Pending::ReplaceVisual
                | Pending::Find { .. }
                | Pending::OperatorFind { .. }
        ) {
            return self.handle_pending_grapheme_text(document, &input);
        }
        match self.mode {
            Mode::Insert => self.insert_literal_text(document, &input),
            Mode::Replace => self.replace_literal_text(document, &input),
            Mode::CommandLine => {
                if let Some(state) = self.command_line_state.as_mut() {
                    state.buffer.insert(&input);
                    Ok(CommandOutput::pending())
                } else {
                    Ok(CommandOutput::unsupported("command-line input"))
                }
            }
            _ => {
                if input.chars().nth(1).is_some() {
                    if self.pending == Pending::None && input.starts_with([':', '/', '?']) {
                        let first = input.chars().next().expect("nonempty prompt input");
                        let mut output = self.handle_key(document, Key::Char(first))?;
                        if self.mode == Mode::CommandLine {
                            output.merge(
                                self.handle_text(document, input[first.len_utf8()..].to_owned())?,
                            );
                        }
                        return Ok(output);
                    }
                    return Ok(CommandOutput::unsupported(
                        "command-mode text must be delivered as individual key events",
                    ));
                }
                let mut result = CommandOutput::complete();
                for character in input.chars() {
                    let next = self.handle_key(document, Key::Char(character))?;
                    let stop = command_status_stops_compound(&next.status);
                    result.merge(next);
                    if stop || command_status_stops_compound(&result.status) {
                        break;
                    }
                }
                Ok(result)
            }
        }
    }

    fn handle_pending_grapheme_text(
        &mut self,
        document: &mut Document,
        input: &str,
    ) -> Result<CommandOutput, DocumentError> {
        let pending = self.pending;
        self.pending = Pending::None;
        let Some(grapheme) = one_extended_grapheme(input) else {
            return Ok(CommandOutput::unsupported(
                "pending text command expects one grapheme",
            ));
        };
        match pending {
            Pending::ReplaceCharacter { count, register } => {
                let value =
                    RegisterValue::try_new(grapheme, RegisterKind::Characterwise, Vec::new())
                        .expect("pending literal grapheme has valid break metadata");
                self.replace_characters(document, count, &value, register)
            }
            Pending::ReplaceVisual => {
                let value =
                    RegisterValue::try_new(grapheme, RegisterKind::Characterwise, Vec::new())
                        .expect("pending Visual literal grapheme has valid break metadata");
                self.replace_visual(document, &value)
            }
            Pending::Find {
                forward,
                till,
                count,
            } => Ok(self.execute_find(
                document,
                FindState {
                    needle: grapheme.to_owned(),
                    forward,
                    till,
                },
                count,
                true,
            )),
            Pending::OperatorFind {
                operator,
                forward,
                till,
            } => self.execute_operator_find(
                document,
                operator,
                FindState {
                    needle: grapheme.to_owned(),
                    forward,
                    till,
                },
                false,
            ),
            _ => unreachable!("caller filters pending grapheme commands"),
        }
    }

    pub(super) fn handle_key(
        &mut self,
        document: &mut Document,
        key: Key,
    ) -> Result<CommandOutput, DocumentError> {
        if self.handles_literal_input(&InputEvent::Key(key)) {
            return self.handle_literal_key(document, key);
        }
        let key = self.normalized_input_key(key);
        if let Some(output) = self.cancel_register_operand(key) {
            return Ok(output);
        }
        if self.is_cancel_input(&InputEvent::Key(key)) {
            return self.cancel_input(document);
        }
        if self.insert_control_g_pending() {
            return self.handle_insert_control_key(document, key);
        }
        if matches!(
            key,
            Key::ParagraphStart | Key::ParagraphEnd | Key::NextParagraph
        ) && !matches!(self.mode, Mode::Insert | Mode::Replace | Mode::CommandLine)
        {
            if self.pending != Pending::None || self.mode == Mode::VisualBlock {
                return Ok(CommandOutput::unsupported(
                    "paragraph navigation in this command",
                ));
            }
            return self.move_paragraph_boundary(document, key);
        }
        if key == Key::SelectAll {
            let return_mode = if self.is_native_selection() {
                self.selection_return_mode
            } else {
                self.mode
            };
            let mut output = if self.visual_block_insert.is_some() {
                self.finish_visual_block_insert(document)?
            } else if matches!(self.mode, Mode::Insert | Mode::Replace)
                || self.insert_session.is_some()
            {
                self.finish_insert(document)?
            } else {
                CommandOutput::complete()
            };
            if output.status != CommandStatus::Complete {
                return Ok(output);
            }
            self.selection_return_mode = if matches!(return_mode, Mode::Insert | Mode::Replace) {
                return_mode
            } else {
                Mode::Normal
            };
            self.select_all(document)?;
            output.mode_changed = true;
            output.cursor_moved = true;
            return Ok(output);
        }
        if key == Key::AltEnter && self.mode == Mode::Normal && !self.command_input_pending() {
            return self.insert_list_paragraph(document);
        }
        let key = if key == Key::ShiftEnter && !matches!(self.mode, Mode::Insert | Mode::Replace) {
            Key::Enter
        } else {
            key
        };
        let key = self.clipboard_copy_alias_key(key);
        if matches!(
            key,
            Key::Escape
                | Key::Left
                | Key::Right
                | Key::WordLeft
                | Key::WordRight
                | Key::Up
                | Key::Down
                | Key::Home
                | Key::End
                | Key::Ctrl('o')
        ) {
            // Escape finishes counted insertion before retiring its exact
            // source-side caret. Explicit movement retires it immediately.
            if key == Key::Escape {
                self.typing_style = Default::default();
            } else {
                self.retire_typing_context();
            }
        }
        if let Some(output) = self.try_mode_line_key(document, key)? {
            return Ok(output);
        }
        if let Some(output) = self.try_handle_controller_only_key(document, key) {
            return Ok(output);
        }
        match self.mode {
            Mode::Insert | Mode::Replace => self.handle_edit_mode_key(document, key),
            Mode::VisualCharacter | Mode::VisualLine => self.handle_visual_key(document, key),
            Mode::VisualBlock => {
                if key == Key::Escape && self.visual_command_is_pending() {
                    self.clear_pending();
                    Ok(CommandOutput {
                        status: CommandStatus::Cancelled,
                        ..CommandOutput::complete()
                    })
                } else if key == Key::Escape || matches!(key, Key::Ctrl('v' | 'V' | 'q' | 'Q')) {
                    self.leave_visual_block();
                    Ok(CommandOutput {
                        status: CommandStatus::Cancelled,
                        mode_changed: true,
                        ..CommandOutput::complete()
                    })
                } else {
                    Ok(layout_required("visual block command"))
                }
            }
            Mode::CommandLine => self.submit_command_line(document),
            Mode::Normal => self.handle_normal_key(document, key),
        }
    }
}
