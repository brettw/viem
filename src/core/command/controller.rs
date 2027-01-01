//! Handle keys that can change interpreter state without editing the document.
use super::layout_input::is_layout_z_key;
use super::navigation::info_message;
use super::operator_motion::operator_search_command;
use super::*;

/// Decode before taking a Visual Block checkpoint. Unsupported keys cannot
/// move a corner and should not copy the interpreter's history.
pub(super) enum LogicalMotion {
    Move(Motion, usize),
    Jump(Motion, usize),
    Home,
    DocumentEdge {
        end: bool,
    },
    Find(FindState, usize),
    JumpMark {
        name: char,
        linewise: bool,
    },
    RepeatFind {
        opposite: bool,
        count: usize,
    },
    RepeatSearch {
        opposite: bool,
        count: usize,
    },
    NavigateJump {
        newer: bool,
        count: usize,
    },
    SearchWord {
        forward: bool,
        whole_word: bool,
        count: usize,
    },
    MatchPair,
    Percentage(usize),
    PhysicalLine(usize),
    LogicalLine(usize),
    LastLine,
}

impl LogicalMotion {
    pub(super) fn from_key(key: Key, explicit_count: Option<usize>) -> Option<Self> {
        let count = explicit_count.unwrap_or(1).max(1);
        Some(match key {
            Key::Char(';' | ',') => Self::RepeatFind {
                opposite: key == Key::Char(','),
                count,
            },
            Key::Char('n' | 'N') => Self::RepeatSearch {
                opposite: key == Key::Char('N'),
                count,
            },
            Key::Ctrl('o' | 'O') => Self::NavigateJump {
                newer: false,
                count,
            },
            Key::Ctrl('i' | 'I') => Self::NavigateJump { newer: true, count },
            Key::Char('+') | Key::Enter => Self::Move(Motion::LineOffsetFirstNonBlank(1), count),
            Key::Char('-') => Self::Move(Motion::LineOffsetFirstNonBlank(-1), count),
            Key::Char('0') => Self::Move(Motion::LineStart, 1),
            Key::Char('^') => Self::Move(Motion::FirstNonBlank, 1),
            Key::Home => Self::Home,
            Key::Char('$') | Key::End => Self::Move(Motion::LineEnd, count),
            Key::Char('|') => Self::Move(Motion::Column(count), 1),
            Key::Char('w' | 'W') => Self::Move(Motion::WordForward(key == Key::Char('W')), count),
            Key::Char('e' | 'E') => Self::Move(Motion::WordEnd(key == Key::Char('E')), count),
            Key::Char('b' | 'B') => Self::Move(Motion::WordBackward(key == Key::Char('B')), count),
            Key::Char('(' | ')') => Self::Jump(Motion::Sentence(key == Key::Char(')')), count),
            Key::Char('{' | '}') => Self::Jump(Motion::Paragraph(key == Key::Char('}')), count),
            Key::Char('%') => explicit_count.map_or(Self::MatchPair, Self::Percentage),
            Key::Char('*' | '#') => Self::SearchWord {
                forward: key == Key::Char('*'),
                whole_word: true,
                count,
            },
            Key::Char('G') => explicit_count.map_or(Self::LastLine, Self::PhysicalLine),
            _ => return None,
        })
    }

    pub(super) fn from_g_key(key: Key, count: usize, count_explicit: bool) -> Option<Self> {
        Some(match key {
            Key::Char('g') if count_explicit => Self::PhysicalLine(count),
            Key::Char('g') => Self::LogicalLine(count),
            Key::Char('e' | 'E') => {
                Self::Move(Motion::WordEndBackward(key == Key::Char('E')), count)
            }
            Key::Char('_') => Self::Move(Motion::LastNonBlank, count),
            Key::Char('*' | '#') => Self::SearchWord {
                forward: key == Key::Char('*'),
                whole_word: false,
                count,
            },
            _ => return None,
        })
    }
}

impl CommandInterpreter {
    pub(super) fn resolved_clipboard_copy_key(&self, key: Key) -> Key {
        let active = self.requested_register == Some('*') && self.pending == Pending::None
            || matches!(
                self.pending,
                Pending::Operator(PendingOperator {
                    operator: Operator::Yank,
                    register: Some('*'),
                    ..
                })
            );
        if key == Key::Char('c')
            && active
            && !self.register_pending
            && matches!(
                self.mode,
                Mode::Normal | Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
            )
        {
            Key::Char('y')
        } else {
            key
        }
    }

