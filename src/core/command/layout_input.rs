//! Layout requirements, viewport retention and routing for layout-dependent input.
use super::screen_motion::InsertLayoutMotion;
use super::*;

/// The same bindings drive layout acquisition and execution in Normal
/// and all Visual modes. Insert and pending operators have their own grammar.
pub(super) enum LayoutNavigation {
    Rows { down: bool },
    Viewport(ViewportLine),
    Screen(ScreenMotion),
}

impl LayoutNavigation {
    pub(super) fn from_key(key: Key) -> Option<Self> {
        Some(match key {
            Key::Char('j') | Key::Down => Self::Rows { down: true },
            Key::Char('k') | Key::Up => Self::Rows { down: false },
            Key::Char('H') => Self::Viewport(ViewportLine::Top),
            Key::Char('M') => Self::Viewport(ViewportLine::Middle),
            Key::Char('L') => Self::Viewport(ViewportLine::Bottom),
            Key::PageDown | Key::Ctrl('f' | 'F') => Self::Screen(ScreenMotion::PageDown),
            Key::PageUp | Key::Ctrl('b' | 'B') => Self::Screen(ScreenMotion::PageUp),
            Key::Ctrl('d' | 'D') => Self::Screen(ScreenMotion::HalfPageDown),
            Key::Ctrl('u' | 'U') => Self::Screen(ScreenMotion::HalfPageUp),
            Key::Ctrl('e' | 'E') => Self::Screen(ScreenMotion::ScrollDown),
            Key::Ctrl('y' | 'Y') => Self::Screen(ScreenMotion::ScrollUp),
            _ => return None,
        })
    }
}

impl CommandInterpreter {
    pub(super) fn apply_layout_navigation(
        &mut self,
        document: &Document,
        context: &mut LayoutCommandContext<'_>,
        motion: LayoutNavigation,
        explicit_count: Option<usize>,
    ) -> CommandOutput {
        let count = explicit_count.unwrap_or(1).max(1);
        match motion {
            LayoutNavigation::Rows { down } => {
                self.move_layout_rows(document, context, count, down)
            }
            LayoutNavigation::Viewport(line) => {
                self.move_to_viewport_line(document, context, line, count)
            }
            LayoutNavigation::Screen(motion) => {
                let rows = match motion {
                    ScreenMotion::HalfPageDown | ScreenMotion::HalfPageUp => {
                        self.half_page_scroll_amount(explicit_count)
                    }
                    _ => count,
                };
                self.execute_screen_motion(document, context, motion, rows)
            }
        }
    }

    pub(super) fn try_g_layout_motion(
        &mut self,
        document: &Document,
        context: &mut LayoutCommandContext<'_>,
        key: Key,
        count: usize,
    ) -> Option<CommandOutput> {
        Some(match key {
            Key::Char('j' | 'k') => {
                self.move_layout_rows(document, context, count, key == Key::Char('j'))
            }
            Key::Char('0') => self.move_to_visual_row_edge(document, context, RowEdge::Start),
            Key::Char('^') => {
                self.move_to_visual_row_edge(document, context, RowEdge::FirstNonBlank)
            }
            Key::Char('$') => self.move_to_counted_visual_row_end(document, context, count),
            Key::Char('m') if self.mode != Mode::VisualBlock => {
                self.move_to_screen_middle(document, context)
            }
            _ => return None,
        })
    }

