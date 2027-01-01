//! Edit and submit prompts, including history navigation and search operands.
use super::*;

impl CommandInterpreter {
    pub(super) fn try_handle_controller_only_command_line_key(
        &mut self,
        document: &Document,
        key: Key,
    ) -> Option<CommandOutput> {
        if let Some(output) = self.handle_command_line_register_key(document, key) {
            return Some(output);
        }
        if let Some(output) = self.handle_filename_completion_key(key) {
            return Some(output);
        }
        if key == Key::Enter {
            return None;
        }
        if matches!(key, Key::Escape | Key::Ctrl('c' | 'C' | '['))
            && self.expression_prompt.is_some()
        {
            return Some(self.cancel_expression_register());
        }
        if matches!(key, Key::Ctrl('g' | 'G' | 't' | 'T')) && self.search_options.incsearch {
            return Some(
                self.navigate_incremental_search(document, matches!(key, Key::Ctrl('g' | 'G'))),
            );
        }
        let (key, extend) = match key {
            Key::ModifiedNavigation { key, modifiers } => (key.key(), modifiers & 1 != 0),
            key => (key, false),
        };
        let navigation_anchor = self
            .command_line_state
            .as_ref()
            .map(|state| state.buffer.selection_anchor.unwrap_or(state.buffer.cursor));
        let output = match key {
            Key::Escape => {
                self.mode = self
                    .command_line_state
                    .take()
                    .map_or(Mode::Normal, |state| state.return_mode);
                CommandOutput {
                    status: CommandStatus::Cancelled,
                    mode_changed: true,
                    ..CommandOutput::complete()
                }
            }
            Key::Backspace => {
                if let Some(state) = self.command_line_state.as_mut() {
                    command_line_backspace(&mut state.buffer);
                }
                CommandOutput::pending()
            }
            Key::Delete => {
                if let Some(state) = self.command_line_state.as_mut() {
                    command_line_delete(&mut state.buffer);
                }
                CommandOutput::pending()
            }
            Key::Left => {
                if let Some(state) = self.command_line_state.as_mut() {
                    state.buffer.selection_anchor = None;
                    state.buffer.cursor =
                        previous_grapheme_boundary(&state.buffer.input, state.buffer.cursor)
                            .unwrap_or(0);
                }
                CommandOutput::pending()
            }
            Key::Right => {
                if let Some(state) = self.command_line_state.as_mut() {
                    state.buffer.selection_anchor = None;
                    state.buffer.cursor =
                        next_grapheme_boundary(&state.buffer.input, state.buffer.cursor)
                            .unwrap_or(state.buffer.input.len());
                }
                CommandOutput::pending()
            }
            Key::WordLeft | Key::WordRight => {
                if let Some(state) = self.command_line_state.as_mut() {
                    state.buffer.selection_anchor = None;
                    state.buffer.cursor = if key == Key::WordLeft {
                        move_word_backward(&state.buffer.input, state.buffer.cursor, true, 1)
                    } else {
                        move_word_forward(&state.buffer.input, state.buffer.cursor, true, 1)
                    };
                }
                CommandOutput::pending()
            }
            Key::Home | Key::DocumentStart | Key::ParagraphStart | Key::Ctrl('b' | 'B') => {
                if let Some(state) = self.command_line_state.as_mut() {
                    state.buffer.selection_anchor = None;
                    state.buffer.cursor = 0;
                }
                CommandOutput::pending()
            }
            Key::End
            | Key::DocumentEnd
            | Key::ParagraphEnd
            | Key::NextParagraph
            | Key::Ctrl('e' | 'E') => {
                if let Some(state) = self.command_line_state.as_mut() {
                    state.buffer.selection_anchor = None;
                    state.buffer.cursor = state.buffer.input.len();
                }
                CommandOutput::pending()
            }
            Key::Up | Key::Ctrl('p' | 'P') => {
                self.navigate_command_line_history(true, key == Key::Up);
                CommandOutput::pending()
            }
            Key::Down | Key::Ctrl('n' | 'N') => {
                self.navigate_command_line_history(false, key == Key::Down);
                CommandOutput::pending()
            }
            Key::Ctrl('u' | 'U') => {
                if let Some(state) = self.command_line_state.as_mut() {
                    let cursor = state.buffer.cursor;
                    state.buffer.input.replace_range(..cursor, "");
                    state.buffer.selection_anchor = None;
                    state.buffer.cursor = 0;
                    state.buffer.detach_from_history();
                }
                CommandOutput::pending()
            }
            Key::Ctrl('w' | 'W') => {
                if let Some(state) = self.command_line_state.as_mut() {
                    command_line_delete_word(&mut state.buffer);
                }
                CommandOutput::pending()
            }
            Key::Char(character) => {
                if let Some(state) = self.command_line_state.as_mut() {
                    let mut encoded = [0; 4];
                    state.buffer.insert(character.encode_utf8(&mut encoded));
                }
                CommandOutput::pending()
            }
            _ => CommandOutput::unsupported(format!("command-line key {key:?}")),
        };
        self.invalidate_changed_incremental_navigation();
        if extend
            && matches!(
                key,
                Key::Left
                    | Key::Right
                    | Key::WordLeft
                    | Key::WordRight
                    | Key::Home
                    | Key::End
                    | Key::DocumentStart
                    | Key::DocumentEnd
                    | Key::ParagraphStart
                    | Key::ParagraphEnd
            )
        {
            if let Some(state) = self.command_line_state.as_mut() {
                state.buffer.selection_anchor = navigation_anchor;
            }
        }
        Some(output)
    }