    pub(super) fn clipboard_copy_alias_key(&mut self, key: Key) -> Key {
        let resolved = self.resolved_clipboard_copy_key(key);
        if resolved != key {
            self.clipboard_copy_as_seen = true;
        }
        resolved
    }

    pub(super) fn try_handle_controller_only_key(
        &mut self,
        document: &Document,
        key: Key,
    ) -> Option<CommandOutput> {
        let key = self.normalized_input_key(key);
        if self.handles_literal_input(&InputEvent::Key(key)) {
            return None;
        }
        if let Some(output) = self.cancel_register_operand(key) {
            return Some(output);
        }
        if let Some(output) = self.try_handle_window_key(document, key) {
            return Some(output);
        }
        let key = self.clipboard_copy_alias_key(key);
        if matches!(key, Key::DocumentStart | Key::DocumentEnd)
            && matches!(
                self.mode,
                Mode::Normal | Mode::VisualCharacter | Mode::VisualLine
            )
            && self.pending == Pending::None
            && !self.register_pending
        {
            return Some(self.move_to_document_edge(document, key == Key::DocumentEnd));
        }
        match self.mode {
            Mode::CommandLine => self.try_handle_controller_only_command_line_key(document, key),
            Mode::Normal => self.try_handle_controller_only_normal_key(document, key),
            Mode::VisualCharacter | Mode::VisualLine => {
                self.try_handle_controller_only_visual_key(document, key)
            }
            Mode::Insert | Mode::Replace | Mode::VisualBlock => None,
        }
    }

