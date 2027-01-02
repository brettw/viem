//! Flat arrays and byte offsets shared by the batch info and read calls.
use super::*;

#[derive(Clone, Debug, Default)]
pub(super) struct EffectBatchExport {
    info: ViemEffectBatchInfo,
    clipboard_writes: Vec<ViemClipboardWrite>,
    ex_requests: Vec<ViemExFrontendRequest>,
    ex_options: Vec<ViemExOptionDisplay>,
    ex_marks: Vec<ViemExMark>,
    ex_registers: Vec<ViemExRegister>,
    ex_jumps: Vec<ViemExJump>,
    ex_text_lines: Vec<ViemExTextLine>,
    file_formats: Vec<u32>,
    hard_breaks: Vec<u64>,
    strings: Vec<u8>,
}

fn clipboard_target_to_ffi(target: ClipboardTarget) -> u32 {
    match target {
        ClipboardTarget::Clipboard => VIEM_CLIPBOARD_TARGET_CLIPBOARD,
        ClipboardTarget::Primary => VIEM_CLIPBOARD_TARGET_PRIMARY,
    }
}

fn register_kind_to_ffi(kind: RegisterKind) -> u32 {
    match kind {
        RegisterKind::Characterwise => VIEM_REGISTER_KIND_CHARACTER,
        RegisterKind::Linewise => VIEM_REGISTER_KIND_LINE,
        RegisterKind::Blockwise => VIEM_REGISTER_KIND_BLOCK,
    }
}

fn ex_option_name_to_ffi(name: &ExOptionName) -> u32 {
    match name {
        ExOptionName::Wrap => VIEM_EX_OPTION_WRAP,
        ExOptionName::Number => VIEM_EX_OPTION_NUMBER,
        ExOptionName::FileFormat => VIEM_EX_OPTION_FILE_FORMAT,
        ExOptionName::FileFormats => VIEM_EX_OPTION_FILE_FORMATS,
        ExOptionName::IgnoreCase => VIEM_EX_OPTION_IGNORECASE,
        ExOptionName::SmartCase => VIEM_EX_OPTION_SMARTCASE,
        ExOptionName::WrapScan => VIEM_EX_OPTION_WRAPSCAN,
        ExOptionName::HlSearch => VIEM_EX_OPTION_HLSEARCH,
        ExOptionName::IncSearch => VIEM_EX_OPTION_INCSEARCH,
        ExOptionName::FormatOptions => VIEM_EX_OPTION_FORMATOPTIONS,
        ExOptionName::Comments => VIEM_EX_OPTION_COMMENTS,
        ExOptionName::FormatListPat => VIEM_EX_OPTION_FORMATLISTPAT,
        ExOptionName::TextWidth => VIEM_EX_OPTION_TEXTWIDTH,
        ExOptionName::AutoIndent => VIEM_EX_OPTION_AUTOINDENT,
        ExOptionName::TabStop => VIEM_EX_OPTION_TABSTOP,
        ExOptionName::ShiftWidth => VIEM_EX_OPTION_SHIFTWIDTH,
        ExOptionName::SoftTabStop => VIEM_EX_OPTION_SOFTTABSTOP,
        ExOptionName::ExpandTab => VIEM_EX_OPTION_EXPANDTAB,
        ExOptionName::SmartTab => VIEM_EX_OPTION_SMARTTAB,
        ExOptionName::ContinueCommentsOnEnter => VIEM_EX_OPTION_CONTINUE_COMMENTS_ON_ENTER,
        ExOptionName::ContinueCommentsOnOpenLine => VIEM_EX_OPTION_CONTINUE_COMMENTS_ON_OPEN_LINE,
        ExOptionName::List => VIEM_EX_OPTION_LIST,
        ExOptionName::ListChars => VIEM_EX_OPTION_LISTCHARS,
        ExOptionName::AutoSelect => VIEM_EX_OPTION_AUTOSELECT,
        ExOptionName::ShiftSelect => VIEM_EX_OPTION_SHIFTSELECT,
        ExOptionName::KeyModel => VIEM_EX_OPTION_KEYMODEL,
        ExOptionName::SelectMode => VIEM_EX_OPTION_SELECTMODE,
    }
}

