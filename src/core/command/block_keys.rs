//! Visual Block key grammar and layout-dependent dispatch.
use super::controller::{replacement_key, LogicalMotion};
use super::layout_input::LayoutNavigation;
use super::*;

impl CommandInterpreter {
    pub(super) fn handle_visual_block_layout_key(
        &mut self,
        document: &mut Document,
        key: Key,
        context: &mut LayoutCommandContext<'_>,
    ) -> Result<CommandOutput, DocumentError> {
        if key == Key::Escape && self.visual_command_is_pending() {
            self.clear_pending();
            return Ok(CommandOutput {
                status: CommandStatus::Cancelled,
                ..CommandOutput::complete()
            });
        }
        if key == Key::Escape || matches!(key, Key::Ctrl('v' | 'V' | 'q' | 'Q')) {
            self.leave_visual_block();
            return Ok(CommandOutput {
                status: CommandStatus::Cancelled,
                mode_changed: true,
                ..CommandOutput::complete()
            });
        }
        if let Some((anchor, active)) = self.active_visual_block_endpoint_offsets() {
            if context
                .snapshot
                .rows
                .iter()
                .enumerate()
                .any(|(index, row)| {
                    (row.text_range.start <= anchor && anchor <= row.text_range.end
                        || row.text_range.start <= active && active <= row.text_range.end)
                        && !context.snapshot.horizontal_row_is_complete(index)
                })
            {
                return Ok(layout_error(layout_motion::complete_horizontal_demand(
                    context.snapshot,
                    active,
                )));
            }
        }
        if self.register_pending {
            return Ok(self.finish_register_operand(key));
        }
        match self.pending {
            Pending::ReplaceVisualBlock => {
                self.pending = Pending::None;
                let Some(value) = replacement_key(key) else {
                    return Ok(CommandOutput::unsupported("visual block r expects text"));
                };
                return self.apply_visual_block_replace(document, context, &value);
            }
            Pending::Find { .. } | Pending::JumpMark { .. } => {
                return Ok(self.finish_motion_operand(document, key, Some(context)));
            }
            Pending::SetMark => return Ok(self.finish_set_mark(key)),
            Pending::G {
                count,
                count_explicit,
                ..
            } => {
                return self.handle_block_g_key(document, context, key, count, count_explicit);
            }
            Pending::Z {
                count,
                count_explicit,
            } => {
                return Ok(self.handle_block_z_key(document, context, key, count, count_explicit));
            }
            Pending::None if key == Key::Char('m') => {
                self.count = None;
                self.pending = Pending::SetMark;
                return Ok(CommandOutput::pending());
            }
            _ => {}
        }
        if key == Key::Char('"') {
            // A count may precede or follow the register name.
            self.register_pending = true;
            return Ok(CommandOutput::pending());
        }
        if let Some(output) = self.consume_count_key(key) {
            return Ok(output);
        }
        let explicit_count = self.count.take();
        if let Some(output) = self.try_motion_prefix(key, explicit_count) {
            return Ok(output);
        }
        if let Some(motion) = LayoutNavigation::from_key(key) {
            return Ok(self.apply_layout_navigation(document, context, motion, explicit_count));
        }
        self.handle_block_action(document, context, key, explicit_count)
    }

    fn handle_block_g_key(
        &mut self,
        document: &mut Document,
        context: &mut LayoutCommandContext<'_>,
        key: Key,
        count: usize,
        count_explicit: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let pending = self.pending;
        self.pending = Pending::None;
        if let Some(operator) = Operator::from_g_key(key) {
            return self.apply_visual_block_operator(document, context, operator);
        }
        let output = match key {
            Key::Char('J') => return self.visual_block_join(document, context, false),
            Key::Ctrl('a' | 'A' | 'x' | 'X') => {
                let subtract = matches!(key, Key::Ctrl('x' | 'X'));
                return self
                    .apply_visual_block_number_change(document, context, count, subtract, true);
            }
            Key::Char('v') => self.exchange_visual_with_layout(document, context),
            _ => {
                if let Some(output) = self.try_g_layout_motion(document, context, key, count) {
                    output
                } else if let Some(motion) = LogicalMotion::from_g_key(key, count, count_explicit) {
                    self.apply_visual_block_logical_motion(document, context, motion)
                } else {
                    return Ok(CommandOutput::unsupported(format!("visual block g{key:?}")));
                }
            }
        };
        if matches!(output.status, CommandStatus::NeedsMoreLayout(_)) {
            self.pending = pending;
        }
        Ok(output)
    }