    fn try_handle_controller_only_normal_key(
        &mut self,
        document: &Document,
        key: Key,
    ) -> Option<CommandOutput> {
        if key == Key::Escape {
            self.clear_pending();
            return Some(CommandOutput {
                status: CommandStatus::Cancelled,
                ..CommandOutput::complete()
            });
        }

        if self.register_pending {
            return Some(self.finish_register_operand(key));
        }

        match self.pending {
            Pending::G {
                count,
                count_explicit,
                register,
            } => {
                if let Some(operator) = Operator::from_g_key(key) {
                    self.requested_register = register;
                    self.start_operator(operator, count, count_explicit);
                    return Some(CommandOutput::pending());
                }
                let output = match key {
                    Key::Char('v') => self.restore_visual(document),
                    Key::Char('a') => info_message(normal_info::character_report(
                        &self.grapheme_at_cursor(document),
                    )),
                    Key::Char('8') => {
                        info_message(normal_info::utf8_report(&self.grapheme_at_cursor(document)))
                    }
                    Key::Char('o') => self.goto_byte(document, count),
                    Key::Char('M') => {
                        self.move_to_line_percent(document, count_explicit.then_some(count))
                    }
                    Key::Char(command @ ('n' | 'N')) => {
                        self.select_search_match(document, command == 'n', count)
                    }
                    Key::Char(command @ (';' | ',')) => {
                        self.move_in_change_list(document, command == ',', count)
                    }
                    _ => self.apply_logical_motion(
                        document,
                        LogicalMotion::from_g_key(key, count, count_explicit)?,
                    ),
                };
                self.pending = Pending::None;
                return Some(output);
            }
            Pending::SaveQuit => {
                self.clear_pending();
                return Some(match key {
                    Key::Char('Z') if self.native_requests_blocked => {
                        scripting::native_request_error()
                    }
                    Key::Char('Z') if document.is_read_only() => CommandOutput {
                        status: CommandStatus::ExError(ExCommandError::Execute(
                            ExExecuteError::ReadOnly,
                        )),
                        ..CommandOutput::complete()
                    },
                    Key::Char('Z') => {
                        let mut outcome = ExOutcome::default();
                        outcome.frontend_requests.push(ExFrontendRequest::File(
                            ex_execute::ExFileRequest::WriteQuit {
                                path: None,
                                force: false,
                                range: None,
                            },
                        ));
                        CommandOutput {
                            ex_outcome: Some(outcome),
                            ..CommandOutput::complete()
                        }
                    }
                    Key::Char('Q') if self.native_requests_blocked => {
                        scripting::native_request_error()
                    }
                    Key::Char('Q') => {
                        let mut outcome = ExOutcome::default();
                        outcome.frontend_requests.push(ExFrontendRequest::File(
                            ex_execute::ExFileRequest::Quit { force: true },
                        ));
                        CommandOutput {
                            ex_outcome: Some(outcome),
                            ..CommandOutput::complete()
                        }
                    }
                    _ => CommandOutput::unsupported(format!("Z{key:?}")),
                });
            }
            Pending::Z { .. } => {
                if is_layout_z_key(key) {
                    return None;
                }
                self.pending = Pending::None;
                return Some(CommandOutput::unsupported(format!("z{key:?}")));
            }
            Pending::Operator(mut pending) => {
                if let Key::Char(digit @ '1'..='9') = key {
                    return Some(self.push_count_digit(Some(pending), digit));
                }
                if key == Key::Char('0') && pending.motion_count.is_some() {
                    return Some(self.push_count_digit(Some(pending), '0'));
                }
                if key == Key::Char('g') && !pending.g_prefix {
                    pending.g_prefix = true;
                    self.pending = Pending::Operator(pending);
                    return Some(CommandOutput::pending());
                }
                if !pending.g_prefix {
                    if let Key::Char(scope @ ('i' | 'a')) = key {
                        self.pending = Pending::TextObject {
                            operator: pending,
                            scope: if scope == 'i' {
                                TextObjectScope::Inner
                            } else {
                                TextObjectScope::Around
                            },
                        };
                        return Some(CommandOutput::pending());
                    }
                    if let Key::Char(command @ ('f' | 'F' | 't' | 'T')) = key {
                        self.pending = Pending::OperatorFind {
                            operator: pending,
                            forward: matches!(command, 'f' | 't'),
                            till: matches!(command, 't' | 'T'),
                        };
                        return Some(CommandOutput::pending());
                    }
                    if let Key::Char(command @ ('`' | '\'')) = key {
                        self.pending = Pending::OperatorMark {
                            operator: pending,
                            linewise: command == '\'',
                        };
                        return Some(CommandOutput::pending());
                    }
                    if let Key::Char(command @ ('[' | ']')) = key {
                        self.pending = Pending::OperatorBracket {
                            operator: pending,
                            forward: command == ']',
                        };
                        return Some(CommandOutput::pending());
                    }
                    // g?? doubles the Rot13 operator.
                    if let Some(command) = operator_search_command(key, pending.operator) {
                        self.enter_operator_search(
                            if command == '/' {
                                SearchDirection::Forward
                            } else {
                                SearchDirection::Backward
                            },
                            pending,
                        );
                        return Some(CommandOutput {
                            mode_changed: true,
                            ..CommandOutput::pending()
                        });
                    }
                }
                return None;
            }
            Pending::Find { .. } | Pending::JumpMark { .. } => {
                return Some(self.finish_motion_operand(document, key, None));
            }
            Pending::Window { .. } => unreachable!("window prefix handled before mode dispatch"),
            Pending::Bracket { forward, count } => {
                self.pending = Pending::None;
                return Some(self.move_bracket(document, forward, key, count));
            }
            Pending::SetMark => return Some(self.finish_set_mark(key)),
            Pending::MacroRecord => {
                self.pending = Pending::None;
                return Some(match key {
                    Key::Char(name @ 'a'..='z') => {
                        self.recording = Some((name, Vec::new()));
                        CommandOutput::complete()
                    }
                    Key::Char(name @ 'A'..='Z') => {
                        let normalized = name.to_ascii_lowercase();
                        let existing = self.registers.macro_events(normalized).unwrap_or_default();
                        self.recording = Some((normalized, existing));
                        CommandOutput::complete()
                    }
                    _ => CommandOutput::unsupported("macro register expects a-z or A-Z"),
                });
            }
            Pending::None => {}
            Pending::ReplaceCharacter { .. }
            | Pending::ReplaceVisual
            | Pending::ReplaceVisualBlock
            | Pending::OperatorFind { .. }
            | Pending::OperatorBracket { .. }
            | Pending::OperatorMark { .. }
            | Pending::TextObject { .. }
            | Pending::VisualTextObject { .. }
            | Pending::MacroPlay { .. } => return None,
        }

        if let Some(output) = self.consume_count_key(key) {
            return Some(output);
        }

        self.try_handle_controller_only_normal_action(document, key)
    }