    /// Whether this input must be resolved against exact visual geometry.
    ///
    /// This preflight is deliberately read-only and follows the same state
    /// ordering as [`Self::try_handle_layout_key`]. Multi-key prefixes and
    /// logical commands can therefore advance without acquiring layout; the
    /// completed visual-row, viewport, or block command requests it on the
    /// input that actually consumes geometry.
    pub(crate) fn requires_layout_for_input(
        &self,
        document: &Document,
        event: &InputEvent,
        clipboard: Option<&ClipboardCommandContext>,
    ) -> bool {
        if let InputEvent::Key(Key::NativeAction(action)) = event {
            return action.kind.needs_layout();
        }
        if matches!(event, InputEvent::Key(Key::CopySelection)) {
            return self.mode == Mode::VisualBlock
                || self.mode == Mode::VisualLine && self.line_mode == LineMode::Visual;
        }
        if matches!(
            event,
            InputEvent::Key(Key::PasteClipboard | Key::PasteClipboardMatchingStyle)
        ) {
            return self.mode == Mode::VisualBlock
                || self.mode == Mode::VisualLine && self.line_mode == LineMode::Visual
                || self.register_is_blockwise_with_context(document, Some('+'), clipboard);
        }
        if self.substitute_confirmation.is_some() {
            // A confirmed :global prepares its next invocation's displayed
            // rows against the revision its previous answer published.
            if self.awaits_substitute_continuation() {
                return self.line_mode == LineMode::Visual;
            }
            return substitute_confirmation::scroll_motion(event).is_some();
        }
        if self.mapping_applies(event) {
            return false;
        }
        if self.is_text_selection() && self.mode == Mode::VisualBlock {
            return true;
        }
        if matches!(self.pending, Pending::G { .. })
            && matches!(event, InputEvent::Key(Key::Ctrl('h' | 'H')))
        {
            return true;
        }
        let normalized = match event {
            InputEvent::Key(key) => Some(InputEvent::Key(self.normalized_input_key(*key))),
            InputEvent::Text(_) => None,
        };
        let event = normalized.as_ref().unwrap_or(event);
        let navigation_event = match event {
            InputEvent::Key(Key::ModifiedNavigation { key, .. }) => {
                Some(InputEvent::Key(key.key()))
            }
            _ => None,
        };
        let event = navigation_event.as_ref().unwrap_or(event);
        if self.is_cancel_input(event) || self.is_register_cancel_input(event) {
            return false;
        }
        if self.insert_control_g_pending() {
            return false;
        }
        if self.handles_literal_input(event) {
            return false;
        }
        if matches!(event, InputEvent::Key(Key::SelectAll)) {
            return false;
        }
        if document.format().is_markdown() && self.preview_format_requires_layout(event) {
            return true;
        }
        if self.mode == Mode::CommandLine {
            return matches!(event, InputEvent::Key(Key::Enter))
                && self.command_line_state.as_ref().is_some_and(|state| {
                    state.return_mode == Mode::VisualBlock
                        || state.kind == CommandLineKind::Ex
                            && self.line_mode == LineMode::Visual
                            && parse_ex(&state.buffer.input).is_ok_and(|command| {
                                ex_addresses::ex_command_requires_visual_layout(
                                    &command,
                                    self.global_replay_depth > 0,
                                )
                            })
                });
        }
        if self.line_mode == LineMode::Visual
            && matches!(
                self.mode,
                Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
            )
            && matches!(event, InputEvent::Key(Key::Char(':')))
        {
            return true;
        }
        if self.visual_block_insert.is_some() {
            return false;
        }
        if matches!(self.pending, Pending::Window { .. }) {
            return false;
        }
        if self.line_mode == LineMode::Visual
            && (self.mode == Mode::VisualLine
                || self.mode == Mode::VisualCharacter
                    && matches!(
                        event,
                        InputEvent::Key(Key::Char('X' | 'D' | 'C' | 'S' | 'R' | 'Y'))
                    )
                || matches!(event,InputEvent::Key(key) if self.mode_line_key(*key)))
        {
            return true;
        }
        let InputEvent::Key(key) = event else {
            // Layout-aware dispatch has one special text path: a frontend may
            // deliver the replacement grapheme as Text after Visual Block r.
            return self.mode == Mode::VisualBlock && self.pending == Pending::ReplaceVisualBlock;
        };
        if self.mode == Mode::VisualBlock {
            return true;
        }
        if self.register_pending {
            return false;
        }
        if self.mode == Mode::Normal
            && self.count.is_some()
            && matches!(
                *key,
                Key::Char('v' | 'V') | Key::Ctrl('v' | 'V' | 'q' | 'Q')
            )
            && self
                .last_visual
                .is_some_and(|memory| memory.mode == Mode::VisualBlock)
        {
            return true;
        }
        if matches!(*key, Key::Ctrl('v' | 'V' | 'q' | 'Q'))
            && matches!(
                self.mode,
                Mode::Normal | Mode::VisualCharacter | Mode::VisualLine
            )
        {
            return true;
        }

        if matches!(
            self.mode,
            Mode::Normal | Mode::VisualCharacter | Mode::VisualLine
        ) {
            if let Pending::Operator(pending) = self.pending {
                if pending.g_prefix && matches!(*key, Key::Char('j' | 'k' | '0' | '^' | '$' | 'm'))
                {
                    return true;
                }
                if !pending.g_prefix
                    && matches!(
                        LayoutNavigation::from_key(*key),
                        Some(LayoutNavigation::Viewport(_))
                    )
                {
                    return true;
                }
            }
            if let Pending::G { register, .. } = self.pending {
                if self.mode == Mode::Normal
                    && matches!(*key, Key::Char('p' | 'P'))
                    && self.register_is_blockwise_with_context(document, register, clipboard)
                {
                    return true;
                }
                if matches!(*key, Key::Char('j' | 'k' | '0' | '^' | '$' | 'm')) {
                    return true;
                }
                if *key == Key::Char('v')
                    && self
                        .last_visual
                        .is_some_and(|memory| memory.mode == Mode::VisualBlock)
                {
                    return true;
                }
            }
            if matches!(self.pending, Pending::Z { .. }) && is_layout_z_key(*key) {
                return true;
            }
        }
        if self.pending != Pending::None {
            return false;
        }

        match self.mode {
            Mode::Normal | Mode::VisualCharacter | Mode::VisualLine => match *key {
                Key::Char('p' | 'P')
                    if self.mode == Mode::Normal
                        && self.register_is_blockwise_with_context(
                            document,
                            self.requested_register,
                            clipboard,
                        ) =>
                {
                    true
                }
                Key::Char('.')
                    if self.mode == Mode::Normal
                        && (self.repeat_is_visual_block_change()
                            || self
                                .repeat_is_blockwise_paste_with_context(document, clipboard)) =>
                {
                    true
                }
                _ => LayoutNavigation::from_key(*key).is_some(),
            },
            Mode::Insert | Mode::Replace => {
                matches!(*key, Key::Up | Key::Down | Key::PageUp | Key::PageDown)
                    || (self.line_mode == LineMode::Visual && matches!(*key, Key::Home | Key::End))
            }
            Mode::VisualBlock => true,
            Mode::CommandLine => false,
        }
    }

