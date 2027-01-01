//! Resolve register reads and publish writes to the register bank and clipboard.
use super::*;

impl CommandInterpreter {
    pub fn register(&self, name: char) -> Option<&RegisterValue> {
        self.registers.get(name)
    }

    /// Current stored register names in stable scalar order. Dynamic host
    /// registers (`+`/`*`) are absent; a boundary resolving them must add only
    /// the capabilities it captured for that exact turn.
    pub(crate) fn stored_register_names(&self) -> Vec<char> {
        let mut names = self.registers.names();
        if self.last_search.is_some() {
            names.push('/');
        }
        if self.last_command_line.is_some() {
            names.push(':');
        }
        if self.drop_register.is_some() {
            names.push('~');
        }
        if self.alternate_artifact.is_some() {
            names.push('#');
        }
        if self.current_artifact.is_some() {
            names.push('%');
        }
        names.sort_unstable();
        names
    }

    /// Current local marks in stable name order. Offsets belong to
    /// `position_revision()` and are exposed only to the coordinator/FFI
    /// composition boundary for immutable command-result snapshots.
    pub(crate) fn mark_positions(&self) -> impl Iterator<Item = (char, usize)> + '_ {
        self.marks
            .iter()
            .filter(|(name, _)| self.mark_offset(**name).is_some())
            .map(|(name, offset)| (*name, *offset))
    }

    /// Jump locations from oldest to newest plus the current list index.
    /// An empty list has no meaningful current index.
    pub(crate) fn jump_positions(&self) -> (&[usize], Option<usize>) {
        (
            &self.jumps,
            (!self.jumps.is_empty()).then_some(self.jump_index),
        )
    }

    /// Resolve a stored or special register against exact external state for
    /// one read. `+`/`*` never fall back to an internal cache and `%` never
    /// performs a lossy path conversion.
    pub fn register_with_context(
        &self,
        document: &Document,
        clipboard: &ClipboardCommandContext,
        name: char,
    ) -> Result<Option<RegisterValue>, RegisterReadError> {
        if let Some(value) = self.read_special_register(document, name) {
            return value;
        }
        self.registers.read(
            self.clipboard_register(name),
            RegisterReadContext::new(
                clipboard,
                document
                    .artifact_binding()
                    .map(|binding| binding.path())
                    .or(self.current_artifact.as_ref()),
            ),
        )
    }

    pub(super) fn read_register_value(
        &self,
        document: &Document,
        name: char,
    ) -> Result<Option<RegisterValue>, RegisterReadError> {
        self.register_with_context(document, &self.clipboard_context, name)
    }

    pub(super) fn read_register_value_for_put(
        &self,
        document: &Document,
        name: char,
    ) -> Result<Option<RegisterValue>, RegisterReadError> {
        let name = self.clipboard_register(name);
        if let Some(value) = self.read_special_register(document, name) {
            return value;
        }
        if self.mode != Mode::CommandLine {
            if let Some(target) = clipboard::ClipboardTarget::from_register(name) {
                return self
                    .clipboard_context
                    .read(target)
                    .map(|snapshot| Some(snapshot.content().to_paste_register()))
                    .ok_or(RegisterReadError::ClipboardUnavailable(target));
            }
        }
        self.registers.read_for_put(
            name,
            RegisterReadContext::new(
                &self.clipboard_context,
                document
                    .artifact_binding()
                    .map(|binding| binding.path())
                    .or(self.current_artifact.as_ref()),
            ),
        )
    }

    // Returning the ready-to-publish output keeps every register failure path
    // identical at its many command sites; boxing this short-lived local error
    // would add allocation solely to reduce the enum's stack-size estimate.
    #[allow(clippy::result_large_err)]
    pub(super) fn require_register_value(
        &self,
        document: &Document,
        name: char,
    ) -> Result<RegisterValue, CommandOutput> {
        match self.read_register_value_for_put(document, name) {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Err(CommandOutput {
                status: CommandStatus::Error(format!("empty register {name}")),
                ..CommandOutput::complete()
            }),
            Err(error) => Err(CommandOutput {
                status: CommandStatus::RegisterReadError(error),
                ..CommandOutput::complete()
            }),
        }
    }

    pub(super) fn clipboard_register(&self, name: char) -> char {
        if name != '"' {
            return name;
        }
        if self.vim_options.has_item("clipboard", "unnamedplus") {
            '+'
        } else if self.vim_options.has_item("clipboard", "unnamed") {
            '*'
        } else {
            name
        }
    }

    fn validate_register_write(&self, requested: Option<char>) -> Result<(), RegisterWriteError> {
        self.registers
            .validate_write(requested, &self.clipboard_context)?;
        if requested.is_none_or(|name| name == '"') {
            self.registers
                .validate_write(Some(self.clipboard_register('"')), &self.clipboard_context)?;
        }
        Ok(())
    }

    fn write_unnamed_clipboards(
        &mut self,
        requested: Option<char>,
        value: &RegisterValue,
        yank: bool,
    ) {
        if requested.is_some_and(|name| name != '"') {
            return;
        }
        let plus = self.vim_options.has_item("clipboard", "unnamedplus");
        // With both flags Vim duplicates yanks to the primary selection, while
        // delete/change and put use the clipboard selected by unnamedplus.
        for (enabled, name) in [
            (
                self.vim_options.has_item("clipboard", "unnamed") && (yank || !plus),
                '*',
            ),
            (plus, '+'),
        ] {
            if enabled {
                let target = clipboard::ClipboardTarget::from_register(name).unwrap();
                self.pending_clipboard_writes
                    .push(ClipboardWriteRequest::from_register(target, value.clone()));
            }
        }
    }

    #[allow(clippy::result_large_err)]
    pub(super) fn require_register_write(
        &self,
        requested: Option<char>,
    ) -> Result<(), CommandOutput> {
        self.require_register_write_kind(requested, false)
    }

    #[allow(clippy::result_large_err)]
    pub(super) fn require_register_write_kind(
        &self,
        requested: Option<char>,
        yank: bool,
    ) -> Result<(), CommandOutput> {
        let result = self.validate_register_write(requested).and_then(|()| {
            if yank
                && requested.is_none_or(|name| name == '"')
                && self.vim_options.has_item("clipboard", "unnamed")
            {
                self.registers
                    .validate_write(Some('*'), &self.clipboard_context)?;
            }
            Ok(())
        });
        result.map_err(|error| CommandOutput {
            status: CommandStatus::RegisterWriteError(error),
            ..CommandOutput::complete()
        })
    }

    pub(crate) fn write_script_register(
        &mut self,
        name: char,
        value: RegisterValue,
    ) -> Result<(), RegisterWriteError> {
        self.registers
            .validate_write(Some(name), &self.clipboard_context)?;
        let effect = self.registers.write_script(name, value);
        self.collect_register_write(effect);
        Ok(())
    }

    pub(crate) fn clear_script_register(&mut self, name: char) -> Result<(), RegisterWriteError> {
        self.registers
            .validate_write(Some(name), &self.clipboard_context)?;
        let effect = self.registers.clear_script(name);
        self.collect_register_write(effect);
        Ok(())
    }

    pub(crate) fn append_script_register(
        &mut self,
        name: char,
        combined: RegisterValue,
    ) -> Result<(), RegisterWriteError> {
        self.registers
            .validate_write(Some(name), &self.clipboard_context)?;
        let effect = self.registers.append_script(name, combined);
        self.collect_register_write(effect);
        Ok(())
    }

    fn collect_register_write(&mut self, effect: RegisterWriteEffect) {
        if let Some(request) = effect.clipboard() {
            self.pending_clipboard_writes.push(request);
        }
    }

    pub(super) fn yank_register(&mut self, requested: Option<char>, mut value: RegisterValue) {
        if self.clipboard_copy_as_seen && requested == Some('*') {
            if let Some(fragment) = value.clipboard_fragment() {
                value = RegisterValue::from_clipboard_fragment(fragment.as_seen())
                    .expect("captured exact clipboard selection");
            }
        }
        self.clipboard_copy_as_seen = false;
        self.write_unnamed_clipboards(requested, &value, true);
        let effect = self.registers.yank(requested, value.clone());
        // Uppercase register yanks append before TextYankPost observes them.
        let value = self.registers.get('"').unwrap_or(&value);
        let text = if value.kind == RegisterKind::Linewise {
            value.text.strip_suffix('\n').unwrap_or(&value.text)
        } else {
            &value.text
        };
        self.pending_yank_event = (requested != Some('_')).then(|| scripting::YankEvent {
            contents: text.split('\n').map(str::to_owned).collect(),
            register: requested.map(|name| name.to_string()).unwrap_or_default(),
            kind: match value.kind {
                RegisterKind::Linewise => "V".into(),
                RegisterKind::Characterwise => "v".into(),
                RegisterKind::Blockwise => format!("\u{16}{}", value.block_width()),
            },
            inclusive: self.mode == Mode::VisualLine
                || matches!(self.mode, Mode::VisualCharacter | Mode::VisualBlock)
                    && !self.selection_exclusive,
            visual: matches!(
                self.mode,
                Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
            ),
        });
        self.collect_register_write(effect);
    }

    pub(super) fn delete_register(
        &mut self,
        requested: Option<char>,
        value: RegisterValue,
        class: DeletionClass,
    ) {
        self.write_unnamed_clipboards(requested, &value, false);
        let effect = self.registers.delete(requested, value, class);
        self.collect_register_write(effect);
    }

    pub(super) fn finish_clipboard_writes(&mut self, output: &mut CommandOutput) {
        output
            .clipboard_writes
            .append(&mut self.pending_clipboard_writes);
    }

    pub(super) fn publish_last_insert_fragment(&mut self) {
        let value = self
            .insert_session
            .as_ref()
            .map(|session| session.last_inserted.clone())
            .filter(|value| !value.text.is_empty());
        if let Some(value) = value {
            self.registers.set_last_insert(value);
        }
    }
}