    fn try_handle_controller_only_normal_action(
        &mut self,
        document: &Document,
        key: Key,
    ) -> Option<CommandOutput> {
        let explicit_count = self.count.take();
        let count = explicit_count.unwrap_or(1).max(1);
        let output = match key {
            Key::Char('g') => {
                let register = self.requested_register.take();
                self.pending = Pending::G {
                    count,
                    count_explicit: explicit_count.is_some(),
                    register,
                };
                CommandOutput::pending()
            }
            Key::Char('Z') => {
                self.requested_register = None;
                self.pending = Pending::SaveQuit;
                CommandOutput::pending()
            }
            Key::Char(character @ ('d' | 'c' | 'y' | '>' | '<' | '=')) => {
                self.start_operator(
                    match character {
                        'd' => Operator::Delete,
                        'c' => Operator::Change,
                        'y' => Operator::Yank,
                        '>' => Operator::Indent,
                        '<' => Operator::Outdent,
                        '=' => Operator::Reindent,
                        _ => unreachable!(),
                    },
                    count,
                    explicit_count.is_some(),
                );
                CommandOutput::pending()
            }
            Key::Char('r') => {
                let register = self.requested_register.take();
                self.pending = Pending::ReplaceCharacter { count, register };
                CommandOutput::pending()
            }
            Key::Char(':') => {
                self.enter_command_line(CommandLineKind::Ex);
                CommandOutput {
                    mode_changed: true,
                    ..CommandOutput::pending()
                }
            }
            Key::Char('v') => self.enter_visual(
                document,
                Mode::VisualCharacter,
                count,
                explicit_count.is_some(),
            ),
            Key::Char('V') => {
                self.enter_visual(document, Mode::VisualLine, count, explicit_count.is_some())
            }
            Key::Char('m') => {
                self.pending = Pending::SetMark;
                CommandOutput::pending()
            }
            Key::Char('q') => {
                if let Some((name, events)) = self.recording.take() {
                    self.registers.set_macro(name, events);
                    CommandOutput::complete()
                } else {
                    self.pending = Pending::MacroRecord;
                    CommandOutput::pending()
                }
            }
            Key::Char('@') => {
                self.pending = Pending::MacroPlay { count };
                CommandOutput::pending()
            }
            Key::Ctrl('g' | 'G') => info_message(self.file_report(document)),
            // CTRL-^ (CTRL-6 on most keyboards). Viem has no buffer numbers
            // for a count to name.
            Key::Ctrl('^' | '6') => match explicit_count {
                Some(count) => CommandOutput {
                    status: CommandStatus::Error(format!("E86: Buffer {count} does not exist")),
                    ..CommandOutput::complete()
                },
                None if self.native_requests_blocked => scripting::native_request_error(),
                None => {
                    let mut outcome = ExOutcome::default();
                    outcome.frontend_requests.push(ExFrontendRequest::File(
                        ex_execute::ExFileRequest::EditAlternate { force: false },
                    ));
                    CommandOutput {
                        ex_outcome: Some(outcome),
                        ..CommandOutput::complete()
                    }
                }
            },
            // Native frontends draw every published state; there is no
            // stale screen for CTRL-L to repaint.
            Key::Ctrl('l' | 'L') => CommandOutput::complete(),
            Key::Char('h') | Key::Backspace => {
                self.move_cursor(document, self.horizontal_key_motion(key), count)
            }
            _ => match self.controller_only_shared_action(document, key, explicit_count, count) {
                Some(output) => output,
                None => {
                    self.count = explicit_count;
                    return None;
                }
            },
        };
        Some(output)
    }