    pub(crate) fn is_ex_address_layout_input(&self, event: &InputEvent) -> bool {
        self.line_mode == LineMode::Visual
            && (self.awaits_substitute_continuation()
                || self.mode == Mode::CommandLine
                    && matches!(event, InputEvent::Key(key) if self.normalized_input_key(*key) == Key::Enter)
                    && self
                        .command_line_state
                        .as_ref()
                        .is_some_and(|state| state.kind == CommandLineKind::Ex))
    }

    pub(crate) fn is_counted_viewport_alignment_input(&self, event: &InputEvent) -> bool {
        matches!(
            self.mode,
            Mode::Normal | Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
        ) && matches!(
            self.pending,
            Pending::Z {
                count_explicit: true,
                ..
            }
        ) && matches!(event, InputEvent::Key(key)
                if matches!(self.normalized_input_key(*key), Key::Char('t' | 'z' | 'b' | '.' | '-') | Key::Enter))
    }

    pub(crate) fn restore_pending_layout_checkpoint(&mut self, checkpoint: &Self) {
        let endpoints = self.ex_address_endpoints.clone();
        *self = checkpoint.clone();
        self.ex_address_endpoints = endpoints;
    }

    /// Whether layout acquisition must retain the viewport used by this input.
    /// Caret-relative commands can reveal an unmaterialized caret, but viewport
    /// motions must resolve their target against the viewport before the command.
    /// Visual modes also acquire layout for pending grammar; those prefixes must
    /// not reveal the caret before the eventual command chooses its target.
    pub(crate) fn layout_input_preserves_viewport(&self, event: &InputEvent) -> bool {
        let normalized = match event {
            InputEvent::Key(key) => Some(InputEvent::Key(self.normalized_input_key(*key))),
            InputEvent::Text(_) => None,
        };
        let event = normalized.as_ref().unwrap_or(event);
        if self.is_cancel_input(event) {
            return false;
        }
        if self.register_pending || self.count_overflowed || self.visual_block_insert.is_some() {
            return true;
        }
        let InputEvent::Key(key) = event else {
            return false;
        };
        if *key == Key::Escape {
            return true;
        }
        match self.mode {
            Mode::Normal | Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock => {
                match self.pending {
                    Pending::None => match *key {
                        Key::Char('0') => self.count.is_some(),
                        Key::Char(
                            '1'..='9' | '"' | 'g' | 'z' | 'r' | 'f' | 'F' | 't' | 'T' | '[' | ']',
                        )
                        | Key::Char('i' | 'a' | 'm' | '`' | '\'' | 'q' | '@' | '/' | '?' | ':') => {
                            true
                        }
                        Key::Char('H' | 'M' | 'L')
                        | Key::PageDown
                        | Key::PageUp
                        | Key::Ctrl(
                            'f' | 'F' | 'b' | 'B' | 'd' | 'D' | 'u' | 'U' | 'e' | 'E' | 'y' | 'Y',
                        ) => true,
                        _ => false,
                    },
                    Pending::Operator(pending) => {
                        !pending.g_prefix
                            && matches!(
                                LayoutNavigation::from_key(*key),
                                Some(LayoutNavigation::Viewport(_))
                            )
                    }
                    Pending::SetMark
                    | Pending::MacroRecord
                    | Pending::MacroPlay { .. }
                    | Pending::Window { .. }
                    | Pending::SaveQuit => true,
                    Pending::G { .. } => {
                        !matches!(
                            *key,
                            Key::Char(
                                'g' | 'e'
                                    | 'E'
                                    | '_'
                                    | '*'
                                    | '#'
                                    | 'v'
                                    | '~'
                                    | 'u'
                                    | 'U'
                                    | '?'
                                    | 'J'
                                    | 'I'
                                    | 'i'
                                    | 'o'
                                    | 'M'
                            ) | Key::Char('n' | 'N' | ';' | ',')
                                | Key::Char('q' | 'w')
                                | Key::Char('j' | 'k' | '0' | '^' | '$' | 'm')
                        ) && !(self.mode == Mode::Normal && matches!(*key, Key::Char('p' | 'P')))
                    }
                    Pending::Z { .. } => !is_layout_z_key(*key),
                    Pending::Find { .. } => !matches!(*key, Key::Char(_)),
                    Pending::VisualTextObject { .. } => {
                        !matches!(*key, Key::Char(key) if TextObjectKind::from_vim_key(key).is_some())
                    }
                    Pending::JumpMark { .. } => {
                        !matches!(*key, Key::Char(name) if marks::valid_mark(name))
                    }
                    _ => false,
                }
            }
            Mode::Insert | Mode::Replace => {
                self.pending == Pending::None && matches!(*key, Key::PageUp | Key::PageDown)
            }
            Mode::CommandLine => false,
        }
    }

