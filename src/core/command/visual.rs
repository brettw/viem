//! Linear Visual selections, text objects, memory and transitions.
use super::text_queries::whole_table_extent;
use super::*;

impl CommandInterpreter {
    pub(super) fn visual_extent(&self, document: &Document) -> MotionExtent {
        let mut extent = self.literal_visual_extent(document);
        if extent.kind == MotionKind::Characterwise {
            extent.range = whole_table_extent(document, extent.range);
        }
        extent
    }

    /// The selection's own extent, before a reach into a table from outside
    /// it is widened to the whole table.
    fn literal_visual_extent(&self, document: &Document) -> MotionExtent {
        let lines = document.hard_line_snapshot();
        let anchor = self.visual_anchor.unwrap_or(self.cursor);
        if self.mode == Mode::VisualLine {
            let start = line_start(&lines, anchor.min(self.cursor));
            let last = line_start(&lines, anchor.max(self.cursor));
            MotionExtent {
                range: start..line_range(&lines, last).end,
                kind: MotionKind::Linewise,
            }
        } else {
            let start = anchor.min(self.cursor);
            let high = anchor.max(self.cursor);
            let mut end = if self.selection_exclusive {
                high
            } else {
                lines.next_grapheme_boundary(high).unwrap_or(high)
            };
            if self.visual_to_line_end && !self.selection_exclusive && self.cursor >= anchor {
                if let Ok(line) = lines.line_at_offset(high) {
                    if end == line.content_range().end
                        && line.linewise_range().end < lines.text_length()
                    {
                        end = line.linewise_range().end;
                    }
                }
            }
            MotionExtent {
                range: start..end,
                kind: MotionKind::Characterwise,
            }
        }
    }

    fn visual_repeat_shape_for(
        document: &Document,
        mode: Mode,
        anchor: usize,
        active: usize,
        to_line_end: bool,
    ) -> VisualRepeatShape {
        let lines = document.hard_line_snapshot();
        let start = anchor.min(active);
        let active_end = anchor.max(active);
        let first = lines
            .line_at_offset(start)
            .expect("a Visual endpoint resolves to one hard line");
        let last = lines
            .line_at_offset(active_end)
            .expect("a Visual endpoint resolves to one hard line");
        let hard_line_count = last.index().saturating_sub(first.index()) + 1;

        if mode == Mode::VisualLine {
            return VisualRepeatShape::Line { hard_line_count };
        }

        if first.index() == last.index() {
            let end = lines
                .next_grapheme_boundary(active_end)
                .unwrap_or(active_end)
                .min(first.content_range().end);
            return VisualRepeatShape::CharacterSingleLine {
                grapheme_count: lines
                    .grapheme_count(start..end)
                    .expect("a Visual shape has logical grapheme boundaries"),
                to_line_end,
            };
        }

        let last_content = last.content_range();
        let end = lines
            .next_grapheme_boundary(active_end)
            .unwrap_or(active_end)
            .min(last_content.end);
        VisualRepeatShape::CharacterMultiLine {
            hard_line_count,
            last_line_grapheme_count: lines
                .grapheme_count(last_content.start..end)
                .expect("a Visual shape has logical grapheme boundaries"),
            to_line_end,
        }
    }

    pub(super) fn visual_repeat_shape(&self, document: &Document) -> VisualRepeatShape {
        if self.selection_exclusive && self.mode == Mode::VisualCharacter {
            let range = self.visual_extent(document).range;
            let last = document
                .hard_line_snapshot()
                .previous_grapheme_boundary(range.end)
                .unwrap_or(range.start)
                .max(range.start);
            return Self::visual_repeat_shape_for(
                document,
                self.mode,
                range.start,
                last,
                self.visual_to_line_end,
            );
        }
        Self::visual_repeat_shape_for(
            document,
            self.mode,
            self.visual_anchor.unwrap_or(self.cursor),
            self.cursor,
            self.visual_to_line_end,
        )
    }