/// Text delivered as one frontend text event is literal formatted content.
/// A literal LF is representable in a Mac-line-ending source, where CR is the
/// delimiter. Unix and DOS source projections necessarily spell an inserted
/// formatted LF as a semantic source-line break; leaving it unmarked would
/// make the reverse edit fail its re-projection check.
pub(super) fn external_text_register_value(document: &Document, text: &str) -> RegisterValue {
    if document.file_format() == FileFormat::Mac {
        RegisterValue::try_new(text, RegisterKind::Characterwise, Vec::new())
            .expect("literal input text has valid empty hard-break metadata")
    } else {
        RegisterValue::characterwise(text)
    }
}

pub(super) fn register_value(
    document: &Document,
    lines: &HardLineSnapshot,
    extent: &MotionExtent,
    requested: Option<char>,
) -> RegisterValue {
    let captured = lines
        .capture(extent.range.clone())
        .expect("a resolved operator extent uses valid grapheme boundaries");
    let mut contents = captured.text().to_owned();
    let mut hard_break_offsets = captured.break_offsets().to_vec();
    let mut result = if extent.kind == MotionKind::Linewise {
        let ends_with_hard_break = hard_break_offsets
            .last()
            .is_some_and(|offset| offset.saturating_add(1) == contents.len());
        if !ends_with_hard_break {
            hard_break_offsets.push(contents.len());
            contents.push('\n');
        }
        RegisterValue::try_new(contents, RegisterKind::Linewise, hard_break_offsets)
            .expect("captured and synthetic linewise register breaks are valid")
    } else {
        RegisterValue::try_new(contents, RegisterKind::Characterwise, hard_break_offsets)
            .expect("captured characterwise register breaks are valid")
    };
    if document.format().is_markdown()
        || matches!(requested, Some('+' | '*'))
            && document.format() != crate::document::Format::PlainText
    {
        let mut rich_range = extent.range.clone();
        if extent.kind == MotionKind::Linewise
            && rich_range.start < rich_range.end
            && captured
                .break_offsets()
                .last()
                .is_some_and(|offset| offset + 1 == captured.text().len())
        {
            rich_range.end -= 1;
        }
        result.clipboard_fragment = document
            .clipboard_fragment(rich_range)
            .ok()
            .map(|fragment| {
                fragment.with_register(
                    &result.text,
                    match result.kind {
                        RegisterKind::Characterwise => 1,
                        RegisterKind::Linewise => 2,
                        RegisterKind::Blockwise => 3,
                    },
                    result.hard_break_offsets(),
                )
            });
    }
    result
}
