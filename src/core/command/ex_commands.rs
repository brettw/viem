//! Execute Ex commands and publish option and register effects.
use super::*;

impl CommandInterpreter {
    pub(super) fn execute_ex_command(
        &mut self,
        document: &mut Document,
        input: &str,
    ) -> CommandOutput {
        self.execute_ex_command_with_visual_range(document, input, None)
    }

    pub(super) fn execute_ex_command_with_visual_range(
        &mut self,
        document: &mut Document,
        input: &str,
        retained: Option<&ex_addresses::ResolvedExRange>,
    ) -> CommandOutput {
        if let Some(result) = self.mappings.execute(input) {
            self.mapping_pending.clear();
            return match result {
                Ok(()) => CommandOutput::complete(),
                Err(message) => CommandOutput {
                    status: CommandStatus::Error(message),
                    ..CommandOutput::complete()
                },
            };
        }
        let mut command = match parse_ex(input) {
            Ok(command) => command,
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::ExError(ExCommandError::Parse(error)),
                    mode_changed: true,
                    ..CommandOutput::complete()
                };
            }
        };
        if let ExAction::PutExpression(expression) = &command.action {
            if !expression.is_empty() {
                self.last_expression = Some(expression.clone());
            }
            command.action = ExAction::Put {
                register: Some('='),
            };
        }
        if let ExAction::DeleteMarks { names } = &command.action {
            if (command.bang && !names.is_empty()) || (!command.bang && names.is_empty()) {
                return CommandOutput {
                    status: CommandStatus::ExError(ExCommandError::Execute(
                        ExExecuteError::UnsupportedCommand(
                            "Use :delmarks {marks} or :delmarks!".into(),
                        ),
                    )),
                    ..CommandOutput::complete()
                };
            }
            if command.bang {
                self.marks.retain(|name, _| !name.is_ascii_lowercase());
            } else {
                for name in names {
                    // A deletion gets a new application-wide generation, including
                    // when the current owner is another buffer.
                    if name.is_ascii_uppercase() {
                        self.set_named_mark(*name);
                    }
                    self.marks.remove(&marks::canonical_mark(*name));
                }
            }
            return CommandOutput::complete();
        }
        if self.global_replay_depth > 0 && !ex_global::allowed(&command.action) {
            return ex_global::ex_error(ExExecuteError::UnsupportedGlobalCommand);
        }
        // :global binds a matching source line, not the cell or soft line
        // that contained the match. Deleting its first wrapped fragment
        // could otherwise change a completely different cell.
        if self.global_replay_depth > 0
            && command.range.is_none()
            && matches!(command.action, ExAction::Delete(_))
            && document
                .projection()
                .table_at(self.cursor)
                .is_some_and(|grid| grid.html.is_some() || grid.columns.len() > 1)
        {
            return ex_global::ex_error(ExExecuteError::Document(DocumentError::UnsupportedTableEdit(
                "Editing across table cell boundaries requires a cell selection or a row action.",
            )));
        }
        let addresses = match self.prepare_ex_addresses_with_visual_range(
            document,
            &command,
            retained,
            search_regex::RegexLimits::default(),
        ) {
            Ok(addresses) => addresses,
            Err(ex_addresses::ExAddressResolutionError::Execute(error)) => {
                return ex_global::ex_error(error)
            }
            Err(ex_addresses::ExAddressResolutionError::Layout(error)) => {
                return layout_error(error)
            }
        };
        let address_search = addresses.search.clone();
        if let ExAction::Mark { name } = command.action {
            // Vim marks the first non-blank of the range's last line.
            let start = match &addresses.range {
                Some(range) => range.end.content.start,
                None => document
                    .hard_line_snapshot()
                    .line_at_offset(self.cursor)
                    .map_or(self.cursor, |line| line.content_range().start),
            };
            let offset = first_nonblank_document(document, &document.hard_line_snapshot(), start);
            self.set_named_mark_at(name, offset);
            return CommandOutput {
                mode_changed: true,
                ..CommandOutput::complete()
            };
        }
        if matches!(command.action, ExAction::Global { .. }) {
            return self.execute_ex_global(document, &command, &addresses);
        }
        if let ExAction::Delete(arguments) | ExAction::Yank(arguments) = &command.action {
            if let Err(mut output) = self.require_register_write_kind(
                arguments.register,
                matches!(command.action, ExAction::Yank(_)),
            ) {
                output.mode_changed = true;
                return output;
            }
        }
        let contextual_register = match &command.action {
            ExAction::Put { register } => {
                let name = register.unwrap_or('"');
                match self.read_register_value_for_put(document, name) {
                    Ok(Some(value))
                        if matches!(name, '+' | '*' | '%' | '/' | ':' | '#' | '~' | '=')
                            || self.clipboard_register(name) != name =>
                    {
                        Some((*register, register_to_ex_value(&value)))
                    }
                    Ok(_) => None,
                    Err(error) => {
                        return CommandOutput {
                            status: CommandStatus::RegisterReadError(error),
                            mode_changed: true,
                            ..CommandOutput::complete()
                        };
                    }
                }
            }
            _ => None,
        };
        let register_reader = ContextualExRegisterReader {
            stored: &self.registers,
            override_value: contextual_register,
        };
        let records_jump = matches!(
            command.action,
            ExAction::Substitute(_) | ExAction::RepeatSubstitute { .. }
        );
        let old_cursor = self.cursor;
        let retained_column = (!self.vim_options.flag("startofline")
            && matches!(
                command.action,
                ExAction::GoToLine(_) | ExAction::Delete(_) | ExAction::Shift { .. }
            ))
        .then(|| options::logical_column(&document.hard_line_snapshot(), self.cursor));
        let jump_origin = records_jump.then(|| {
            document.text_point(old_cursor).ok().and_then(|point| {
                document
                    .text_anchor(
                        point,
                        Association::AfterInsertion,
                        BoundaryAffinity::Downstream,
                        DeletionRecovery::PreferFollowingThenPreceding,
                    )
                    .ok()
            })
        });
        let jump_origin = jump_origin.flatten();
        let context = ExExecutionContext {
            resolved_addresses: Some(addresses),
            current_line: document
                .hard_line_at_offset(
                    self.cursor
                        .min(document.projection().text_tree().byte_len()),
                )
                .expect("a command cursor resolves to one hard line"),
            wrap: self.wrap,
            number: self.number,
            fileformats: self.fileformats.clone(),
            search_options: self.search_options,
            selection_options: self.selection_options.clone(),
            text_width: self.text_width,
            reflow_options: self.reflow_options.clone(),
            indentation: self.indentation,
            last_search_pattern: address_search
                .as_ref()
                .or(self.last_search.as_ref())
                .map(|(_, pattern)| pattern.clone()),
            visible_whitespace: self.visible_whitespace.clone(),
            vim_options: self.vim_options.clone(),
        };
        let plan = match prepare_ex(
            document,
            &self.ex_state,
            &context,
            &command,
            &register_reader,
        ) {
            Ok(plan) => plan,
            Err(ExExecuteError::NeedsPolicy(ex_execute::ExPolicyRequest::ConfirmSubstitution(
                preview,
            ))) => {
                return self.begin_substitute_confirmation(document, *preview);
            }
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::ExError(ExCommandError::Execute(error)),
                    mode_changed: true,
                    ..CommandOutput::complete()
                };
            }
        };
        if self.native_requests_blocked
            && plan.outcome.frontend_requests.iter().any(|request| {
                matches!(
                    request,
                    ExFrontendRequest::File(_)
                        | ExFrontendRequest::Window(_)
                        | ExFrontendRequest::Application(_)
                )
            })
        {
            return scripting::native_request_error();
        }
        // Substitution can record a jump before the coordinator gets its
        // transaction result. Rebase retained jumps first so deduplication
        // never interprets old byte offsets in the newly edited text.
        let jump_anchors = if records_jump {
            match self
                .jumps
                .iter()
                .map(|offset| {
                    document
                        .text_anchor(
                            document.text_point(*offset)?,
                            Association::AfterInsertion,
                            BoundaryAffinity::Downstream,
                            DeletionRecovery::PreferFollowingThenPreceding,
                        )
                        .map_err(command_position_document_error)
                })
                .collect::<Result<Vec<_>, DocumentError>>()
            {
                Ok(anchors) => anchors,
                Err(error) => {
                    return CommandOutput {
                        status: CommandStatus::Error(error.to_string()),
                        ..CommandOutput::complete()
                    }
                }
            }
        } else {
            Vec::new()
        };
        let mut outcome = match commit_ex(document, &mut self.ex_state, plan) {
            Ok(outcome) => outcome,
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::ExError(ExCommandError::Execute(error)),
                    mode_changed: true,
                    ..CommandOutput::complete()
                };
            }
        };
        if let Some(range) = outcome.affected_marks {
            self.set_affected_change_marks(document, range.start, range.end);
        }
        if records_jump {
            if let Some(transaction) = outcome.model_transaction() {
                let map = transaction.text_position_map();
                self.jumps = jump_anchors
                    .into_iter()
                    .map(|anchor| {
                        mapped_anchor(map, anchor)
                            .expect("published transaction maps retained jumps")
                            .expect("retained jump has deletion recovery")
                    })
                    .collect();
                self.jumps_revision = Some(document.revision());
            }
        }
        if let Some(search) = address_search {
            self.last_search = Some(search);
            self.search_highlight_suppressed = false;
        }
        if outcome.suppress_search_highlight {
            self.search_highlight_suppressed = true;
        }
        if matches!(
            command.action,
            ExAction::Substitute(_) | ExAction::RepeatSubstitute { .. }
        ) {
            // Vim's substitute pattern becomes the last search pattern while
            // retaining the previous search direction. Publish it only after
            // commit so every failed Ex path leaves search state untouched.
            if let Some(pattern) = self.ex_state.previous_substitute_pattern() {
                let direction = self
                    .last_search
                    .as_ref()
                    .map_or(SearchDirection::Forward, |(direction, _)| *direction);
                self.last_search = Some((direction, pattern.to_owned()));
                self.search_highlight_suppressed = false;
            }
        }

        if let Some(index) = outcome
            .frontend_requests
            .iter()
            .position(|request| matches!(request, ExFrontendRequest::Normal(_)))
        {
            let ExFrontendRequest::Normal(request) = outcome.frontend_requests.remove(index) else {
                unreachable!("the located Ex request is Normal")
            };
            if self.plan_compound_replay {
                let Some(targets) = self.ex_normal_targets(document, &request) else {
                    return CommandOutput {
                        status: CommandStatus::Error(
                            ":normal range could not be bound to stable document blocks".into(),
                        ),
                        mode_changed: true,
                        ex_outcome: Some(outcome),
                        ..CommandOutput::complete()
                    };
                };
                self.pending_replay = Some(ReplayPlan::ExNormal(ExNormalReplayPlan {
                    global: false,
                    global_map: None,
                    literal: request.literal,
                    events: mappings::script_keys(request.commands.as_bytes())
                        .into_iter()
                        .map(InputEvent::Key)
                        .collect(),
                    targets,
                }));
                return CommandOutput {
                    status: CommandStatus::Complete,
                    cursor_moved: self.cursor != old_cursor,
                    mode_changed: true,
                    ex_outcome: Some(outcome),
                    ..CommandOutput::complete()
                };
            }
            let mut normal_output = self.execute_ex_normal(document, &request);
            outcome.document_changed |= normal_output.document_changed;
            if let Some(nested) = normal_output.ex_outcome.take() {
                if let Err(error) = outcome.try_merge(nested) {
                    normal_output.status = CommandStatus::Error(format!(
                        ":normal could not merge committed Ex effects: {error}"
                    ));
                }
            }
            normal_output.cursor_moved |= self.cursor != old_cursor;
            normal_output.mode_changed = true;
            normal_output.ex_outcome = Some(outcome);
            return normal_output;
        }

        self.apply_ex_register_effects(document, &outcome);
        self.apply_ex_option_effects(&outcome.option_effects);
        self.apply_vim_option_effects(&outcome.vim_option_effects);
        let mapped_jump_origin = jump_origin.and_then(|origin| {
            outcome
                .model_transaction()
                .map_or(Some(origin.offset()), |transaction| {
                    mapped_anchor(transaction.text_position_map(), origin)
                        .ok()
                        .flatten()
                })
        });
        let jump_was_taken = records_jump
            && matches!(
                outcome.navigation,
                Some(ExNavigation::TextOffset(offset)) if offset != old_cursor
            );
        match outcome.navigation {
            Some(ExNavigation::TextOffset(offset)) => {
                self.cursor = normalize_normal_cursor_document(
                    document,
                    &document.hard_line_snapshot(),
                    offset,
                );
                self.boundary_affinity = BoundaryAffinity::Downstream;
            }
            Some(ExNavigation::PhysicalSourceOffset(source)) => {
                self.cursor = document
                    .visible_point_for_source(source, true)
                    .expect("Ex source navigation was verified before publication");
                self.boundary_affinity = BoundaryAffinity::Downstream;
                self.remember_physical_cursor(document, source);
            }
            Some(ExNavigation::HistoryRestoration) => {
                self.cursor = normalize_normal_cursor_document(
                    document,
                    &document.hard_line_snapshot(),
                    self.cursor
                        .min(document.projection().text_tree().byte_len()),
                );
            }
            None => {
                if outcome.document_changed {
                    self.cursor = normalize_normal_cursor_document(
                        document,
                        &document.hard_line_snapshot(),
                        self.cursor
                            .min(document.projection().text_tree().byte_len()),
                    );
                }
            }
        }
        if let Some(column) = retained_column {
            self.cursor =
                options::at_logical_column(&document.hard_line_snapshot(), self.cursor, column);
            self.physical_cursor = None;
        }
        self.preferred_column = None;
        self.visual_position = None;
        self.desired_x = None;
        if let Some(origin) = mapped_jump_origin.filter(|_| jump_was_taken) {
            self.record_jump(document, origin, self.cursor);
        }
        CommandOutput {
            status: CommandStatus::Complete,
            // An explicit post-transaction cursor is authoritative even if its
            // ordinal equals the old one. Otherwise the coordinator would map
            // it again through the edit (for example :sort starting at zero).
            cursor_moved: self.cursor != old_cursor
                || (outcome.document_changed
                    && matches!(
                        outcome.navigation,
                        Some(ExNavigation::TextOffset(_) | ExNavigation::PhysicalSourceOffset(_))
                    )),
            document_changed: outcome.document_changed,
            mode_changed: true,
            history_navigation: matches!(
                outcome.navigation,
                Some(ExNavigation::HistoryRestoration)
            ),
            revealed_search_match: None,
            ex_outcome: Some(outcome),
            clipboard_writes: Vec::new(),
        }
    }

    fn apply_ex_register_effects(&mut self, document: &Document, outcome: &ExOutcome) {
        for effect in &outcome.register_effects {
            let value = match effect.value.kind {
                ExRegisterKind::Characterwise => RegisterValue::try_new(
                    effect.value.text.clone(),
                    RegisterKind::Characterwise,
                    effect.value.hard_break_offsets().to_vec(),
                )
                .expect("Ex register effects carry validated semantic-break offsets"),
                ExRegisterKind::Linewise => {
                    let mut text = effect.value.text.clone();
                    let mut hard_break_offsets = effect.value.hard_break_offsets().to_vec();
                    let ends_with_hard_break = hard_break_offsets
                        .last()
                        .is_some_and(|offset| offset.saturating_add(1) == text.len());
                    if !ends_with_hard_break {
                        hard_break_offsets.push(text.len());
                        text.push('\n');
                    }
                    RegisterValue::try_new(text, RegisterKind::Linewise, hard_break_offsets)
                        .expect("Ex linewise register effects carry valid hard breaks")
                }
            };
            match effect.kind {
                ExRegisterEffectKind::Yank => {
                    self.yank_register(effect.requested, value);
                    self.note_affected_range(document, effect.range.clone(), false, false);
                    self.set_line_end_mark(']', true);
                }
                ExRegisterEffectKind::Delete => {
                    self.delete_register(effect.requested, value, DeletionClass::Large)
                }
            }
        }
    }

    /// The option values an Ex command sees, without address context.
    pub(crate) fn option_context(&self) -> ExExecutionContext {
        ExExecutionContext {
            wrap: self.wrap,
            number: self.number,
            fileformats: self.fileformats.clone(),
            search_options: self.search_options,
            selection_options: self.selection_options.clone(),
            text_width: self.text_width,
            reflow_options: self.reflow_options.clone(),
            indentation: self.indentation,
            visible_whitespace: self.visible_whitespace.clone(),
            vim_options: self.vim_options.clone(),
            ..ExExecutionContext::default()
        }
    }

    fn apply_vim_option_effects(&mut self, effects: &[options::VimOptionEffect]) {
        for effect in effects {
            self.vim_options.apply(effect);
            if effect.name == "history" {
                let limit = effect.new_value.number() as usize;
                self.ex_history
                    .drain(..self.ex_history.len().saturating_sub(limit));
                self.search_history
                    .drain(..self.search_history.len().saturating_sub(limit));
            }
            if effect.name == "filetype" {
                let language = effect.new_value.text();
                self.reflow_options
                    .set_language((!language.is_empty()).then_some(language.as_str()));
                self.generated_indent = None;
            }
        }
    }

    fn apply_ex_option_effects(&mut self, effects: &[ExOptionEffect]) {
        for effect in effects {
            match (&effect.name, &effect.new_value) {
                (ExOptionName::AutoSelect, ExOptionValue::Boolean(value)) => {
                    self.selection_options.autoselect = *value
                }
                (ExOptionName::ShiftSelect, ExOptionValue::Boolean(value)) => {
                    self.selection_options.shiftselect = *value
                }
                (ExOptionName::KeyModel, ExOptionValue::String(value)) => {
                    self.selection_options.keymodel = value.clone()
                }
                (ExOptionName::SelectMode, ExOptionValue::String(value)) => {
                    self.selection_options.selectmode = value.clone()
                }
                (_, ExOptionValue::Reflow(value)) => {
                    if self.reflow_options.comments() != value.comments()
                        || self.reflow_options.language() != value.language()
                    {
                        self.generated_indent = None;
                    }
                    self.reflow_options = value.clone();
                }
                (_, ExOptionValue::Indentation(value)) => self.indentation = *value,
                (_, ExOptionValue::VisibleWhitespace(value)) => {
                    self.visible_whitespace = value.clone()
                }
                (ExOptionName::HlSearch, ExOptionValue::Boolean(value)) => {
                    self.search_options.hlsearch = *value;
                    if *value {
                        self.search_highlight_suppressed = false;
                    }
                }
                (ExOptionName::IncSearch, ExOptionValue::Boolean(value)) => {
                    self.search_options.incsearch = *value
                }
                (ExOptionName::IgnoreCase, ExOptionValue::Boolean(value)) => {
                    self.search_options.ignorecase = *value
                }
                (ExOptionName::SmartCase, ExOptionValue::Boolean(value)) => {
                    self.search_options.smartcase = *value
                }
                (ExOptionName::WrapScan, ExOptionValue::Boolean(value)) => {
                    self.search_options.wrapscan = *value
                }
                (ExOptionName::Wrap, ExOptionValue::Boolean(value)) => self.wrap = *value,
                (ExOptionName::Number, ExOptionValue::Boolean(value)) => self.number = *value,
                (ExOptionName::TextWidth, ExOptionValue::OptionalNumber(value)) => {
                    self.text_width.set_local(*value);
                }
                (ExOptionName::FileFormats, ExOptionValue::FileFormats(value)) => {
                    self.fileformats.clone_from(value);
                }
                (ExOptionName::FileFormat, ExOptionValue::FileFormat(_)) => {
                    // The document mutation is authoritative for `fileformat`.
                }
                _ => {}
            }
        }
    }
}