    /// Bind the remembered directed Visual selection to content produced by
    /// the just-committed replacement. Unlike a delete, Visual put remembers
    /// the inserted payload, whose size and hard-line topology may differ
    /// from the consumed selection.
    pub(super) fn visual_memory_for_result_range(
        document: &Document,
        prior: VisualMemory,
        range: Range<usize>,
    ) -> VisualMemory {
        debug_assert!(prior.mode != Mode::VisualBlock);
        let lines = document.hard_line_snapshot();
        let start = range.start.min(lines.text_length());
        let end = range.end.min(lines.text_length()).max(start);
        let (low, high) = if start == end {
            let point = normalize_normal_cursor(&lines, start);
            (point, point)
        } else if prior.mode == Mode::VisualLine {
            let low = line_start(&lines, start);
            let final_item = lines.previous_text_grapheme_boundary(end).unwrap_or(start);
            (low, line_start(&lines, final_item))
        } else {
            (
                normalize_normal_cursor(&lines, start),
                lines
                    .previous_text_grapheme_boundary(end)
                    .map(|offset| normalize_normal_cursor(&lines, offset))
                    .unwrap_or_else(|| normalize_normal_cursor(&lines, start)),
            )
        };
        let (anchor, active) = if prior.anchor <= prior.active {
            (low, high)
        } else {
            (high, low)
        };
        VisualMemory {
            anchor,
            active,
            ..prior
        }
    }

    pub(super) fn resolve_visual_repeat_extent(
        &self,
        document: &Document,
        shape: VisualRepeatShape,
    ) -> MotionExtent {
        let lines = document.hard_line_snapshot();
        match shape {
            VisualRepeatShape::CharacterSingleLine {
                grapheme_count,
                to_line_end,
            } => {
                let content_end = line_end(&lines, self.cursor);
                let end = if to_line_end {
                    content_end
                } else {
                    lines
                        .advance_graphemes(self.cursor, grapheme_count)
                        .unwrap_or(content_end)
                        .min(content_end)
                };
                MotionExtent {
                    range: self.cursor..end,
                    kind: MotionKind::Characterwise,
                }
            }
            VisualRepeatShape::CharacterMultiLine {
                hard_line_count,
                last_line_grapheme_count,
                to_line_end,
            } => {
                let first_line = lines
                    .line_at_offset(self.cursor)
                    .expect("a Normal cursor resolves to one hard line")
                    .index();
                let last_line = first_line
                    .saturating_add(hard_line_count.saturating_sub(1))
                    .min(lines.line_count().saturating_sub(1));
                let last_content = lines
                    .line(last_line)
                    .expect("the repeated Visual line was clamped to the document")
                    .content_range();
                let end = if to_line_end {
                    last_content.end
                } else {
                    lines
                        .advance_graphemes(last_content.start, last_line_grapheme_count)
                        .unwrap_or(last_content.end)
                        .min(last_content.end)
                };
                MotionExtent {
                    range: self.cursor..end.max(self.cursor),
                    kind: MotionKind::Characterwise,
                }
            }
            VisualRepeatShape::Line { hard_line_count } => MotionExtent {
                range: linewise_range(&lines, self.cursor, hard_line_count),
                kind: MotionKind::Linewise,
            },
        }
    }