    fn try_handle_controller_only_visual_key(
        &mut self,
        document: &Document,
        key: Key,
    ) -> Option<CommandOutput> {
        if key == Key::Escape && self.visual_command_is_pending() {
            self.clear_pending();
            return Some(CommandOutput {
                status: CommandStatus::Cancelled,
                ..CommandOutput::complete()
            });
        }
        if key == Key::Escape {
            self.leave_visual();
            return Some(CommandOutput {
                status: CommandStatus::Cancelled,
                mode_changed: true,
                ..CommandOutput::complete()
            });
        }
        if self.register_pending {
            return Some(self.finish_register_operand(key));
        }

        match self.pending {
            Pending::Find { .. } | Pending::JumpMark { .. } => {
                return Some(self.finish_motion_operand(document, key, None));
            }
            Pending::G {
                count,
                count_explicit,
                ..
            } => {
                let output = match key {
                    Key::Char('v') => self.exchange_visual(document),
                    Key::Char('o') => self.goto_byte(document, count),
                    Key::Char('M') => {
                        self.move_to_line_percent(document, count_explicit.then_some(count))
                    }
                    Key::Char(command @ ('n' | 'N')) => {
                        self.select_search_match(document, command == 'n', count)
                    }
                    _ => self.apply_logical_motion(
                        document,
                        LogicalMotion::from_g_key(key, count, count_explicit)?,
                    ),
                };
                self.pending = Pending::None;
                return Some(output);
            }
            Pending::Window { .. } => unreachable!("window prefix handled before mode dispatch"),
            Pending::VisualTextObject { scope, count } => {
                self.pending = Pending::None;
                return Some(match key {
                    Key::Char(key) => self.select_visual_text_object(document, scope, key, count),
                    _ => CommandOutput::unsupported("text object expects a key"),
                });
            }
            Pending::Bracket { forward, count } => {
                self.pending = Pending::None;
                return Some(self.move_bracket(document, forward, key, count));
            }
            Pending::SetMark => return Some(self.finish_set_mark(key)),
            Pending::None => {}
            _ => return None,
        }

        if (key == Key::Char('v') && self.mode == Mode::VisualCharacter)
            || (key == Key::Char('V') && self.mode == Mode::VisualLine)
        {
            self.leave_visual();
            return Some(CommandOutput {
                status: CommandStatus::Cancelled,
                mode_changed: true,
                ..CommandOutput::complete()
            });
        }
        if let Some(output) = self.consume_count_key(key) {
            return Some(output);
        }

        self.try_handle_controller_only_visual_action(document, key)
    }

    pub(super) fn try_handle_controller_only_visual_action(
        &mut self,
        document: &Document,
        key: Key,
    ) -> Option<CommandOutput> {
        let explicit_count = self.count.take();
        let count = explicit_count.unwrap_or(1).max(1);
        let output = match key {
            Key::Char('m') => {
                self.pending = Pending::SetMark;
                CommandOutput::pending()
            }
            Key::Char(':') => self.enter_visual_ex(document),
            Key::Char('g') => {
                self.pending = Pending::G {
                    count,
                    count_explicit: explicit_count.is_some(),
                    register: None,
                };
                CommandOutput::pending()
            }
            Key::Char(scope @ ('i' | 'a')) => {
                self.pending = Pending::VisualTextObject {
                    scope: if scope == 'i' {
                        TextObjectScope::Inner
                    } else {
                        TextObjectScope::Around
                    },
                    count,
                };
                CommandOutput::pending()
            }
            Key::Char('o' | 'O') => {
                self.swap_visual_ends(document);
                CommandOutput {
                    cursor_moved: true,
                    ..CommandOutput::complete()
                }
            }
            Key::Char('v') => {
                self.mode = Mode::VisualCharacter;
                CommandOutput {
                    mode_changed: true,
                    ..CommandOutput::complete()
                }
            }
            Key::Char('V') => {
                self.mode = Mode::VisualLine;
                CommandOutput {
                    mode_changed: true,
                    ..CommandOutput::complete()
                }
            }
            Key::Char('r') => {
                self.pending = Pending::ReplaceVisual;
                CommandOutput::pending()
            }
            Key::Char('h') => self.move_cursor(document, Motion::Horizontal(-1), count),
            Key::Ctrl('l' | 'L') => CommandOutput::complete(),
            _ => match self.controller_only_shared_action(document, key, explicit_count, count) {
                Some(output) => output,
                None => {
                    self.count = explicit_count;
                    return None;
                }
            },
        };
        Some(output)
    }