fn set_ex_range(
    output: &mut ViemExFrontendRequest,
    range: Option<&ResolvedExRange>,
) -> Result<(), ViemStatus> {
    if let Some(range) = range {
        output.flags |= VIEM_EX_FRONTEND_HAS_RANGE;
        if matches!(
            output.kind,
            VIEM_EX_FRONTEND_WRITE | VIEM_EX_FRONTEND_WRITE_QUIT
        ) {
            let source = range.source.as_ref().ok_or(ViemStatus::InternalError)?;
            output.hard_line_start = checked_export_count(source.start)?;
            output.hard_line_end = checked_export_count(source.end)?;
        } else {
            output.hard_line_start = checked_export_count(range.start.index)?;
            output.hard_line_end = checked_export_count(range.end.index)?;
        }
    }
    Ok(())
}

fn export_window(
    output: &mut ViemExFrontendRequest,
    request: &WindowRequest,
) -> Result<(), ViemStatus> {
    output.kind = VIEM_EX_FRONTEND_WINDOW;
    let mut count = |value: Option<usize>| -> Result<(), ViemStatus> {
        if let Some(value) = value {
            output.flags |= VIEM_EX_FRONTEND_HAS_COUNT;
            output.window_count = checked_export_count(value)?;
        }
        Ok(())
    };
    output.window_command = match request {
        WindowRequest::FocusDown { count: rows } => {
            count(Some(*rows))?;
            VIEM_WINDOW_FOCUS_DOWN
        }
        WindowRequest::FocusUp { count: rows } => {
            count(Some(*rows))?;
            VIEM_WINDOW_FOCUS_UP
        }
        WindowRequest::FocusNext { index } => {
            count(*index)?;
            VIEM_WINDOW_FOCUS_NEXT
        }
        WindowRequest::FocusPrevious { index } => {
            count(*index)?;
            VIEM_WINDOW_FOCUS_PREVIOUS
        }
        WindowRequest::FocusTop => VIEM_WINDOW_FOCUS_TOP,
        WindowRequest::FocusBottom => VIEM_WINDOW_FOCUS_BOTTOM,
        WindowRequest::FocusLastAccessed => VIEM_WINDOW_FOCUS_LAST_ACCESSED,
        WindowRequest::RotateDown { count: steps } => {
            count(Some(*steps))?;
            VIEM_WINDOW_ROTATE_DOWN
        }
        WindowRequest::RotateUp { count: steps } => {
            count(Some(*steps))?;
            VIEM_WINDOW_ROTATE_UP
        }
        WindowRequest::Exchange { index } => {
            count(*index)?;
            VIEM_WINDOW_EXCHANGE
        }
        WindowRequest::MoveToTop => VIEM_WINDOW_MOVE_TO_TOP,
        WindowRequest::MoveToBottom => VIEM_WINDOW_MOVE_TO_BOTTOM,
        WindowRequest::CloseOthers => VIEM_WINDOW_CLOSE_OTHERS,
        WindowRequest::Grow { rows } => {
            count(Some(*rows))?;
            VIEM_WINDOW_GROW
        }
        WindowRequest::Shrink { rows } => {
            count(Some(*rows))?;
            VIEM_WINDOW_SHRINK
        }
        WindowRequest::SetHeight { rows } => {
            count(*rows)?;
            VIEM_WINDOW_SET_HEIGHT
        }
        WindowRequest::FocusLeft { count: n } => {
            count(Some(*n))?;
            VIEM_WINDOW_FOCUS_LEFT
        }
        WindowRequest::FocusRight { count: n } => {
            count(Some(*n))?;
            VIEM_WINDOW_FOCUS_RIGHT
        }
        WindowRequest::MoveToLeft => VIEM_WINDOW_MOVE_TO_LEFT,
        WindowRequest::MoveToRight => VIEM_WINDOW_MOVE_TO_RIGHT,
        WindowRequest::GrowWidth { columns } => {
            count(Some(*columns))?;
            VIEM_WINDOW_GROW_WIDTH
        }
        WindowRequest::ShrinkWidth { columns } => {
            count(Some(*columns))?;
            VIEM_WINDOW_SHRINK_WIDTH
        }
        WindowRequest::SetWidth { columns } => {
            count(*columns)?;
            VIEM_WINDOW_SET_WIDTH
        }
        WindowRequest::EqualizeHeightOnly => VIEM_WINDOW_EQUALIZE_HEIGHT_ONLY,
        WindowRequest::EqualizeWidthOnly => VIEM_WINDOW_EQUALIZE_WIDTH_ONLY,
        WindowRequest::Resize {
            index,
            width,
            change,
            size,
        } => {
            count(*size)?;
            output.argument_count = index.map(checked_export_count).transpose()?.unwrap_or(0);
            output.argument_command = if *change > 0 {
                1
            } else if *change < 0 {
                2
            } else {
                0
            };
            if *width {
                output.flags |= VIEM_EX_FRONTEND_VERTICAL;
            }
            VIEM_WINDOW_RESIZE_INDEXED
        }
        WindowRequest::EqualizeHeights => VIEM_WINDOW_EQUALIZE_HEIGHTS,
    };

    Ok(())
}