    pub(super) fn select_visual_text_object(
        &mut self,
        document: &Document,
        scope: TextObjectScope,
        key: char,
        count: usize,
    ) -> CommandOutput {
        let Some(kind) = TextObjectKind::from_vim_key(key) else {
            return CommandOutput::unsupported(format!("unknown text object {key}"));
        };
        let selection = self
            .visual_anchor
            .filter(|anchor| *anchor != self.cursor && kind == TextObjectKind::Tag);
        let resolved = match selection {
            Some(anchor) => text_object::resolve_visual_tag_block(
                &document.projection().scan_text(),
                anchor.min(self.cursor),
                anchor.max(self.cursor),
                scope,
                count,
            ),
            None => resolve_document_text_object(
                document,
                self.cursor,
                TextObject { scope, kind },
                count,
                self.vim_options.keywords(),
                self.match_rules(),
            ),
        };
        let range = match resolved {
            Ok(range)
                if !range.is_empty()
                    || matches!(kind, TextObjectKind::Word | TextObjectKind::BigWord) =>
            {
                range
            }
            Ok(_) => {
                return CommandOutput {
                    status: CommandStatus::Error("text object is empty".into()),
                    ..CommandOutput::complete()
                }
            }
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::Error(format!(
                        "text object could not be resolved: {error:?}"
                    )),
                    ..CommandOutput::complete()
                }
            }
        };
        let old_cursor = self.cursor;
        let old_mode = self.mode;
        self.mode = Mode::VisualCharacter;
        self.visual_to_line_end = false;
        self.visual_anchor = Some(range.start);
        self.cursor = if range.is_empty() {
            range.start
        } else {
            document
                .hard_line_snapshot()
                .previous_grapheme_boundary(range.end)
                .unwrap_or(range.start)
        };
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        CommandOutput {
            cursor_moved: old_cursor != self.cursor,
            mode_changed: old_mode != self.mode,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn enter_visual(
        &mut self,
        document: &Document,
        mode: Mode,
        count: usize,
        reuse_previous: bool,
    ) -> CommandOutput {
        if reuse_previous {
            if let Some(memory) = self.last_visual {
                if memory.mode == Mode::VisualBlock {
                    return layout_required("counted previous Visual Block selection");
                }
                return self.enter_scaled_previous_visual(document, memory, count);
            }
        }
        if mode == Mode::VisualLine {
            if let Some(output) = self.enter_mode_visual_line(document, count) {
                return output;
            }
        }
        let origin = self.cursor;
        let lines = document.hard_line_snapshot();
        let active = match mode {
            // Characterwise Visual mode may place its active endpoint on a
            // hard-line separator. Normal-cursor normalization would pull
            // that endpoint back onto the preceding character and make a
            // count unable to select a newline.
            Mode::VisualCharacter => advance_graphemes(
                &document.hard_line_snapshot(),
                origin,
                count.saturating_sub(1),
            ),
            Mode::VisualLine => {
                let current = lines
                    .line_at_offset(origin)
                    .expect("a Normal cursor resolves to one hard line");
                let target = current
                    .index()
                    .saturating_add(count.saturating_sub(1))
                    .min(lines.line_count().saturating_sub(1));
                let target_start = lines
                    .line(target)
                    .expect("a clamped Visual line target exists")
                    .content_range()
                    .start;
                position_at_column(&lines, target_start, grapheme_column(&lines, origin))
            }
            _ => origin,
        };
        self.mode = mode;
        self.set_selection_origin(SelectionOrigin::Command);
        self.selection_exclusive = false;
        self.selection_return_mode = Mode::Normal;
        self.visual_to_line_end = false;
        self.visual_anchor = Some(origin);
        self.cursor = active;
        self.visual_block = None;
        self.active_visual_block = None;
        CommandOutput {
            mode_changed: true,
            cursor_moved: self.cursor != origin,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn enter_scaled_previous_visual(
        &mut self,
        document: &Document,
        memory: VisualMemory,
        count: usize,
    ) -> CommandOutput {
        debug_assert!(memory.mode != Mode::VisualBlock);
        let count = count.max(1);
        let origin = self.cursor;
        let lines = document.hard_line_snapshot();
        let shape = Self::visual_repeat_shape_for(
            document,
            memory.mode,
            memory.anchor,
            memory.active,
            memory.to_line_end,
        );
        let active = match shape {
            VisualRepeatShape::CharacterSingleLine {
                grapheme_count,
                to_line_end,
            } => {
                let Some(total) = grapheme_count.checked_mul(count) else {
                    return CommandOutput::count_error(CountError::Overflow);
                };
                if to_line_end {
                    last_grapheme_on_line(&lines, origin)
                } else {
                    advance_graphemes(&lines, origin, total.saturating_sub(1))
                }
            }
            VisualRepeatShape::CharacterMultiLine {
                hard_line_count,
                last_line_grapheme_count,
                to_line_end,
            } => {
                let Some(total_lines) = hard_line_count.checked_mul(count) else {
                    return CommandOutput::count_error(CountError::Overflow);
                };
                let current = lines
                    .line_at_offset(origin)
                    .expect("a Normal cursor resolves to one hard line");
                let target_index = current
                    .index()
                    .saturating_add(total_lines.saturating_sub(1))
                    .min(lines.line_count().saturating_sub(1));
                let target = lines
                    .line(target_index)
                    .expect("a clamped counted Visual line exists");
                if to_line_end {
                    last_grapheme_on_line(&lines, target.content_range().start)
                } else {
                    advance_graphemes(
                        &lines,
                        target.content_range().start,
                        last_line_grapheme_count.saturating_sub(1),
                    )
                    .min(target.content_range().end)
                }
            }
            VisualRepeatShape::Line { hard_line_count } => {
                let Some(total_lines) = hard_line_count.checked_mul(count) else {
                    return CommandOutput::count_error(CountError::Overflow);
                };
                let current = lines
                    .line_at_offset(origin)
                    .expect("a Normal cursor resolves to one hard line");
                let target_index = current
                    .index()
                    .saturating_add(total_lines.saturating_sub(1))
                    .min(lines.line_count().saturating_sub(1));
                let target_start = lines
                    .line(target_index)
                    .expect("a clamped counted Visual line exists")
                    .content_range()
                    .start;
                position_at_column(&lines, target_start, grapheme_column(&lines, origin))
            }
        };

        self.mode = memory.mode;
        self.selection_exclusive = memory.exclusive;
        self.visual_to_line_end = memory.to_line_end;
        self.visual_anchor = Some(origin);
        self.cursor = active;
        self.visual_block = None;
        self.active_visual_block = None;
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        CommandOutput {
            mode_changed: true,
            cursor_moved: self.cursor != origin,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn leave_visual(&mut self) {
        self.remember_visual();
        self.selection_behavior = SelectionBehavior::Visual;
        self.selection_exclusive = false;
        self.mode = Mode::Normal;
        self.visual_to_line_end = false;
        self.visual_anchor = None;
        self.pointer_word_origin = None;
        self.pointer_character_origin = None;
        self.clear_pending();
    }

    pub(super) fn update_visual_marks(&mut self) {
        if let Some(memory) = self.last_visual {
            self.marks.insert('<', memory.anchor.min(memory.active));
            self.marks.insert('>', memory.anchor.max(memory.active));
            self.set_line_end_mark('>', memory.mode == Mode::VisualLine);
        }
    }

    pub(super) fn remember_visual(&mut self) {
        if let Some(anchor) = self.visual_anchor {
            self.marks.insert('<', anchor.min(self.cursor));
            self.marks.insert('>', anchor.max(self.cursor));
            self.set_line_end_mark('>', self.mode == Mode::VisualLine);
            self.last_visual = Some(VisualMemory {
                exclusive: self.selection_exclusive,
                mode: self.mode,
                anchor,
                active: self.cursor,
                to_line_end: self.visual_to_line_end,
                block: None,
            });
        }
    }

    pub(super) fn restore_visual(&mut self, document: &Document) -> CommandOutput {
        let Some(memory) = self.last_visual else {
            return CommandOutput {
                status: CommandStatus::Error("no previous visual selection".into()),
                ..CommandOutput::complete()
            };
        };
        if memory.mode == Mode::VisualBlock {
            return layout_required("restoring Visual Block");
        }
        self.mode = memory.mode;
        self.selection_exclusive = memory.exclusive;
        self.visual_to_line_end = memory.to_line_end;
        self.visual_anchor = Some(if memory.exclusive {
            memory.anchor
        } else {
            normalize_normal_cursor_document(
                document,
                &document.hard_line_snapshot(),
                memory
                    .anchor
                    .min(document.projection().text_tree().byte_len()),
            )
        });
        self.cursor = if memory.exclusive {
            memory.active
        } else {
            normalize_normal_cursor_document(
                document,
                &document.hard_line_snapshot(),
                memory
                    .active
                    .min(document.projection().text_tree().byte_len()),
            )
        };
        CommandOutput {
            mode_changed: true,
            cursor_moved: true,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn exchange_visual(&mut self, document: &Document) -> CommandOutput {
        let Some(previous) = self.last_visual else {
            return CommandOutput {
                status: CommandStatus::Error("no previous visual selection".into()),
                ..CommandOutput::complete()
            };
        };
        if previous.mode == Mode::VisualBlock {
            return layout_required("exchanging Visual Block");
        }
        let Some(current_anchor) = self.visual_anchor else {
            return CommandOutput::unsupported("current Visual selection is missing");
        };
        let current = VisualMemory {
            exclusive: self.selection_exclusive,
            mode: self.mode,
            anchor: current_anchor,
            active: self.cursor,
            to_line_end: self.visual_to_line_end,
            block: None,
        };
        let old_mode = self.mode;
        let lines = document.hard_line_snapshot();
        self.mode = previous.mode;
        self.selection_exclusive = previous.exclusive;
        self.visual_to_line_end = previous.to_line_end;
        self.visual_anchor = Some(normalize_normal_cursor_document(
            document,
            &lines,
            previous
                .anchor
                .min(document.projection().text_tree().byte_len()),
        ));
        self.cursor = normalize_normal_cursor_document(
            document,
            &lines,
            previous
                .active
                .min(document.projection().text_tree().byte_len()),
        );
        self.last_visual = Some(current);
        self.update_visual_marks();
        self.boundary_affinity = BoundaryAffinity::Downstream;
        self.visual_position = None;
        self.desired_x = None;
        self.preferred_column = None;
        CommandOutput {
            cursor_moved: true,
            mode_changed: old_mode != self.mode,
            ..CommandOutput::complete()
        }
    }
}