    /// Pending commands, searches and motions that Normal and characterwise
    /// Visual handle identically without mutating the document.
    fn controller_only_shared_action(
        &mut self,
        document: &Document,
        key: Key,
        explicit_count: Option<usize>,
        count: usize,
    ) -> Option<CommandOutput> {
        Some(match key {
            Key::Char('"') => {
                self.count = explicit_count;
                self.register_pending = true;
                CommandOutput::pending()
            }
            Key::Ctrl('w') => {
                self.pending = Pending::Window {
                    count: explicit_count,
                };
                CommandOutput::pending()
            }
            Key::Char(command @ ('[' | ']')) => {
                self.pending = Pending::Bracket {
                    forward: command == ']',
                    count,
                };
                CommandOutput::pending()
            }
            Key::Left => self.move_cursor(document, Motion::ArrowHorizontal(-1), count),
            Key::Right => self.move_cursor(document, Motion::ArrowHorizontal(1), count),
            Key::Char('l') | Key::Char(' ') => {
                self.move_cursor(document, self.horizontal_key_motion(key), count)
            }
            Key::Char('j') | Key::Down => self.move_cursor(document, Motion::Vertical(1), count),
            Key::Char('k') | Key::Up => self.move_cursor(document, Motion::Vertical(-1), count),
            _ => {
                if let Some(output) = self.try_motion_prefix(key, explicit_count) {
                    return Some(output);
                }
                self.apply_logical_motion(document, LogicalMotion::from_key(key, explicit_count)?)
            }
        })
    }

    pub(super) fn finish_register_operand(&mut self, key: Key) -> CommandOutput {
        self.register_pending = false;
        match key {
            Key::Char('=') => self.begin_expression_register(None),
            Key::Char(name) if is_valid_register(name) => {
                self.requested_register = Some(name);
                CommandOutput::pending()
            }
            _ => {
                self.requested_register = None;
                CommandOutput::unsupported("invalid register")
            }
        }
    }

    pub(super) fn finish_motion_operand(
        &mut self,
        document: &Document,
        key: Key,
        block: Option<&LayoutCommandContext<'_>>,
    ) -> CommandOutput {
        let motion = match (self.pending, key) {
            (
                Pending::Find {
                    forward,
                    till,
                    count,
                },
                Key::Char(character),
            ) => LogicalMotion::Find(
                FindState {
                    needle: character.to_string(),
                    forward,
                    till,
                },
                count,
            ),
            (Pending::JumpMark { linewise }, Key::Char(name)) if marks::valid_mark(name) => {
                LogicalMotion::JumpMark { name, linewise }
            }
            (pending, _) => {
                self.pending = Pending::None;
                return CommandOutput::unsupported(match pending {
                    Pending::Find { .. } => "find expects text",
                    Pending::JumpMark { .. } => "invalid mark name",
                    _ => unreachable!("expected a find or mark operand"),
                });
            }
        };
        match block {
            Some(context) => self.apply_visual_block_logical_motion(document, context, motion),
            None => self.apply_logical_motion(document, motion),
        }
    }

    /// Zero starts a motion unless a count has already begun.
    pub(super) fn consume_count_key(&mut self, key: Key) -> Option<CommandOutput> {
        match key {
            Key::Char(digit @ '1'..='9') => Some(self.push_count(digit)),
            Key::Char('0') if self.count.is_some() => Some(self.push_count('0')),
            _ => self.finish_overflowed_count(),
        }
    }

    pub(super) fn try_motion_prefix(
        &mut self,
        key: Key,
        explicit_count: Option<usize>,
    ) -> Option<CommandOutput> {
        let count = explicit_count.unwrap_or(1).max(1);
        Some(match key {
            Key::Char('z') => {
                self.pending = Pending::Z {
                    count,
                    count_explicit: explicit_count.is_some(),
                };
                CommandOutput::pending()
            }
            Key::Char(command @ ('f' | 'F' | 't' | 'T')) => {
                self.pending = Pending::Find {
                    forward: matches!(command, 'f' | 't'),
                    till: matches!(command, 't' | 'T'),
                    count,
                };
                CommandOutput::pending()
            }
            Key::Char('/' | '?') => {
                let direction = if key == Key::Char('/') {
                    SearchDirection::Forward
                } else {
                    SearchDirection::Backward
                };
                self.enter_search(direction, count);
                CommandOutput {
                    mode_changed: true,
                    ..CommandOutput::pending()
                }
            }
            Key::Char('`' | '\'') => {
                self.pending = Pending::JumpMark {
                    linewise: key == Key::Char('\''),
                };
                CommandOutput::pending()
            }
            _ => return None,
        })
    }