impl EffectBatchExport {
    pub(super) fn build(
        handle: ViemEffectBatchHandle,
        batch: &OwnedEffectBatch,
    ) -> Result<Self, ViemStatus> {
        let mut result = Self::default();
        result.info.batch_handle = handle;
        result.info.document_id = batch.document_id.0;
        result.info.document_revision = batch.document_revision.0;
        result
            .clipboard_writes
            .reserve(batch.clipboard_writes.len());
        for request in &batch.clipboard_writes {
            result.push_clipboard_write(request)?;
        }
        if let Some(ex) = &batch.ex_outcome {
            result.info.flags |= VIEM_EFFECT_BATCH_HAS_EX_OUTCOME;
            if ex.document_changed {
                result.info.flags |= VIEM_EFFECT_BATCH_EX_DOCUMENT_CHANGED;
            }
            if let Some(navigation) = ex.navigation {
                result.info.flags |= VIEM_EFFECT_BATCH_EX_HAS_NAVIGATION;
                match navigation {
                    ExNavigation::TextOffset(offset) => {
                        result.info.navigation_utf8_offset = checked_export_count(offset)?
                    }
                    ExNavigation::PhysicalSourceOffset(_) => return Err(ViemStatus::InternalError),
                    ExNavigation::HistoryRestoration => {
                        result.info.flags |= VIEM_EFFECT_BATCH_EX_NAVIGATION_HISTORY
                    }
                }
            }
            result.info.substitution_count = checked_export_count(ex.substitutions)?;
            result.ex_requests.reserve(ex.requests.len());
            for request in &ex.requests {
                result.push_request(request, batch.buffer_revision)?;
            }
        }
        result.info.clipboard_write_count = checked_export_count(result.clipboard_writes.len())?;
        result.info.ex_request_count = checked_export_count(result.ex_requests.len())?;
        result.info.ex_option_count = checked_export_count(result.ex_options.len())?;
        result.info.ex_mark_count = checked_export_count(result.ex_marks.len())?;
        result.info.ex_register_count = checked_export_count(result.ex_registers.len())?;
        result.info.ex_jump_count = checked_export_count(result.ex_jumps.len())?;
        result.info.ex_text_line_count = checked_export_count(result.ex_text_lines.len())?;
        result.info.file_format_count = checked_export_count(result.file_formats.len())?;
        result.info.hard_break_count = checked_export_count(result.hard_breaks.len())?;
        result.info.string_bytes = checked_export_count(result.strings.len())?;
        Ok(result)
    }

    pub(super) fn view(&self) -> ViemEffectBatchView {
        ViemEffectBatchView {
            info: self.info,
            clipboard_writes: self.clipboard_writes.as_ptr(),
            ex_requests: self.ex_requests.as_ptr(),
            ex_options: self.ex_options.as_ptr(),
            ex_marks: self.ex_marks.as_ptr(),
            ex_registers: self.ex_registers.as_ptr(),
            ex_jumps: self.ex_jumps.as_ptr(),
            ex_text_lines: self.ex_text_lines.as_ptr(),
            file_formats: self.file_formats.as_ptr(),
            hard_breaks: self.hard_breaks.as_ptr(),
            strings: self.strings.as_ptr(),
        }
    }