    fn handle_block_z_key(
        &mut self,
        document: &Document,
        context: &mut LayoutCommandContext<'_>,
        key: Key,
        count: usize,
        count_explicit: bool,
    ) -> CommandOutput {
        let alignment = match key {
            Key::Char('t') => ViewportAlignment::Top,
            Key::Char('z') => ViewportAlignment::Middle,
            Key::Char('b') => ViewportAlignment::Bottom,
            _ => {
                self.pending = Pending::None;
                return CommandOutput::unsupported(format!("visual block z{key:?}"));
            }
        };
        let pending = self.pending;
        self.pending = Pending::None;
        let checkpoint = self.clone();
        let viewport = context.viewport;
        let output = self.align_counted_row(document, context, alignment, count, count_explicit);
        if output.status != CommandStatus::Complete {
            *self = checkpoint;
            context.viewport = viewport;
            if matches!(output.status, CommandStatus::NeedsMoreLayout(_)) {
                self.pending = pending;
            }
        }
        output
    }

    fn handle_block_action(
        &mut self,
        document: &mut Document,
        context: &mut LayoutCommandContext<'_>,
        key: Key,
        explicit_count: Option<usize>,
    ) -> Result<CommandOutput, DocumentError> {
        let count = explicit_count.unwrap_or(1).max(1);
        match key {
            Key::Char(':') => Ok(self.enter_visual_ex(document)),
            Key::Char('g') => {
                self.pending = Pending::G {
                    count,
                    count_explicit: explicit_count.is_some(),
                    register: None,
                };
                Ok(CommandOutput::pending())
            }
            Key::Char('h') | Key::Left => {
                Ok(self.move_visual_block_horizontal(document, context, count, false))
            }
            Key::Char('l' | ' ') | Key::Right => {
                Ok(self.move_visual_block_horizontal(document, context, count, true))
            }
            Key::Char('o') => Ok(self.swap_visual_block_endpoints(document, context, false)),
            Key::Char('O') => Ok(self.swap_visual_block_endpoints(document, context, true)),
            Key::Char('v') => Ok(self.transition_visual_block_to_linear(
                document,
                context.snapshot,
                Mode::VisualCharacter,
            )),
            Key::Char('V') => Ok(self.transition_visual_block_to_linear(
                document,
                context.snapshot,
                Mode::VisualLine,
            )),
            Key::Char('r') => {
                self.pending = Pending::ReplaceVisualBlock;
                Ok(CommandOutput::pending())
            }
            Key::Char('y') => self.apply_visual_block_operator(document, context, Operator::Yank),
            Key::Ctrl('a' | 'A' | 'x' | 'X') => {
                let subtract = matches!(key, Key::Ctrl('x' | 'X'));
                self.apply_visual_block_number_change(document, context, count, subtract, false)
            }
            Key::Char('d' | 'x') | Key::Backspace | Key::Delete => {
                self.apply_visual_block_operator(document, context, Operator::Delete)
            }
            Key::Char('X' | 'D' | 'C' | 'S' | 'R' | 'Y') => {
                self.apply_visual_uppercase_operator(document, key, count, Some(context))
            }
            Key::Char('~') => {
                self.apply_visual_block_operator(document, context, Operator::ToggleCase)
            }
            Key::Char('u') => {
                self.apply_visual_block_operator(document, context, Operator::Lowercase)
            }
            Key::Char('U') => {
                self.apply_visual_block_operator(document, context, Operator::Uppercase)
            }
            Key::Char('I') => self.begin_visual_block_insert(
                document,
                context,
                VisualBlockInsertKind::Insert,
                count,
            ),
            Key::Char('A') => self.begin_visual_block_insert(
                document,
                context,
                VisualBlockInsertKind::Append,
                count,
            ),
            Key::Char('c' | 's') => self.begin_visual_block_insert(
                document,
                context,
                VisualBlockInsertKind::Change,
                count,
            ),
            Key::Char('p') => self.visual_block_paste(document, context, false, count),
            Key::Char('P') => self.visual_block_paste(document, context, true, count),
            Key::Char('J') => self.visual_block_join(document, context, true),
            Key::Char('>') => {
                self.apply_visual_block_shift(document, context, Operator::Indent, count)
            }
            Key::Char('<') => {
                self.apply_visual_block_shift(document, context, Operator::Outdent, count)
            }
            Key::Char('=') => {
                self.apply_visual_block_shift(document, context, Operator::Reindent, count)
            }
            Key::DocumentStart | Key::DocumentEnd => Ok(self.apply_visual_block_logical_motion(
                document,
                context,
                LogicalMotion::DocumentEdge {
                    end: key == Key::DocumentEnd,
                },
            )),
            _ => {
                let Some(motion) = LogicalMotion::from_key(key, explicit_count) else {
                    return Ok(CommandOutput::unsupported(format!(
                        "visual block key {key:?}"
                    )));
                };
                let to_line_end = matches!(motion, LogicalMotion::Move(Motion::LineEnd, _));
                let output = self.apply_visual_block_logical_motion(document, context, motion);
                if to_line_end && output.status == CommandStatus::Complete {
                    self.visual_to_line_end = true;
                }
                Ok(output)
            }
        }
    }
}