    pub(super) fn apply_logical_motion(
        &mut self,
        document: &Document,
        motion: LogicalMotion,
    ) -> CommandOutput {
        use LogicalMotion::*;
        match motion {
            Move(motion, count) => self.move_cursor(document, motion, count),
            Jump(motion, count) => self.move_cursor_as_jump(document, motion, count),
            Home => self.move_cursor(document, self.home_motion(document), 1),
            DocumentEdge { end } => self.move_to_document_edge(document, end),
            Find(find, count) => {
                self.pending = Pending::None;
                self.execute_find(document, find, count, true)
            }
            JumpMark { name, linewise } => {
                self.pending = Pending::None;
                self.jump_to_mark(document, name, linewise)
            }
            RepeatFind { opposite, count } => self.repeat_find(document, opposite, count),
            RepeatSearch { opposite, count } => self.repeat_search(document, opposite, count),
            NavigateJump { newer, count } => self.navigate_jump(document, newer, count),
            SearchWord {
                forward,
                whole_word,
                count,
            } => self.search_word_at_cursor(document, forward, whole_word, count),
            MatchPair => self.match_pair_motion(document),
            Percentage(percent) => match physical_percentage_line(document, percent) {
                Some(line) => self.goto_physical_line(document, line),
                None => invalid_percentage(percent),
            },
            PhysicalLine(line) => self.goto_physical_line(document, line),
            LogicalLine(line) => self.goto_line(document, line),
            LastLine => self.goto_line(document, document.line_count()),
        }
    }

    pub(super) fn push_count(&mut self, digit: char) -> CommandOutput {
        self.push_count_digit(None, digit)
    }

    fn push_count_digit(
        &mut self,
        operator: Option<PendingOperator>,
        digit: char,
    ) -> CommandOutput {
        if self.count_overflowed {
            return CommandOutput::count_error(CountError::Overflow);
        }
        let current = match operator {
            Some(pending) => pending.motion_count,
            None => self.count,
        };
        match push_decimal(current, digit) {
            Ok(count) => {
                if let Some(mut pending) = operator {
                    pending.motion_count = Some(count);
                    self.pending = Pending::Operator(pending);
                } else {
                    self.count = Some(count);
                }
                CommandOutput::pending()
            }
            Err(error) => {
                self.clear_pending();
                self.count_overflowed = true;
                CommandOutput::count_error(error)
            }
        }
    }

    pub(super) fn finish_overflowed_count(&mut self) -> Option<CommandOutput> {
        if !self.count_overflowed {
            return None;
        }
        self.clear_pending();
        Some(CommandOutput::count_error(CountError::Overflow))
    }

    pub(super) fn visual_command_is_pending(&self) -> bool {
        self.pending != Pending::None
    }

    pub(super) fn clear_pending(&mut self) {
        self.mapping_pending.clear();
        self.insert_controls = Default::default();
        self.literal_input = None;
        self.clipboard_copy_as_seen = false;
        self.count = None;
        self.count_overflowed = false;
        self.register_pending = false;
        self.requested_register = None;
        self.pending = Pending::None;
    }
}

fn push_decimal(current: Option<usize>, digit: char) -> Result<usize, CountError> {
    let digit = digit.to_digit(10).ok_or(CountError::Overflow)? as usize;
    current
        .unwrap_or(0)
        .checked_mul(10)
        .and_then(|value| value.checked_add(digit))
        .ok_or(CountError::Overflow)
}

/// Normal and block r use a semantic break for Enter. Linear Visual r
/// instead inserts a literal carriage return.
pub(super) fn replacement_key(key: Key) -> Option<RegisterValue> {
    let text = match key {
        Key::Char(character) => character.to_string(),
        Key::Enter => "\n".to_owned(),
        Key::Tab => "\t".to_owned(),
        _ => return None,
    };
    Some(RegisterValue::characterwise(text))
}