    fn text(&mut self, text: &str) -> Result<ViemEffectBytesRef, ViemStatus> {
        let offset = checked_export_count(self.strings.len())?;
        let length = checked_export_count(text.len())?;
        self.strings.extend_from_slice(text.as_bytes());
        Ok(ViemEffectBytesRef { offset, length })
    }

    fn breaks(&mut self, offsets: &[usize]) -> Result<(u64, u64), ViemStatus> {
        let first = checked_export_count(self.hard_breaks.len())?;
        for &offset in offsets {
            self.hard_breaks.push(checked_export_count(offset)?);
        }
        Ok((first, checked_export_count(offsets.len())?))
    }

    fn push_clipboard_write(&mut self, request: &ClipboardWriteRequest) -> Result<(), ViemStatus> {
        let portable = request.content().portable_register();
        let (first_hard_break, hard_break_count) =
            self.breaks(portable.map_or(&[], |v| v.hard_break_offsets()))?;
        let plain_text = self.text(request.content().plain_text())?;
        self.clipboard_writes.push(ViemClipboardWrite {
            flags: u32::from(portable.is_some()) * VIEM_CLIPBOARD_WRITE_HAS_PORTABLE_REGISTER,
            target: clipboard_target_to_ffi(request.target()),
            register_kind: portable
                .map_or(VIEM_REGISTER_KIND_NONE, |v| register_kind_to_ffi(v.kind)),
            document_id: self.info.document_id,
            document_revision: self.info.document_revision,
            plain_text,
            first_hard_break,
            hard_break_count,
        });
        Ok(())
    }

    fn push_option(&mut self, option: &ExOptionDisplay) -> Result<(), ViemStatus> {
        let first_file_format = checked_export_count(self.file_formats.len())?;
        let mut text = ViemEffectBytesRef::default();
        let (value_kind, scalar_value) = match &option.value {
            ExOptionValue::String(value) => {
                text = self.text(value)?;
                (VIEM_EX_OPTION_VALUE_STRING, 0)
            }
            ExOptionValue::Boolean(value) => (VIEM_EX_OPTION_VALUE_BOOLEAN, u32::from(*value)),
            ExOptionValue::FileFormat(value) => {
                (VIEM_EX_OPTION_VALUE_FILE_FORMAT, file_format_to_ffi(*value))
            }
            ExOptionValue::FileFormats(values) => {
                self.file_formats
                    .extend(values.iter().copied().map(file_format_to_ffi));
                (VIEM_EX_OPTION_VALUE_FILE_FORMATS, 0)
            }
            ExOptionValue::Number(value) => (VIEM_EX_OPTION_VALUE_NUMBER, *value),
            ExOptionValue::Integer(value) => (VIEM_EX_OPTION_VALUE_NUMBER, *value as u32),
            ExOptionValue::Indentation(_)
            | ExOptionValue::VisibleWhitespace(_)
            | ExOptionValue::Reflow(_) => return Err(ViemStatus::InvalidArgument),
            ExOptionValue::OptionalNumber(value) => {
                (VIEM_EX_OPTION_VALUE_NUMBER, value.unwrap_or(0))
            }
        };
        self.ex_options.push(ViemExOptionDisplay {
            name: ex_option_name_to_ffi(&option.name),
            value_kind,
            scalar_value,
            first_file_format,
            text,
            file_format_count: checked_export_count(self.file_formats.len())?
                .checked_sub(first_file_format)
                .ok_or(ViemStatus::LengthOverflow)?,
        });
        Ok(())
    }

    fn set_path(
        &mut self,
        output: &mut ViemExFrontendRequest,
        path: Option<&str>,
    ) -> Result<(), ViemStatus> {
        if let Some(path) = path {
            output.flags |= VIEM_EX_FRONTEND_HAS_PATH;
            output.text = self.text(path)?;
        }
        Ok(())
    }

