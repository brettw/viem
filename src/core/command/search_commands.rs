//! Search, find and keyword commands and their operator forms.
use super::operator_motion::exclusive_search_extent;
use super::*;

impl CommandInterpreter {
    /// `K`: look up a keyword with 'keywordprg'. A value beginning with `:`
    /// runs as an Ex command with [count] and the escaped keyword appended;
    /// Viem never starts the external programs Vim would run otherwise.
    pub(super) fn keyword_lookup(
        &mut self,
        document: &mut Document,
        keyword: &str,
        count: Option<usize>,
    ) -> CommandOutput {
        let program = self.vim_options.text("keywordprg");
        let program = if program.is_empty() {
            ":help".to_owned()
        } else {
            program
        };
        let Some(command) = program.strip_prefix(':') else {
            return CommandOutput {
                status: CommandStatus::Error(format!(
                    "'keywordprg' {program:?} is an external program; Viem runs only Ex commands, written with a leading :")),
                ..CommandOutput::complete()
            };
        };
        let mut line = command.to_owned();
        if let Some(count) = count {
            line.push_str(&format!(" {count}"));
        }
        line.push(' ');
        line.push_str(&fname_escape(keyword));
        self.execute_composed_command_line(document, &line)
    }

    /// Visual `K`: the selected text of one line is the keyword.
    pub(super) fn visual_keyword_lookup(
        &mut self,
        document: &mut Document,
    ) -> Result<CommandOutput, DocumentError> {
        let range = self.visual_extent(document).range;
        let lines = document.hard_line_snapshot();
        let text = lines
            .slice_utf8(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let keyword = text.trim_end_matches(['\n', '\r']);
        if keyword.contains(['\n', '\r']) || keyword.is_empty() {
            return Ok(CommandOutput {
                status: CommandStatus::Error("Visual K needs text from one line".into()),
                ..CommandOutput::complete()
            });
        }
        let keyword = keyword.to_owned();
        self.leave_visual();
        let mut output = self.keyword_lookup(document, &keyword, None);
        output.mode_changed = true;
        Ok(output)
    }

    pub(super) fn current_search_range(
        &self,
        document: &Document,
        origin: usize,
        forward: bool,
        count: usize,
    ) -> Result<Option<Range<usize>>, String> {
        let Some((_, pattern)) = self.last_search.as_ref() else {
            return Err("no previous search".into());
        };
        search_presentation::current_search_match(
            &document.hard_line_snapshot(),
            origin,
            forward,
            pattern,
            count,
            self.search_options,
        )
    }

    /// `gn`/`gN`: select a match of the last search pattern in Visual mode,
    /// or extend an existing Visual selection to it.
    pub(super) fn select_search_match(
        &mut self,
        document: &Document,
        forward: bool,
        count: usize,
    ) -> CommandOutput {
        let lines = document.hard_line_snapshot();
        let visual = self
            .visual_anchor
            .filter(|_| matches!(self.mode, Mode::VisualCharacter | Mode::VisualLine));
        // Visual mode searches from just beyond the active end.
        let origin = match (visual, forward) {
            (None, _) => self.cursor,
            (Some(_), true) => lines
                .next_grapheme_boundary(self.cursor)
                .unwrap_or(self.cursor),
            (Some(_), false) => lines
                .previous_grapheme_boundary(self.cursor)
                .unwrap_or(self.cursor),
        };
        let range = match self.current_search_range(document, origin, forward, count) {
            Ok(Some(range)) => range,
            Ok(None) => {
                return CommandOutput {
                    status: CommandStatus::SearchNotFound,
                    ..CommandOutput::complete()
                }
            }
            Err(error) => {
                return CommandOutput {
                    status: CommandStatus::Error(error),
                    ..CommandOutput::complete()
                }
            }
        };
        self.search_highlight_suppressed = false;
        let last = lines
            .previous_grapheme_boundary(range.end)
            .filter(|last| *last >= range.start)
            .unwrap_or(range.start);
        let old = (self.mode, self.cursor);
        let mut output = match visual {
            Some(anchor) => {
                self.mode = Mode::VisualCharacter;
                self.visual_to_line_end = false;
                self.cursor = if forward && self.cursor >= anchor {
                    last
                } else {
                    range.start
                };
                CommandOutput::complete()
            }
            None => {
                let output = self.enter_visual(document, Mode::VisualCharacter, 1, false);
                let (anchor, active) = if forward {
                    (range.start, last)
                } else {
                    (last, range.start)
                };
                self.visual_anchor = Some(anchor);
                self.cursor = active;
                output
            }
        };
        self.preferred_column = None;
        output.mode_changed |= old.0 != self.mode;
        output.cursor_moved |= old.1 != self.cursor;
        output
    }

    pub(super) fn repeat_search(
        &mut self,
        document: &Document,
        opposite: bool,
        count: usize,
    ) -> CommandOutput {
        let Some((mut direction, pattern)) = self.last_search.clone() else {
            return CommandOutput {
                status: CommandStatus::Error("no previous search".into()),
                ..CommandOutput::complete()
            };
        };
        if opposite {
            direction = match direction {
                SearchDirection::Forward => SearchDirection::Backward,
                SearchDirection::Backward => SearchDirection::Forward,
            };
        }
        let origin = self.cursor;
        let output = self.search_pattern(document, direction, &pattern, count);
        self.record_successful_jump(document, origin, output)
    }

    pub(super) fn execute_find(
        &mut self,
        document: &Document,
        find: FindState,
        count: usize,
        remember: bool,
    ) -> CommandOutput {
        let old = self.cursor;
        let lines = document.hard_line_snapshot();
        if remember {
            self.last_find = Some(find.clone());
        }
        let Some(target) = find_character(
            &lines,
            self.cursor,
            &find.needle,
            find.forward,
            find.till,
            count,
        ) else {
            return CommandOutput {
                status: CommandStatus::SearchNotFound,
                ..CommandOutput::complete()
            };
        };
        self.cursor = target;
        self.preferred_column = None;
        CommandOutput {
            cursor_moved: old != self.cursor,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn repeat_find(
        &mut self,
        document: &Document,
        opposite: bool,
        count: usize,
    ) -> CommandOutput {
        let Some(mut find) = self.last_find.clone() else {
            return CommandOutput {
                status: CommandStatus::Error("no previous character find".into()),
                ..CommandOutput::complete()
            };
        };
        if opposite {
            find.forward = !find.forward;
        }
        let old = self.cursor;
        let lines = document.hard_line_snapshot();
        let Some(target) = repeat_find_character(
            &lines,
            self.cursor,
            &find.needle,
            find.forward,
            find.till,
            count,
        ) else {
            return CommandOutput {
                status: CommandStatus::SearchNotFound,
                ..CommandOutput::complete()
            };
        };
        self.cursor = target;
        self.preferred_column = None;
        CommandOutput {
            cursor_moved: old != self.cursor,
            ..CommandOutput::complete()
        }
    }

    pub(super) fn execute_operator_find(
        &mut self,
        document: &mut Document,
        pending: PendingOperator,
        find: FindState,
        repeat: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let count = match effective_operator_count(pending) {
            Ok(count) => count,
            Err(error) => return Ok(CommandOutput::count_error(error)),
        };
        let lines = document.hard_line_snapshot();
        if !repeat {
            self.last_find = Some(find.clone());
        }
        let target = if repeat {
            repeat_find_character(
                &lines,
                self.cursor,
                &find.needle,
                find.forward,
                find.till,
                count,
            )
        } else {
            find_character(
                &lines,
                self.cursor,
                &find.needle,
                find.forward,
                find.till,
                count,
            )
        };
        let Some(target) = target else {
            return Ok(CommandOutput {
                status: CommandStatus::SearchNotFound,
                ..CommandOutput::complete()
            });
        };
        let range = if target < self.cursor {
            target..advance_graphemes(&document.hard_line_snapshot(), self.cursor, 1)
        } else {
            self.cursor..advance_graphemes(&document.hard_line_snapshot(), target, 1)
        };
        self.apply_operator_with_repeat(
            document,
            pending.operator,
            MotionExtent {
                range,
                kind: MotionKind::Characterwise,
            },
            pending.register,
            RepeatTarget::Find(find),
            count,
        )
    }

    pub(super) fn execute_operator_repeat_search(
        &mut self,
        document: &mut Document,
        pending: PendingOperator,
        opposite: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let Some((mut direction, pattern)) = self.last_search.clone() else {
            return Ok(CommandOutput {
                status: CommandStatus::Error("no previous search".into()),
                ..CommandOutput::complete()
            });
        };
        if opposite {
            direction = match direction {
                SearchDirection::Forward => SearchDirection::Backward,
                SearchDirection::Backward => SearchDirection::Forward,
            };
        }
        self.execute_operator_search(
            document,
            pending,
            OperatorSearch {
                direction,
                pattern,
                navigation: Vec::new(),
            },
        )
    }

    pub(super) fn execute_operator_word_search(
        &mut self,
        document: &mut Document,
        pending: PendingOperator,
        forward: bool,
        whole_word: bool,
    ) -> Result<CommandOutput, DocumentError> {
        let word = match search_keyword(document, self.cursor) {
            Ok(Some(word)) => word,
            result => {
                return Ok(CommandOutput {
                    status: CommandStatus::Error(match result {
                        Err(error) => error.to_string(),
                        _ => "no word under cursor".into(),
                    }),
                    ..CommandOutput::complete()
                })
            }
        };
        let escaped = search_regex::escape_literal(&word);
        let pattern = if whole_word {
            format!(r"\b{escaped}\b")
        } else {
            escaped
        };
        let direction = if forward {
            SearchDirection::Forward
        } else {
            SearchDirection::Backward
        };
        let output = self.execute_operator_search(
            document,
            pending,
            OperatorSearch {
                direction,
                pattern: pattern.clone(),
                navigation: Vec::new(),
            },
        )?;
        if matches!(output.status, CommandStatus::Complete) {
            self.last_search = Some((direction, pattern));
        }
        Ok(output)
    }

    pub(super) fn execute_operator_search(
        &mut self,
        document: &mut Document,
        pending: PendingOperator,
        search: OperatorSearch,
    ) -> Result<CommandOutput, DocumentError> {
        let count = match effective_operator_count(pending) {
            Ok(count) => count,
            Err(error) => return Ok(CommandOutput::count_error(error)),
        };
        let destination = match search_destination_with_navigation(
            &document.hard_line_snapshot(),
            self.cursor,
            search.direction,
            &search.pattern,
            count,
            self.search_options,
            &search.navigation,
        ) {
            Ok(Some(destination)) => destination,
            Ok(None) => {
                return Ok(CommandOutput {
                    status: CommandStatus::SearchNotFound,
                    ..CommandOutput::complete()
                });
            }
            Err(error) => {
                return Ok(CommandOutput {
                    status: CommandStatus::Error(error),
                    ..CommandOutput::complete()
                });
            }
        };
        self.search_highlight_suppressed = false;
        let extent = exclusive_search_extent(document, self.cursor, destination);
        self.apply_operator_target_with_jump(
            document,
            pending.operator,
            extent,
            pending.register,
            OperatorTarget {
                repeat: RepeatTarget::Search(search),
                count,
                jump_destination: Some(destination),
            },
        )
    }

    pub(super) fn search_word_at_cursor(
        &mut self,
        document: &Document,
        forward: bool,
        whole_word: bool,
        count: usize,
    ) -> CommandOutput {
        let word = match search_keyword(document, self.cursor) {
            Ok(Some(word)) => word,
            result => {
                return CommandOutput {
                    status: CommandStatus::Error(match result {
                        Err(error) => error.to_string(),
                        _ => "no word under cursor".into(),
                    }),
                    ..CommandOutput::complete()
                }
            }
        };
        let escaped = search_regex::escape_literal(&word);
        let pattern = if whole_word {
            format!(r"\b{escaped}\b")
        } else {
            escaped
        };
        let direction = if forward {
            SearchDirection::Forward
        } else {
            SearchDirection::Backward
        };
        let origin = self.cursor;
        let output = self.search_pattern(document, direction, &pattern, count);
        if !matches!(output.status, CommandStatus::Error(_)) {
            self.last_search = Some((direction, pattern));
        }
        self.record_successful_jump(document, origin, output)
    }

    fn search_pattern(
        &mut self,
        document: &Document,
        direction: SearchDirection,
        pattern: &str,
        count: usize,
    ) -> CommandOutput {
        self.search_pattern_navigated(document, direction, pattern, count, &[])
    }

    pub(super) fn search_pattern_navigated(
        &mut self,
        document: &Document,
        direction: SearchDirection,
        pattern: &str,
        count: usize,
        navigation: &[SearchDirection],
    ) -> CommandOutput {
        let old = self.cursor;
        match search_match_with_navigation(
            &document.hard_line_snapshot(),
            old,
            direction,
            pattern,
            count,
            self.search_options,
            navigation,
        ) {
            Ok(Some(matched_range)) => {
                self.search_highlight_suppressed = false;
                self.cursor = matched_range.start;
                CommandOutput {
                    cursor_moved: self.cursor != old,
                    revealed_search_match: Some(RevealedSearchMatch {
                        document: document.id(),
                        revision: document.revision(),
                        pattern: pattern.to_owned(),
                        options: self.search_options,
                        range: matched_range,
                    }),
                    ..CommandOutput::complete()
                }
            }
            Ok(None) => {
                self.search_highlight_suppressed = false;
                CommandOutput {
                    status: CommandStatus::SearchNotFound,
                    ..CommandOutput::complete()
                }
            }
            Err(error) => CommandOutput {
                status: CommandStatus::Error(error),
                ..CommandOutput::complete()
            },
        }
    }
}

/// Vim's `fnameescape()`: backslashes before characters special in file
/// arguments, and before a leading `+`, `>` or lone `-`.
fn fname_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if " \t\n*?[{`$\\%#'\"|!<".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    if escaped.starts_with(['+', '>']) || escaped == "-" {
        escaped.insert(0, '\\');
    }
    escaped
}

/// A keyword exceeding the regex pattern limit cannot be searched. Read only
/// enough surrounding text to extract a permitted word or report that limit;
/// an arbitrarily long word or combining cluster never allocates a flat document.
pub(super) fn search_keyword(
    document: &Document,
    offset: usize,
) -> Result<Option<String>, search_regex::RegexError> {
    let tree = document.projection().text_tree();
    let limit = search_regex::RegexLimits::default().pattern_bytes;
    let mut start = offset.saturating_sub(limit + 4);
    let mut end = offset.saturating_add(limit + 4).min(tree.byte_len());
    while tree
        .byte_chunk_at(start)
        .first()
        .is_some_and(|byte| byte & 0xc0 == 0x80)
    {
        start += 1;
    }
    while tree
        .byte_chunk_at(end)
        .first()
        .is_some_and(|byte| byte & 0xc0 == 0x80)
    {
        end -= 1;
    }
    let text = tree
        .slice(start..end)
        .expect("scalar-aligned search context");
    let Some(range) = keyword_range(&text, offset - start) else {
        return Ok(None);
    };
    // A window may begin inside a very large combining cluster. Its omitted
    // base character decides whether that preceding cluster belongs to the
    // keyword; a leading combining mark alone cannot decide this correctly.
    if start > 0
        && text
            .graphemes(true)
            .next()
            .is_some_and(|first| range.start == first.len())
    {
        let snapshot = document.hard_line_snapshot();
        if !snapshot.is_grapheme_boundary(start) {
            let previous = snapshot.previous_grapheme_boundary(start).unwrap_or(0);
            let first = std::str::from_utf8(tree.byte_chunk_at(previous))
                .expect("scalar-aligned tree leaf")
                .chars()
                .next();
            if first.is_some_and(|character| character.is_alphanumeric() || character == '_') {
                return Err(search_regex::RegexError::RegexResourceLimit(
                    "pattern length",
                ));
            }
        }
    }
    if range.len() > limit {
        return Err(search_regex::RegexError::RegexResourceLimit(
            "pattern length",
        ));
    }
    Ok(Some(text[range].into()))
}

pub(super) fn keyword_range(text: &str, offset: usize) -> Option<Range<usize>> {
    let current = grapheme_range_at(text, offset)?;
    let is_keyword = |grapheme: &str| {
        grapheme
            .chars()
            .next()
            .is_some_and(|character| character.is_alphanumeric() || character == '_')
    };
    if !is_keyword(&text[current.clone()]) {
        return None;
    }
    // Scan each neighboring grapheme once. Repeated document-wide boundary
    // lookups make an oversized word quadratic before the regex size guard.
    let mut start = current.start;
    for (previous, grapheme) in text[..current.start].grapheme_indices(true).rev() {
        if !is_keyword(grapheme) {
            break;
        }
        start = previous;
    }
    let mut end = current.end;
    for (relative, grapheme) in text[current.end..].grapheme_indices(true) {
        if !is_keyword(grapheme) {
            break;
        }
        end = current.end + relative + grapheme.len();
    }
    Some(start..end)
}