    pub(super) fn enter_search(&mut self, direction: SearchDirection, count: usize) {
        let kind = match direction {
            SearchDirection::Forward => CommandLineKind::SearchForward,
            SearchDirection::Backward => CommandLineKind::SearchBackward,
        };
        self.enter_command_line(kind);
        self.command_line_state
            .as_mut()
            .expect("enter_command_line installs command-line state")
            .count = count.max(1);
    }

    pub(super) fn enter_operator_search(
        &mut self,
        direction: SearchDirection,
        operator: PendingOperator,
    ) {
        self.enter_search(direction, 1);
        self.command_line_state
            .as_mut()
            .expect("enter_search installs a command-line state")
            .operator = Some(operator);
    }

    pub(super) fn enter_visual_ex(&mut self, document: &Document) -> CommandOutput {
        let (anchor, active) = if self.mode == Mode::VisualBlock {
            let Some(memory) = self.visual_block_memory() else {
                return CommandOutput::unsupported("Visual Block has no resolved selection");
            };
            (memory.anchor, memory.active)
        } else {
            (self.visual_anchor.unwrap_or(self.cursor), self.cursor)
        };
        let Some(_) = document.hard_line_at_offset(anchor.min(active)) else {
            return CommandOutput::unsupported("Visual selection has no starting hard line");
        };
        let Some(_) = document.hard_line_at_offset(anchor.max(active)) else {
            return CommandOutput::unsupported("Visual selection has no ending hard line");
        };
        // Keep the exact selected line units before leaving Visual. A later
        // resize must not inflate the range to a newly wrapped paragraph.
        let anchor_position = VisualPosition {
            text_offset: anchor,
            affinity: BoundaryAffinity::Downstream,
        };
        let active_position = self
            .visual_position
            .filter(|position| position.text_offset == active || active == self.cursor)
            .unwrap_or(VisualPosition {
                text_offset: active,
                affinity: self.boundary_affinity,
            });
        let retained =
            match self.capture_visual_ex_range(document, anchor_position, active_position) {
                Ok(range) => range,
                Err(ex_addresses::ExAddressResolutionError::Execute(error)) => {
                    return ex_global::ex_error(error)
                }
                Err(ex_addresses::ExAddressResolutionError::Layout(error)) => {
                    return layout_error(error)
                }
            };
        if self.mode == Mode::VisualBlock {
            self.leave_visual_block();
        } else {
            self.leave_visual();
        }
        self.enter_command_line(CommandLineKind::Ex);
        let state = self.command_line_state.as_mut().unwrap();
        state.buffer.set("'<,'>".into());
        state.retained_visual_range = Some(std::sync::Arc::new(retained));
        CommandOutput {
            mode_changed: true,
            ..CommandOutput::pending()
        }
    }