    fn push_request(
        &mut self,
        request: &CapturedRequest,
        buffer_revision: Revision,
    ) -> Result<(), ViemStatus> {
        let mut output = ViemExFrontendRequest {
            document_id: self.info.document_id,
            document_revision: self.info.document_revision,
            ..Default::default()
        };
        match request {
            CapturedRequest::ScriptContinuation(token) => {
                output.kind = VIEM_EX_FRONTEND_SCRIPT_CONTINUATION;
                output.window_count = *token;
            }
            CapturedRequest::Application { request, startup } => {
                if *startup {
                    output.flags |= VIEM_EX_FRONTEND_STARTUP_APPLICATION;
                }
                match request {
                    ApplicationRequest::Theme(name) => {
                        output.kind = VIEM_EX_FRONTEND_THEME;
                        output.text = self.text(name)?;
                    }
                    ApplicationRequest::Option { name, value } => {
                        output.kind = VIEM_EX_FRONTEND_APPLICATION_OPTION;
                        output.text = self.text(&format!("{name}={value}"))?;
                    }
                }
            }
            CapturedRequest::Window(window) => export_window(&mut output, window)?,
            CapturedRequest::File(file) => self.export_file(&mut output, file, buffer_revision)?,
            CapturedRequest::Info(info) => {
                self.export_info(&mut output, info)?;
                output.display_text = self.text(&display::request_text(info))?;
            }
            CapturedRequest::Normal(request) => {
                output.kind = VIEM_EX_FRONTEND_NORMAL;
                output.flags |= u32::from(request.literal) * VIEM_EX_FRONTEND_LITERAL;
                output.text = self.text(&request.commands)?;
                set_ex_range(&mut output, Some(&request.range))?;
            }
        }
        self.ex_requests.push(output);
        Ok(())
    }