    pub(super) fn try_handle_layout_key(
        &mut self,
        document: &mut Document,
        key: Key,
        context: &mut LayoutCommandContext<'_>,
    ) -> Result<Option<CommandOutput>, DocumentError> {
        if let Some(output) = self.try_handle_window_key(document, key) {
            return Ok(Some(output));
        }
        let key = self.clipboard_copy_alias_key(key);
        if let Some(output) = self.try_mode_line_key(document, key)? {
            return Ok(Some(output));
        }
        if self.mode == Mode::CommandLine {
            return Ok(None);
        }
        if self.visual_block_insert.is_some() {
            // Deferred block insertion has no live layout overlay. Its key
            // grammar is handled by the edit-mode dispatcher below.
            return Ok(None);
        }
        if self.mode == Mode::VisualBlock {
            return self
                .handle_visual_block_layout_key(document, key, context)
                .map(Some);
        }
        if self.count_overflowed && !matches!(key, Key::Char('0'..='9') | Key::Escape) {
            return Ok(self.finish_overflowed_count());
        }
        if self.register_pending {
            return Ok(None);
        }
        if self.mode == Mode::Normal
            && self.count.is_some()
            && matches!(key, Key::Char('v' | 'V') | Key::Ctrl('v' | 'V' | 'q' | 'Q'))
        {
            if let Some(memory) = self.last_visual {
                let count = self.count.take().unwrap_or(1).max(1);
                return Ok(Some(self.enter_scaled_previous_visual_with_layout(
                    document, context, memory, count,
                )));
            }
        }
        if matches!(key, Key::Ctrl('v' | 'V' | 'q' | 'Q'))
            && matches!(
                self.mode,
                Mode::Normal | Mode::VisualCharacter | Mode::VisualLine
            )
        {
            let count = self.count.take().unwrap_or(1).max(1);
            let mut output = self.enter_visual_block(document, context);
            if output.status == CommandStatus::Complete && count > 1 {
                output.merge(self.move_visual_block_horizontal(document, context, count - 1, true));
            }
            return Ok(Some(output));
        }

        if matches!(
            self.mode,
            Mode::Normal | Mode::VisualCharacter | Mode::VisualLine
        ) {
            if let Pending::Operator(pending) = self.pending {
                if pending.g_prefix && matches!(key, Key::Char('j' | 'k' | '0' | '^' | '$' | 'm')) {
                    self.pending = Pending::None;
                    let count = match effective_operator_count(pending) {
                        Ok(count) => count,
                        Err(error) => return Ok(Some(CommandOutput::count_error(error))),
                    };
                    let extent =
                        match self.resolve_layout_operator_motion(document, context, key, count) {
                            Ok(extent) => extent,
                            Err(error) => return Ok(Some(layout_error(error))),
                        };
                    let deletion_class =
                        ordinary_deletion_class(&document.hard_line_snapshot(), &extent);
                    let output = self.apply_operator(
                        document,
                        pending.operator,
                        extent,
                        pending.register,
                        deletion_class,
                    )?;
                    if output.document_changed {
                        self.boundary_affinity = BoundaryAffinity::Downstream;
                        self.visual_position = None;
                        self.desired_x = None;
                    }
                    return Ok(Some(output));
                }
                if let (false, Some(LayoutNavigation::Viewport(target))) =
                    (pending.g_prefix, LayoutNavigation::from_key(key))
                {
                    let count = match effective_operator_count(pending) {
                        Ok(count) => count,
                        Err(error) => return Ok(Some(CommandOutput::count_error(error))),
                    };
                    let (extent, destination, selected_line_count) = match self
                        .resolve_viewport_operator_motion(document, context, target, count)
                    {
                        Ok(resolved) => resolved,
                        // Keep the complete operator state intact. A
                        // bounded coordinator retry can then execute the
                        // same command once the requested layout exists;
                        // invalid/stale layout likewise cannot consume a
                        // register-prefixed operator halfway through.
                        Err(error) => return Ok(Some(layout_error(error))),
                    };
                    self.pending = Pending::None;
                    let origin = self.cursor;
                    let mut output = self.apply_operator_target_with_jump(
                        document,
                        pending.operator,
                        extent,
                        pending.register,
                        OperatorTarget {
                            repeat: RepeatTarget::Lines,
                            count: selected_line_count,
                            jump_destination: Some(destination),
                        },
                    )?;
                    output.cursor_moved |= self.cursor != origin;
                    if output.cursor_moved || output.document_changed {
                        self.boundary_affinity = BoundaryAffinity::Downstream;
                        self.visual_position = None;
                        self.desired_x = None;
                    }
                    return Ok(Some(output));
                }
            }
            if let Pending::G {
                count, register, ..
            } = self.pending
            {
                if self.mode == Mode::Normal
                    && matches!(key, Key::Char('p' | 'P'))
                    && self.register_is_blockwise(document, register)
                {
                    self.pending = Pending::None;
                    self.requested_register = register;
                    let before = key == Key::Char('P');
                    return self
                        .normal_block_paste(document, context, before, true, count)
                        .map(Some);
                }
                if key == Key::Char('v')
                    && self
                        .last_visual
                        .is_some_and(|memory| memory.mode == Mode::VisualBlock)
                {
                    let pending = self.pending;
                    self.pending = Pending::None;
                    let output = if self.mode == Mode::Normal {
                        self.restore_visual_with_layout(document, context)
                    } else {
                        self.exchange_visual_with_layout(document, context)
                    };
                    if matches!(output.status, CommandStatus::NeedsMoreLayout(_)) {
                        self.pending = pending;
                    }
                    return Ok(Some(output));
                }
                let Some(output) = self.try_g_layout_motion(document, context, key, count) else {
                    return Ok(None);
                };
                self.pending = Pending::None;
                return Ok(Some(output));
            }

            if let Pending::Z {
                count,
                count_explicit,
            } = self.pending
            {
                let horizontal = match key {
                    Key::Char('l') => Some(HorizontalScroll::Columns(
                        count.min(isize::MAX as usize) as isize,
                    )),
                    Key::Char('h') => Some(HorizontalScroll::Columns(
                        -(count.min(isize::MAX as usize) as isize),
                    )),
                    Key::Char('L') => Some(HorizontalScroll::HalfScreens(1)),
                    Key::Char('H') => Some(HorizontalScroll::HalfScreens(-1)),
                    Key::Char('s') => Some(HorizontalScroll::CursorAtStart),
                    Key::Char('e') => Some(HorizontalScroll::CursorAtEnd),
                    _ => None,
                };
                if let Some(scroll) = horizontal {
                    self.pending = Pending::None;
                    return Ok(Some(self.scroll_horizontally(document, context, scroll)));
                }
                // `z<CR>`, `z.` and `z-` also move to the first nonblank.
                let (alignment, first_nonblank) = match key {
                    Key::Char('t') => (ViewportAlignment::Top, false),
                    Key::Char('z') => (ViewportAlignment::Middle, false),
                    Key::Char('b') => (ViewportAlignment::Bottom, false),
                    Key::Enter => (ViewportAlignment::Top, true),
                    Key::Char('.') => (ViewportAlignment::Middle, true),
                    Key::Char('-') => (ViewportAlignment::Bottom, true),
                    _ => return Ok(None),
                };
                self.pending = Pending::None;
                let checkpoint = self.clone();
                let viewport = context.viewport;
                let mut output =
                    self.align_counted_row(document, context, alignment, count, count_explicit);
                if first_nonblank && output.status == CommandStatus::Complete {
                    let lines = document.hard_line_snapshot();
                    let target = self
                        .mode_line_insertion(document, false, true)
                        .unwrap_or_else(|| first_nonblank_document(document, &lines, self.cursor));
                    let target = normalize_normal_cursor_document(document, &lines, target);
                    if target != self.cursor {
                        let old = self.cursor;
                        self.cursor = target;
                        self.boundary_affinity = BoundaryAffinity::Downstream;
                        self.visual_position = None;
                        self.desired_x = None;
                        self.preferred_column = None;
                        // Align the row that now holds the cursor.
                        let aligned = self.align_current_row(context, alignment);
                        if aligned.status != CommandStatus::Complete {
                            *self = checkpoint;
                            context.viewport = viewport;
                            return Ok(Some(aligned));
                        }
                        output.cursor_moved |= old != self.cursor;
                    }
                }
                return Ok(Some(output));
            }
        }

        if self.pending != Pending::None {
            return Ok(None);
        }

        Ok(match self.mode {
            Mode::Normal | Mode::VisualCharacter | Mode::VisualLine => {
                let explicit_count = self.count;
                let count = explicit_count.unwrap_or(1).max(1);
                let output = match key {
                    Key::Char('p' | 'P')
                        if self.mode == Mode::Normal
                            && self.register_is_blockwise(document, self.requested_register) =>
                    {
                        self.count = None;
                        let before = key == Key::Char('P');
                        return self
                            .normal_block_paste(document, context, before, false, count)
                            .map(Some);
                    }
                    Key::Char('.')
                        if self.mode == Mode::Normal && self.repeat_is_visual_block_change() =>
                    {
                        // Counts supplied to a Visual repeat are consumed but
                        // intentionally ignored; the recorded block geometry
                        // and source command application count are authoritative.
                        self.count.take();
                        return self
                            .repeat_visual_block_with_layout(document, context)
                            .map(Some);
                    }
                    Key::Char('.')
                        if self.mode == Mode::Normal
                            && self.repeat_is_blockwise_paste(document) =>
                    {
                        let override_count = self.count.take();
                        return self
                            .repeat_block_paste_with_layout(document, context, override_count)
                            .map(Some);
                    }
                    _ => {
                        let Some(motion) = LayoutNavigation::from_key(key) else {
                            return Ok(None);
                        };
                        self.count = None;
                        self.apply_layout_navigation(document, context, motion, explicit_count)
                    }
                };
                self.requested_register = None;
                Some(output)
            }
            Mode::Insert | Mode::Replace => {
                if matches!(key, Key::Home | Key::End) {
                    return self.handle_edit_mode_key(document, key).map(Some);
                }
                let Some(motion) = (match key {
                    Key::Up => Some(InsertLayoutMotion::Rows(false)),
                    Key::Down => Some(InsertLayoutMotion::Rows(true)),
                    Key::PageUp => Some(InsertLayoutMotion::Screen(ScreenMotion::PageUp)),
                    Key::PageDown => Some(InsertLayoutMotion::Screen(ScreenMotion::PageDown)),
                    _ => None,
                }) else {
                    return Ok(None);
                };
                Some(self.move_in_insert_mode(document, context, motion))
            }
            Mode::VisualBlock => unreachable!("visual block handled above"),
            Mode::CommandLine => None,
        })
    }
}

/// The `z` commands that need layout: row alignment and horizontal scrolling.
pub(super) fn is_layout_z_key(key: Key) -> bool {
    matches!(
        key,
        Key::Char('t' | 'z' | 'b' | '.' | '-' | 'h' | 'l' | 'H' | 'L' | 's' | 'e') | Key::Enter
    )
}