    pub(super) fn enter_command_line(&mut self, kind: CommandLineKind) {
        let return_mode = self.mode;
        let requested_register = self.requested_register;
        self.mode = Mode::CommandLine;
        self.command_line_state = Some(CommandLineState {
            kind,
            buffer: CommandLineBuffer::default(),
            register_insert: None,
            return_mode,
            count: 1,
            operator: None,
            retained_visual_range: None,
            incremental_navigation: Vec::new(),
            incremental_navigation_input: None,
        });
        self.clear_pending();
        self.requested_register = requested_register;
    }

    pub(super) fn submit_command_line(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandOutput, DocumentError> {
        let Some(state) = self.command_line_state.take() else {
            return Ok(CommandOutput::unsupported("command line"));
        };
        self.mode = state.return_mode;
        match state.kind {
            CommandLineKind::Expression => {
                self.submit_expression_register(document, state.buffer.input)
            }
            CommandLineKind::SearchForward | CommandLineKind::SearchBackward => {
                let direction = match state.kind {
                    CommandLineKind::SearchForward => SearchDirection::Forward,
                    CommandLineKind::SearchBackward => SearchDirection::Backward,
                    CommandLineKind::Ex | CommandLineKind::Expression => unreachable!(),
                };
                let navigation = self.incremental_navigation(&state).to_vec();
                let entered = state.buffer.input;
                let pattern = if entered.is_empty() {
                    self.last_search
                        .as_ref()
                        .map(|(_, pattern)| pattern.clone())
                        .unwrap_or_default()
                } else {
                    entered
                };
                if pattern.is_empty() {
                    return Ok(CommandOutput {
                        status: CommandStatus::Error("no previous search".into()),
                        mode_changed: true,
                        ..CommandOutput::complete()
                    });
                }
                let origin = self.cursor;
                let mut output = if let Some(operator) = state.operator {
                    self.execute_operator_search(
                        document,
                        operator,
                        OperatorSearch {
                            direction,
                            pattern: pattern.clone(),
                            navigation: navigation.clone(),
                        },
                    )?
                } else {
                    self.search_pattern_navigated(
                        document,
                        direction,
                        &pattern,
                        state.count,
                        &navigation,
                    )
                };
                output.mode_changed = true;
                if !matches!(output.status, CommandStatus::Error(_))
                    && (state.operator.is_none()
                        || matches!(output.status, CommandStatus::Complete))
                {
                    push_history(
                        &mut self.search_history,
                        pattern.clone(),
                        self.vim_options.number("history") as usize,
                    );
                    self.last_search = Some((direction, pattern));
                }
                Ok(if state.operator.is_some() {
                    output
                } else {
                    self.record_successful_jump(document, origin, output)
                })
            }
            CommandLineKind::Ex => {
                if let Some(action) = self.script_action.take() {
                    // A host command or editor action from a running script.
                    let output = self.execute_script_action(
                        document,
                        action.clone(),
                        state.retained_visual_range.as_deref(),
                    );
                    if matches!(output.status, CommandStatus::NeedsMoreLayout(_)) {
                        self.script_action = Some(action);
                        self.mode = Mode::CommandLine;
                        self.command_line_state = Some(state);
                    }
                    return Ok(output);
                }
                let command = state.buffer.input.clone();
                if command.is_empty() {
                    return Ok(CommandOutput {
                        mode_changed: true,
                        ..CommandOutput::complete()
                    });
                }
                let previous_last_command = self.last_command_line.clone();
                if self.global_replay_depth == 0 {
                    self.last_command_line = Some(command.clone());
                }
                let mut output =
                    self.submit_ex_line(document, &command, state.retained_visual_range.clone());
                if self
                    .pending_replay
                    .as_ref()
                    .is_some_and(|plan| matches!(plan, ReplayPlan::Script(_)))
                {
                    // The coordinator adds history when the script succeeds.
                    return Ok(output);
                }
                scripting::surface_error_text(&mut output);
                if matches!(output.status, CommandStatus::NeedsMoreLayout(_)) {
                    self.last_command_line = previous_last_command;
                    self.mode = Mode::CommandLine;
                    self.command_line_state = Some(state);
                    return Ok(output);
                }
                if self.global_replay_depth == 0
                    && !matches!(
                        output.status,
                        CommandStatus::Error(_) | CommandStatus::ExError(_)
                    )
                {
                    push_history(
                        &mut self.ex_history,
                        command,
                        self.vim_options.number("history") as usize,
                    );
                }
                Ok(output)
            }
        }
    }

    fn navigate_command_line_history(&mut self, older: bool, filtered: bool) {
        let Some(state) = self.command_line_state.as_mut() else {
            return;
        };
        let history = match state.kind {
            CommandLineKind::Ex => &self.ex_history,
            CommandLineKind::Expression => &self.expression_history,
            CommandLineKind::SearchForward | CommandLineKind::SearchBackward => {
                &self.search_history
            }
        };
        navigate_history(&mut state.buffer, history, older, filtered);
    }
}

pub(super) fn push_history(history: &mut Vec<String>, entry: String, limit: usize) {
    if limit == 0 {
        history.clear();
        return;
    }
    if let Some(index) = history.iter().position(|old| old == &entry) {
        history.remove(index);
    }
    history.push(entry);
    let remove = history.len().saturating_sub(limit);
    history.drain(..remove);
}

fn navigate_history(
    buffer: &mut CommandLineBuffer,
    history: &[String],
    older: bool,
    filtered: bool,
) {
    if history.is_empty() {
        return;
    }
    if buffer.history_prefix.is_none() {
        buffer.draft = buffer.input.clone();
        buffer.history_prefix = Some(buffer.input[..buffer.cursor].to_owned());
    }
    let matches = |index: &usize| {
        !filtered
            || history[*index].starts_with(buffer.history_prefix.as_deref().unwrap_or_default())
    };
    let next = if older {
        (0..buffer.history_index.unwrap_or(history.len()))
            .rev()
            .find(matches)
    } else if let Some(index) = buffer.history_index {
        ((index + 1)..history.len()).find(matches)
    } else {
        return;
    };
    let Some(next) = next else {
        if !older {
            buffer.history_index = None;
            buffer.set(buffer.draft.clone());
        }
        return;
    };
    buffer.history_index = Some(next);
    buffer.set(history[next].clone());
}

fn command_line_backspace(buffer: &mut CommandLineBuffer) {
    if buffer.delete_selection() {
        return;
    }
    let Some(previous) = previous_grapheme_boundary(&buffer.input, buffer.cursor) else {
        return;
    };
    buffer.input.replace_range(previous..buffer.cursor, "");
    buffer.cursor = previous;
    buffer.detach_from_history();
}

fn command_line_delete(buffer: &mut CommandLineBuffer) {
    if buffer.delete_selection() {
        return;
    }
    let Some(next) = next_grapheme_boundary(&buffer.input, buffer.cursor) else {
        return;
    };
    buffer.input.replace_range(buffer.cursor..next, "");
    buffer.detach_from_history();
}

fn command_line_delete_word(buffer: &mut CommandLineBuffer) {
    if buffer.delete_selection() {
        return;
    }
    let mut start = buffer.cursor;
    while let Some(previous) = previous_grapheme_boundary(&buffer.input, start) {
        if !buffer.input[previous..start]
            .chars()
            .all(char::is_whitespace)
        {
            break;
        }
        start = previous;
    }
    while let Some(previous) = previous_grapheme_boundary(&buffer.input, start) {
        if buffer.input[previous..start]
            .chars()
            .all(char::is_whitespace)
        {
            break;
        }
        start = previous;
    }
    if start != buffer.cursor {
        buffer.input.replace_range(start..buffer.cursor, "");
        buffer.cursor = start;
        buffer.detach_from_history();
    }
}