    fn export_file(
        &mut self,
        output: &mut ViemExFrontendRequest,
        request: &ExFileRequest,
        buffer_revision: Revision,
    ) -> Result<(), ViemStatus> {
        // Writes address source bytes and the host validates them against
        // the buffer's default lineage, even from a view of another projection.
        if matches!(
            request,
            ExFileRequest::Write { .. }
                | ExFileRequest::SaveAs { .. }
                | ExFileRequest::WriteQuit { .. }
                | ExFileRequest::Xit { .. }
        ) {
            output.document_revision = buffer_revision.0;
        }
        match request {
            ExFileRequest::Only { force } => {
                output.kind = VIEM_EX_FRONTEND_ONLY;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
            }
            ExFileRequest::Read { path, after } => {
                output.kind = VIEM_EX_FRONTEND_READ;
                output.hard_line_start = checked_export_count(after.offset)?;
                if after.source {
                    output.flags |= VIEM_EX_FRONTEND_READ_SOURCE;
                }
                self.set_path(output, path.as_deref())?;
            }
            ExFileRequest::File { path, truncate } => {
                output.kind = VIEM_EX_FRONTEND_FILE;
                output.flags |= u32::from(*truncate) * VIEM_EX_FRONTEND_FORCE;
                self.set_path(output, path.as_deref())?;
            }
            ExFileRequest::NavigateArgument {
                target,
                force,
                write_first,
                path,
                line,
            } => {
                use crate::command::argument_list::ExArgumentTarget;
                output.kind = VIEM_EX_FRONTEND_ARGUMENT;
                (output.argument_command, output.argument_count) = match target {
                    ExArgumentTarget::Next(count) => (VIEM_ARGUMENT_NEXT, *count),
                    ExArgumentTarget::Previous(count) => (VIEM_ARGUMENT_PREVIOUS, *count),
                    ExArgumentTarget::First => (VIEM_ARGUMENT_FIRST, 1),
                    ExArgumentTarget::Last => (VIEM_ARGUMENT_LAST, 1),
                    ExArgumentTarget::Index(index) => (VIEM_ARGUMENT_INDEX, *index),
                    ExArgumentTarget::Current => (VIEM_ARGUMENT_CURRENT, 1),
                };
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
                output.flags |= u32::from(*write_first) * VIEM_EX_FRONTEND_WRITE_FIRST;
                if let Some(line) = line {
                    output.flags |= VIEM_EX_FRONTEND_HAS_LINE;
                    output.argument_line = *line;
                }
                self.set_path(output, path.as_deref())?;
            }
            ExFileRequest::EditNewWindow { path } => {
                output.kind = VIEM_EX_FRONTEND_EDIT_NEW_WINDOW;
                self.set_path(output, path.as_deref())?;
            }
            ExFileRequest::CheckTime => {
                output.kind = VIEM_EX_FRONTEND_CHECKTIME;
            }
            ExFileRequest::PrintWorkingDirectory => {
                output.kind = VIEM_EX_FRONTEND_PWD;
            }
            ExFileRequest::ChangeDirectory { path } => {
                output.kind = VIEM_EX_FRONTEND_CD;
                self.set_path(output, path.as_deref())?;
            }
            ExFileRequest::Split {
                path,
                height,
                vertical,
            } => {
                output.kind = VIEM_EX_FRONTEND_SPLIT;
                if *vertical {
                    output.flags |= VIEM_EX_FRONTEND_VERTICAL;
                }
                self.set_path(output, path.as_deref())?;
                if let Some(height) = height {
                    output.flags |= VIEM_EX_FRONTEND_HAS_COUNT;
                    output.window_count = checked_export_count(*height)?;
                }
            }
            ExFileRequest::NewPane { height, vertical } => {
                output.kind = VIEM_EX_FRONTEND_NEW_PANE;
                if *vertical {
                    output.flags |= VIEM_EX_FRONTEND_VERTICAL;
                }
                if let Some(height) = height {
                    output.flags |= VIEM_EX_FRONTEND_HAS_COUNT;
                    output.window_count = checked_export_count(*height)?;
                }
            }
            ExFileRequest::Edit { path, force } => {
                output.kind = VIEM_EX_FRONTEND_EDIT;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
                self.set_path(output, path.as_deref())?;
            }
            ExFileRequest::JumpFileMark { name, linewise } => {
                output.kind = VIEM_EX_FRONTEND_JUMP_FILE_MARK;
                output.window_command = *name as u32;
                output.flags |= u32::from(*linewise) * VIEM_EX_FRONTEND_FORCE;
            }
            ExFileRequest::EditAlternate { force } => {
                output.kind = VIEM_EX_FRONTEND_EDIT_ALTERNATE;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
            }
            ExFileRequest::New { force } => {
                output.kind = VIEM_EX_FRONTEND_NEW;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
            }
            ExFileRequest::Write { path, force, range } => {
                output.kind = VIEM_EX_FRONTEND_WRITE;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
                self.set_path(output, path.as_deref())?;
                set_ex_range(output, range.as_deref())?;
            }
            ExFileRequest::SaveAs { path, force } => {
                output.kind = VIEM_EX_FRONTEND_SAVE_AS;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
                self.set_path(output, Some(path))?;
            }
            ExFileRequest::Quit { force } => {
                output.kind = VIEM_EX_FRONTEND_QUIT;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
            }
            ExFileRequest::Cquit { exit_code } => {
                output.kind = VIEM_EX_FRONTEND_CQUIT;
                output.window_count = u64::from(*exit_code);
            }
            ExFileRequest::QuitAll { force } => {
                output.kind = VIEM_EX_FRONTEND_QUIT_ALL;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
            }
            ExFileRequest::WriteQuit { path, force, range } => {
                output.kind = VIEM_EX_FRONTEND_WRITE_QUIT;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
                self.set_path(output, path.as_deref())?;
                set_ex_range(output, range.as_deref())?;
            }
            ExFileRequest::Xit { path, force } => {
                output.kind = VIEM_EX_FRONTEND_XIT;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
                self.set_path(output, path.as_deref())?;
            }
            ExFileRequest::WriteAll { force } => {
                output.kind = VIEM_EX_FRONTEND_WRITE_ALL;
                output.flags |= u32::from(*force) * VIEM_EX_FRONTEND_FORCE;
            }
        }
        Ok(())
    }

    fn export_info(
        &mut self,
        output: &mut ViemExFrontendRequest,
        info: &CapturedInfo,
    ) -> Result<(), ViemStatus> {
        match info {
            CapturedInfo::Message(message) => {
                output.kind = VIEM_EX_FRONTEND_MESSAGE;
                output.text = self.text(message)?;
            }
            CapturedInfo::Marks {
                names,
                marks: resolved,
            } => {
                output.kind = VIEM_EX_FRONTEND_MARKS;
                let names: String = names.iter().collect();
                output.text = self.text(&names)?;
                output.first_payload = checked_export_count(self.ex_marks.len())?;
                for mark in resolved {
                    let text = self.text(&mark.point.line_text)?;
                    self.ex_marks.push(ViemExMark {
                        name: u32::from(mark.name),
                        utf8_offset: checked_export_count(mark.point.utf8_offset)?,
                        hard_line_index: checked_export_count(mark.point.hard_line_index)?,
                        hard_line_start: checked_export_count(mark.point.hard_line_range.start)?,
                        hard_line_end: checked_export_count(mark.point.hard_line_range.end)?,
                        grapheme_column: checked_export_count(mark.point.grapheme_column)?,
                        line_text: text,
                    });
                }
                output.payload_count = checked_export_count(resolved.len())?;
            }
            CapturedInfo::Registers {
                names,
                registers: resolved,
            } => {
                output.kind = VIEM_EX_FRONTEND_REGISTERS;
                let names: String = names.iter().collect();
                output.text = self.text(&names)?;
                output.first_payload = checked_export_count(self.ex_registers.len())?;
                for register in resolved {
                    let (first_hard_break, hard_break_count) =
                        self.breaks(register.value.hard_break_offsets())?;
                    let text = self.text(&register.value.text)?;
                    self.ex_registers.push(ViemExRegister {
                        name: u32::from(register.name),
                        register_kind: register_kind_to_ffi(register.value.kind),
                        text,
                        first_hard_break,
                        hard_break_count,
                    });
                }
                output.payload_count = checked_export_count(resolved.len())?;
            }
            CapturedInfo::Jumps(resolved) => {
                output.kind = VIEM_EX_FRONTEND_JUMPS;
                output.first_payload = checked_export_count(self.ex_jumps.len())?;
                for jump in resolved {
                    let text = self.text(&jump.point.line_text)?;
                    self.ex_jumps.push(ViemExJump {
                        flags: u32::from(jump.current) * VIEM_EX_JUMP_CURRENT,
                        list_index: checked_export_count(jump.list_index)?,
                        utf8_offset: checked_export_count(jump.point.utf8_offset)?,
                        hard_line_index: checked_export_count(jump.point.hard_line_index)?,
                        hard_line_start: checked_export_count(jump.point.hard_line_range.start)?,
                        hard_line_end: checked_export_count(jump.point.hard_line_range.end)?,
                        grapheme_column: checked_export_count(jump.point.grapheme_column)?,
                        line_text: text,
                    });
                }
                output.payload_count = checked_export_count(resolved.len())?;
            }
            CapturedInfo::Options(displays) => {
                output.kind = VIEM_EX_FRONTEND_OPTIONS;
                output.first_option = checked_export_count(self.ex_options.len())?;
                for display in displays {
                    self.push_option(display)?;
                }
                output.option_count = checked_export_count(displays.len())?;
            }
            CapturedInfo::PrintLines {
                range,
                number,
                list,
                lines: resolved,
            } => {
                output.kind = VIEM_EX_FRONTEND_PRINT_LINES;
                output.flags |= u32::from(*number) * VIEM_EX_FRONTEND_NUMBER;
                output.flags |= u32::from(*list) * VIEM_EX_FRONTEND_LIST;
                set_ex_range(output, Some(range))?;
                output.first_payload = checked_export_count(self.ex_text_lines.len())?;
                for line in resolved {
                    let text = self.text(&line.text)?;
                    self.ex_text_lines.push(ViemExTextLine {
                        hard_line_index: checked_export_count(line.hard_line_index)?,
                        utf8_start: checked_export_count(line.utf8_range.start)?,
                        utf8_end: checked_export_count(line.utf8_range.end)?,
                        text,
                    });
                }
                output.payload_count = checked_export_count(resolved.len())?;
            }
        }
        Ok(())
    }
}
