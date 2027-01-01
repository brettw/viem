//! Vim-compatible command interpretation.
//!
//! This module owns modal and pending parser state. All authoritative text and
//! history live in [`crate::document`]; offsets here are short-lived positions
//! in the document revision synchronously passed to [`CommandInterpreter::handle`].
//!
//! Start in `dispatch` for event checkpoints and mode routing. `controller`
//! handles pending grammar and logical motions. `layout_input` routes commands
//! requiring geometry, including `block_keys` for Visual Block.

mod abbreviations;
pub mod argument_list;
mod block_insert;
mod block_keys;
mod block_operators;
mod block_paste;
mod block_repeat;
mod block_selection;
mod bracket_motion;
pub mod caret;
pub mod clipboard;
#[cfg(test)]
mod code_performance_tests;
mod command_line;
mod command_line_completion;
mod command_line_edit;
mod command_line_register;
mod commit;
pub mod completion;
pub mod composition;
mod controller;
mod delimiter_match;
mod dispatch;
mod edit_mode;
pub mod ex;
mod ex_addresses;
mod ex_commands;
pub mod ex_execute;
pub mod ex_files;
pub(crate) mod ex_global;
mod ex_history;
mod external_input;
mod filename_candidates;
mod global_confirmation;
mod indentation;
mod input_assistance;
mod input_keys;
mod insert_controls;
pub mod insert_motion;
mod insert_session;
mod keypad;
mod layout_input;
pub mod layout_motion;
mod line_mode;
mod literal_input;
pub mod mappings;
mod marks;
mod motion;
mod native_actions;
mod native_block_paste;
mod native_link;
mod navigation;
mod normal;
mod normal_info;
mod number_change;
mod operator_motion;
mod operators;
pub(crate) mod options;
mod paragraph_input;
mod paste;
mod positions;
mod reflow;
mod register_access;
mod registers;
mod repeat;
mod repetition;
mod replay;
mod screen_motion;
pub(crate) mod script_queries;
pub(crate) mod scripting;
mod search_commands;
pub mod search_presentation;
pub mod search_regex;
mod selection;
#[cfg(test)]
mod smart_quote_commands_tests;
mod snapshot_motion;
mod sort;
mod special_registers;
pub mod startup;
mod status;
mod substitute_confirmation;
mod tables;
#[cfg(test)]
mod tests;
mod text;
pub mod text_object;
mod text_queries;
mod typing;
mod typing_style;
mod visual;
pub mod visual_block;
mod visual_operators;
mod whitespace;
pub mod window;
mod word_snapshot;

pub use command_line_edit::{CommandLineEditAction, CommandLineEditRequest, CommandLineSnapshot};
pub use keypad::valid_keypad_code;
pub use line_mode::{LineLocation, LineMode};
pub(crate) use marks::AffectedMarks;
pub use native_actions::{NativeAction, NativeActionKind};
pub(crate) use registers::Registers;
pub use registers::{
    RegisterKind, RegisterReadError, RegisterValue, RegisterValueError, RegisterWriteError,
};
pub(crate) use replay::{
    command_status_stops_compound, ex_normal_target_position, rebase_ex_normal_targets,
};
pub use search_presentation::{
    IncrementalSearchPreview, SearchPresentation, SearchPresentationKey,
};
pub use selection::{NavigationKey, SelectionOptions, SelectionOrigin};
pub use tables::TableSelectionExtent;
pub use whitespace::VisibleWhitespaceSetting;

use crate::document::Format;
use crate::document::{
    Association, BoundaryAffinity, DeletionRecovery, Document, DocumentError, DocumentId,
    FileFormat, FormattedPayloadEdit, FormattedPayloadEditRequest, FormattedTextPayload,
    HardLineSnapshot, HistoryRestorationSnapshot, MappingOutcome, ModelRequest,
    ModelTransactionError, PositionError, PositionMap, PreparedModelTransaction, Revision,
    TextAnchor, TextEdit, UnresolvableAnchor,
};
use crate::layout::{LayoutError, LayoutSnapshot};
use block_operators::{block_register_value, visual_block_error};
use block_paste::{
    appended_block_rows_plan, native_block_row_with_padding, nearest_layout_caret_offset,
    normal_block_insertion_origin,
};
use bracket_motion::{bracket_target, BracketMotion};
use clipboard::{ClipboardCommandContext, ClipboardWriteRequest};
use command_line::push_history;
use commit::{
    command_document_error, command_position_document_error, commit_model_with_cursor,
    commit_typing_payload, delete_with_cursor, prepared_cursor, prepared_payload_caret,
};
use ex::{parse_ex, ExAction};
use ex_execute::{
    commit_ex, prepare_ex, ExExecuteError, ExExecutionContext, ExExecutionState, ExFrontendRequest,
    ExNavigation, ExNormalRequest, ExOptionEffect, ExOptionName, ExOptionValue, ExOutcome,
    ExRegisterEffectKind, ExRegisterKind, ExRegisterReader, ExRegisterValue,
};
use insert_motion::{
    ctrl_u_delete_range_since_snapshot, ctrl_w_delete_range_snapshot,
    ctrl_w_delete_range_with_keywords,
};
use insert_session::one_extended_grapheme;
use layout_motion::{
    align_viewport, g0, g_caret_for_document, g_dollar_for_document, gj, gk, screen_motion,
    viewport_line, HorizontalScroll, LayoutMotionError, ScreenMotion, Viewport, ViewportAlignment,
    ViewportLine, VisualPosition,
};
use navigation::{invalid_percentage, physical_percentage_line};
use operator_motion::{effective_operator_count, OperatorMotion};
use operators::{case_edits, change_case, ordinary_deletion_class};
use paragraph_input::{commit_table_exit, prepared_list_enter_cursor};
use paste::{
    commit_planned_formatted_edits, linewise_register_at_eof, PlannedFormattedEdit,
    StructuredFragment,
};
use positions::mapped_anchor;
use register_access::{external_text_register_value, register_value};
use registers::{is_valid_register, DeletionClass, RegisterReadContext, RegisterWriteEffect};
use repetition::{checked_block_register_rows, checked_register_repetition, repetition_too_large};
use replay::rebase_physical_line;
use screen_motion::{layout_error, layout_required, RowEdge};
use search_commands::search_keyword;
use search_presentation::{search_destination_with_navigation, search_match_with_navigation};
use selection::SelectionBehavior;
use snapshot_motion::{matching_pair, move_sentence};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use text::{
    advance_graphemes, find_character, first_non_blank, grapheme_column, grapheme_range_at,
    is_grapheme_boundary, last_grapheme_on_line, last_non_blank, line_count, line_end, line_range,
    line_start, linewise_range, move_horizontal, move_vertical, move_word_backward, move_word_end,
    move_word_forward, next_grapheme_boundary, next_line_start, normalize_normal_cursor,
    normalize_normal_cursor_snapshot, nth_line_start, position_at_column,
    previous_grapheme_boundary, repeat_find_character,
};
use text_object::{resolve_document_text_object, TextObject, TextObjectKind, TextObjectScope};
use text_queries::{
    cursor_after_linewise_deletion, directional_count, first_nonblank_document,
    is_hard_line_separator, normalize_normal_cursor_document,
};
use typing::remove_inserted_suffix;
use unicode_segmentation::UnicodeSegmentation;
use visual_block::{
    apply_block_edits, delete_text_edits, resolve_block_selection,
    resolve_block_selection_to_line_end, BlockSelection, ResolvedBlockSelection, VisualBlockError,
};

// Headless macro and `:normal` replay recurse through the interpreter. Keep a
// conservative shared ceiling below the native stack limit.
pub(crate) const COMPOUND_REPLAY_LIMIT: usize = 32;
/// Bounds synchronous interpreter work in one macro command.
/// Large documents remain editable because this counts replayed input events,
/// not document content inspected by one event.
pub(crate) const MACRO_REPLAY_EVENT_LIMIT: usize = 100_000;

impl ExRegisterReader for Registers {
    fn read(&self, requested: Option<char>) -> Option<ExRegisterValue> {
        let value = self.get(requested.unwrap_or('"'))?;
        Some(register_to_ex_value(value))
    }
}

struct ContextualExRegisterReader<'a> {
    stored: &'a Registers,
    override_value: Option<(Option<char>, ExRegisterValue)>,
}

impl ExRegisterReader for ContextualExRegisterReader<'_> {
    fn read(&self, requested: Option<char>) -> Option<ExRegisterValue> {
        if let Some((override_name, value)) = &self.override_value {
            if *override_name == requested {
                return Some(value.clone());
            }
        }
        <Registers as ExRegisterReader>::read(self.stored, requested)
    }
}

fn register_to_ex_value(value: &RegisterValue) -> ExRegisterValue {
    let kind = match value.kind {
        RegisterKind::Characterwise => ExRegisterKind::Characterwise,
        RegisterKind::Linewise => ExRegisterKind::Linewise,
        // Ex has no display-space block range. Treat a block register as
        // characterwise there rather than discarding its row separators.
        RegisterKind::Blockwise => ExRegisterKind::Characterwise,
    };
    ExRegisterValue::try_new(
        value.text.clone(),
        kind,
        value.hard_break_offsets().to_vec(),
    )
    .expect("command registers carry validated semantic-break offsets")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Normal,
    Insert,
    Replace,
    VisualCharacter,
    VisualLine,
    VisualBlock,
    CommandLine,
}

/// The active `:`/search prompt. The prompt prefix is represented separately
/// from its editable contents so frontends never have to infer command kind
/// from display text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandLineKind {
    Ex,
    SearchForward,
    SearchBackward,
    Expression,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    NativeAction(NativeAction),
    /// Vim keypad code (20..31 or 40..49), with the usual modifier bits.
    Keypad {
        code: u8,
        modifiers: u8,
    },
    Char(char),
    Escape,
    Enter,
    ShiftEnter,
    /// Insert a paragraph within the current Markdown list item.
    AltEnter,
    Tab,
    BackTab,
    Backspace,
    Delete,
    Left,
    Right,
    WordLeft,
    WordRight,
    ParagraphStart,
    ParagraphEnd,
    NextParagraph,
    Up,
    Down,
    Home,
    End,
    DocumentStart,
    DocumentEnd,
    /// Portable replayable native whole-document selection intention.
    SelectAll,
    /// Platform Copy reads the selection without running a Vim operator.
    CopySelection,
    /// Native Paste follows gVim's menu action, independently of Vim key grammar.
    /// External text pasted into Markdown Preview is interpreted as Markdown.
    PasteClipboard,
    /// Native Paste and Match Style inserts external text literally.
    PasteClipboardMatchingStyle,
    PageUp,
    PageDown,
    Ctrl(char),
    /// Function key 1..=35; modifiers are Shift=1, Control=2, Alt=4, Command=8.
    Function {
        number: u8,
        modifiers: u8,
    },
    /// Native navigation with Shift/Control/Alt/Command modifier bits.
    ModifiedNavigation {
        key: NavigationKey,
        modifiers: u8,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InputEvent {
    Key(Key),
    Text(String),
}

impl InputEvent {
    pub fn key(character: char) -> Self {
        Self::Key(Key::Char(character))
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }
}

impl From<char> for InputEvent {
    fn from(value: char) -> Self {
        Self::key(value)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandStatus {
    Complete,
    Pending,
    Cancelled,
    /// The command is valid, but its exact visual destination is outside the
    /// currently materialized partial layout. The coordinator must leave the
    /// command and document state unchanged while a scheduler extends layout.
    NeedsMoreLayout(LayoutMotionError),
    SearchNotFound,
    CountError(CountError),
    Unsupported(String),
    Error(String),
    RegisterReadError(RegisterReadError),
    RegisterWriteError(RegisterWriteError),
    ExError(ExCommandError),
    VisualBlockError(VisualBlockError),
}

/// Typed failures while parsing or applying a Vim command count.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CountError {
    Overflow,
    ReplayEventBudgetExceeded {
        count: usize,
        events_per_iteration: usize,
        limit: usize,
    },
}

/// Typed failures produced by the Ex parser or revision-bound executor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExCommandError {
    Parse(ex::ExParseError),
    Execute(ExExecuteError),
}

/// An accepted navigation match with the exact source and search policy that
/// produced it. Later commands may change the active pattern or options without
/// moving the cursor; presentation must not reinterpret this range under them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevealedSearchMatch {
    pub document: DocumentId,
    pub revision: Revision,
    pub pattern: String,
    pub options: search_regex::SearchOptions,
    pub range: Range<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandOutput {
    pub status: CommandStatus,
    pub cursor_moved: bool,
    pub document_changed: bool,
    pub mode_changed: bool,
    /// This source transition installed a retained history state rather than
    /// committing a new undo unit. The coordinator uses the stored history
    /// restoration anchors instead of treating the invoking cursor as an
    /// ordinary post-edit position.
    pub history_navigation: bool,
    /// The exact match accepted by an ordinary search navigation in this
    /// command. Presentation can reveal it without repeating the search.
    pub revealed_search_match: Option<RevealedSearchMatch>,
    /// Present after a successfully committed Ex command. This carries typed
    /// host requests plus the exact side effects committed by the controller.
    /// Internal continuations such as `:normal` are consumed before this
    /// output crosses the core coordinator boundary.
    pub ex_outcome: Option<ExOutcome>,
    /// Owned provider writes emitted by successful `+`/`*` register effects.
    /// The caller executes these only after the coordinator turn returns.
    pub clipboard_writes: Vec<ClipboardWriteRequest>,
}

/// Exact, short-lived layout state supplied by the core coordinator for one
/// input event. Commands may update `viewport`; the coordinator publishes the
/// resulting scroll position after interpretation completes.
#[derive(Debug)]
pub struct LayoutCommandContext<'a> {
    snapshot: &'a LayoutSnapshot,
    wrap: bool,
    viewport: Viewport,
    viewport_command: bool,
    /// Horizontal viewport origin of an unwrapped view.
    viewport_left: f32,
    requested_viewport_left: Option<f32>,
}

impl<'a> LayoutCommandContext<'a> {
    pub fn new(snapshot: &'a LayoutSnapshot, wrap: bool, viewport: Viewport) -> Self {
        Self {
            snapshot,
            wrap,
            viewport,
            viewport_command: false,
            viewport_left: 0.0,
            requested_viewport_left: None,
        }
    }

    /// The view's current horizontal origin, used by horizontal scrolling.
    pub fn with_viewport_left(mut self, left: f32) -> Self {
        self.viewport_left = if left.is_finite() { left.max(0.0) } else { 0.0 };
        self
    }

    /// A horizontal origin chosen by `zh`, `zl`, `zs` and related commands.
    pub fn requested_viewport_left(&self) -> Option<f32> {
        self.requested_viewport_left
    }

    pub fn snapshot(&self) -> &'a LayoutSnapshot {
        self.snapshot
    }

    pub fn wrap(&self) -> bool {
        self.wrap
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Explicit scrolling owns its final viewport even at an unchanged
    /// endpoint. A later generic caret reveal must not undo that decision.
    pub fn viewport_command(&self) -> bool {
        self.viewport_command
    }
}

impl CommandOutput {
    /// Policy refusals are ordinary command diagnostics, including through the
    /// native effect batch, rather than an opaque transport failure.
    pub(crate) fn not_modifiable() -> Self {
        let mut output = Self {
            status: CommandStatus::Error(DocumentError::NotModifiable.to_string()),
            ..Self::complete()
        };
        scripting::surface_error_text(&mut output);
        output
    }

    fn complete() -> Self {
        Self {
            status: CommandStatus::Complete,
            cursor_moved: false,
            document_changed: false,
            mode_changed: false,
            history_navigation: false,
            revealed_search_match: None,
            ex_outcome: None,
            clipboard_writes: Vec::new(),
        }
    }

    fn error(message: String) -> Self {
        Self {
            status: CommandStatus::Error(message),
            ..Self::complete()
        }
    }

    fn pending() -> Self {
        Self {
            status: CommandStatus::Pending,
            ..Self::complete()
        }
    }

    pub(crate) fn unsupported(command: impl Into<String>) -> Self {
        Self {
            status: CommandStatus::Unsupported(command.into()),
            ..Self::complete()
        }
    }

    pub(crate) fn count_error(error: CountError) -> Self {
        Self {
            status: CommandStatus::CountError(error),
            ..Self::complete()
        }
    }

    pub(crate) fn merge(&mut self, next: Self) {
        let Self {
            status,
            cursor_moved,
            document_changed,
            mode_changed,
            history_navigation,
            revealed_search_match,
            ex_outcome,
            mut clipboard_writes,
        } = next;
        self.cursor_moved |= cursor_moved;
        self.document_changed |= document_changed;
        self.mode_changed |= mode_changed;
        self.history_navigation |= history_navigation;
        if revealed_search_match.is_some() || cursor_moved || document_changed {
            self.revealed_search_match = revealed_search_match;
        }
        self.status = status;
        if let Some(next_outcome) = ex_outcome {
            match self.ex_outcome.as_mut() {
                Some(outcome) => {
                    if let Err(error) = outcome.try_merge(next_outcome) {
                        // A successful prefix may already be authoritative.
                        // Keep it intact and report the aggregation failure
                        // without obscuring the command's changed bit.
                        self.status = CommandStatus::Error(format!(
                            "compound command output could not merge Ex effects: {error}"
                        ));
                    }
                }
                None => self.ex_outcome = Some(next_outcome),
            }
        }
        self.clipboard_writes.append(&mut clipboard_writes);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Operator {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    Reindent,
    ToggleCase,
    Lowercase,
    Uppercase,
    /// `g?`: Rot13 encoding of ASCII letters.
    Rot13,
    /// `gq`: reflow source, ending on the last selected Preview or formatted hard line.
    Format,
    /// `gw`: source reflow restoring the original text location.
    FormatKeepCursor,
}

impl Operator {
    fn from_g_key(key: Key) -> Option<Self> {
        Some(match key {
            Key::Char('~') => Self::ToggleCase,
            Key::Char('u') => Self::Lowercase,
            Key::Char('U') => Self::Uppercase,
            Key::Char('?') => Self::Rot13,
            Key::Char('q') => Self::Format,
            Key::Char('w') => Self::FormatKeepCursor,
            _ => return None,
        })
    }

    fn doubled_key(self) -> char {
        match self {
            Self::Delete => 'd',
            Self::Change => 'c',
            Self::Yank => 'y',
            Self::Indent => '>',
            Self::Outdent => '<',
            Self::Reindent => '=',
            Self::ToggleCase => '~',
            Self::Lowercase => 'u',
            Self::Uppercase => 'U',
            Self::Rot13 => '?',
            Self::Format => 'q',
            Self::FormatKeepCursor => 'w',
        }
    }

    /// Operators entered through the `g` prefix, whose doubled forms are
    /// spelled both `gXX` and `gXgX`.
    fn is_g_prefixed(self) -> bool {
        matches!(
            self,
            Self::ToggleCase
                | Self::Lowercase
                | Self::Uppercase
                | Self::Rot13
                | Self::Format
                | Self::FormatKeepCursor
        )
    }

    fn is_format(self) -> bool {
        matches!(self, Self::Format | Self::FormatKeepCursor)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PendingOperator {
    operator: Operator,
    operator_count: usize,
    operator_count_explicit: bool,
    motion_count: Option<usize>,
    register: Option<char>,
    g_prefix: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Pending {
    None,
    G {
        count: usize,
        count_explicit: bool,
        register: Option<char>,
    },
    Z {
        count: usize,
        count_explicit: bool,
    },
    /// Uppercase `Z` starts the save-and-close command; lowercase z is viewport grammar.
    SaveQuit,
    Operator(PendingOperator),
    /// Count before `CTRL-W`; `self.count` collects the count after it.
    Window {
        count: Option<usize>,
    },
    ReplaceCharacter {
        count: usize,
        register: Option<char>,
    },
    ReplaceVisual,
    ReplaceVisualBlock,
    Find {
        forward: bool,
        till: bool,
        count: usize,
    },
    OperatorFind {
        operator: PendingOperator,
        forward: bool,
        till: bool,
    },
    /// `[` or `]`, awaiting the key that names the bracket motion.
    Bracket {
        forward: bool,
        count: usize,
    },
    OperatorBracket {
        operator: PendingOperator,
        forward: bool,
    },
    OperatorMark {
        operator: PendingOperator,
        linewise: bool,
    },
    TextObject {
        operator: PendingOperator,
        scope: TextObjectScope,
    },
    VisualTextObject {
        scope: TextObjectScope,
        count: usize,
    },
    SetMark,
    JumpMark {
        linewise: bool,
    },
    MacroRecord,
    MacroPlay {
        count: usize,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FindState {
    needle: String,
    forward: bool,
    till: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct VisualMemory {
    exclusive: bool,
    mode: Mode,
    anchor: usize,
    active: usize,
    to_line_end: bool,
    block: Option<BlockVisualMemory>,
}

/// Revision-stable row identities and display-space edges for an active
/// Visual Block. `BlockSelection` remains the exact, disposable realization
/// for one layout snapshot; these anchors are what survive source edits and
/// reflow.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ActiveVisualBlock {
    anchor: TextAnchor,
    active: TextAnchor,
    anchor_x: f32,
    active_x: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VisualBlockEndpoint {
    Anchor,
    Active,
}

/// A persistent Visual Block is cancelled only when its logical endpoint can
/// no longer be resolved. The diagnostic is retained on the controller so a
/// frontend can distinguish cancellation from an ordinary mode transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VisualBlockRebindError {
    WrongDocument {
        endpoint: VisualBlockEndpoint,
    },
    WrongRevision {
        endpoint: VisualBlockEndpoint,
        expected: Revision,
        actual: Revision,
    },
    AmbiguousAnchor {
        endpoint: VisualBlockEndpoint,
        candidate_count: usize,
    },
    UnresolvableAnchor {
        endpoint: VisualBlockEndpoint,
        reason: UnresolvableAnchor,
    },
    EndpointNotInLayout {
        endpoint: VisualBlockEndpoint,
        offset: usize,
        affinity: BoundaryAffinity,
    },
    InvalidSelection(VisualBlockError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum VisualBlockRebindStatus {
    Inactive,
    AwaitingLayout,
    Rebound,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BlockVisualMemory {
    anchor_affinity: BoundaryAffinity,
    active_affinity: BoundaryAffinity,
    anchor_x: f32,
    active_x: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SearchDirection {
    Forward,
    Backward,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct CommandLineBuffer {
    input: String,
    selection_anchor: Option<usize>,
    cursor: usize,
    history_index: Option<usize>,
    history_prefix: Option<String>,
    draft: String,
    completion: Option<command_line_completion::FilenameCompletion>,
}

impl CommandLineBuffer {
    fn delete_selection(&mut self) -> bool {
        let Some(anchor) = self.selection_anchor.take() else {
            return false;
        };
        let range = anchor.min(self.cursor)..anchor.max(self.cursor);
        self.input.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.detach_from_history();
        !range.is_empty()
    }
    fn insert(&mut self, text: &str) {
        if self.accept_completion_input(self.cursor..self.cursor, text) {
            return;
        }
        self.delete_selection();
        self.input.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.detach_from_history();
    }

    fn set(&mut self, text: String) {
        self.completion = None;
        self.selection_anchor = None;
        self.input = text;
        self.cursor = self.input.len();
    }

    fn detach_from_history(&mut self) {
        self.history_index = None;
        self.history_prefix = None;
        self.draft = self.input.clone();
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CommandLineState {
    kind: CommandLineKind,
    buffer: CommandLineBuffer,
    register_insert: Option<command_line_register::RegisterInsertion>,
    return_mode: Mode,
    count: usize,
    operator: Option<PendingOperator>,
    retained_visual_range: Option<std::sync::Arc<ex_addresses::ResolvedExRange>>,
    incremental_navigation: Vec<SearchDirection>,
    incremental_navigation_input: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InsertPlacement {
    Before,
    After,
    LineStart,
    /// `gI`: the first column of the line in the view's line meaning.
    LineColumnOne,
    LineEnd,
    OpenBelow,
    OpenAbove,
    Replace,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ReplaceJournalEntry {
    autoindent: bool,
    /// Byte range start in the current formatted snapshot while this entry is
    /// at the journal frontier. Earlier entries may have different UTF-8
    /// lengths than the graphemes they replaced, so this cannot be inferred
    /// from an original column.
    start: usize,
    inserted: String,
    original: Option<String>,
    source_record: Option<crate::document::RecordedReplacement>,
}

impl ReplaceJournalEntry {
    fn frontier(&self) -> Option<usize> {
        self.source_record
            .as_ref()
            .map(|record| record.after_cursor)
            .or_else(|| self.start.checked_add(self.inserted.len()))
    }
}

/// Snapshot-independent redo program for one uninterrupted Insert or Replace
/// session. Adjacent text events are coalesced while semantic editing keys
/// remain explicit so replay resolves them against its destination text.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct EditSessionProgram {
    steps: Vec<EditSessionStep>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EditSessionStep {
    CopiedCharacter(String),
    UndoBreak,
    JoinedHorizontalMove(isize),
    LiteralText(String),
    TypingStyle(typing_style::RepeatedTypingStyle),
    Text(RegisterValue),
    ListEnter,
    ListParagraph,
    IndentedEnter,
    Tab,
    ShiftIndent { outdent: bool },
    ResetIndent { restore: bool },
    CloseComment(char),
    HardBreak,
    ListIndent { unindent: bool },
    Backspace,
    Delete,
    DeleteWord,
    DeleteToLineStart,
}

impl EditSessionProgram {
    fn append_text(&mut self, value: &RegisterValue) {
        if value.text.is_empty() {
            return;
        }
        if let Some(EditSessionStep::Text(payload)) = self.steps.last_mut() {
            payload.append_inserted_payload(value);
        } else {
            self.steps.push(EditSessionStep::Text(value.clone()));
        }
    }

    fn push(&mut self, step: EditSessionStep) {
        self.steps.push(step);
    }
}

/// Code context an Insert Enter starts from.
#[derive(Clone, Copy, Debug)]
struct CodeEnterContext {
    indented_start: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct InsertSession {
    placement: InsertPlacement,
    /// `None` means an unsupported discontinuity made this session
    /// non-repeatable; finishing it publishes an explicit no-op instead of
    /// retaining a stale older dot command.
    repeat_program: Option<EditSessionProgram>,
    /// Actual inserted payload since the last explicit cursor discontinuity.
    /// This is independent of whether the session can be encoded as a dot
    /// repeat recipe and becomes Vim's read-only `.` register on completion.
    last_inserted: RegisterValue,
    entry_count: usize,
    /// Internal count/dot replay must update Replace restoration state without
    /// recursively appending steps or expanding the `.` register payload.
    replaying_program: bool,
    /// A successful Normal change executed through Insert/Replace Ctrl-O owns
    /// dot until this session records another edit fragment.
    preserve_normal_repeat: bool,
    unit_floor: usize,
    /// Exact physical change destination while its new empty source line has
    /// no visible editing caret. Both points follow checked source maps.
    source_destination: Option<crate::document::SourcePoint>,
    source_floor: Option<crate::document::SourcePoint>,
    repeat_operator: Option<OperatorRepeat>,
    repeat_visual_operator: Option<VisualOperatorRepeat>,
    /// Character-at-a-time undo for the uninterrupted Replace-mode frontier.
    /// Operations that make these snapshot-local offsets ambiguous clear the
    /// journal explicitly rather than trying to reconstruct overwritten text
    /// from the current document.
    replace_journal: Vec<ReplaceJournalEntry>,
    /// Formatted start of an indented code block that an Enter in this
    /// session rewrote as a supporting fence for its new blank last row.
    /// Leaving Insert restores the indented spelling when it can.
    indented_code_fence: Option<usize>,
    /// A paragraph that Down opened after a final table row. Until it
    /// changes, leaving it by Escape or Up removes it again.
    table_exit: Option<TableExitRetraction>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TableExitRetraction {
    revision: Revision,
    at: usize,
    origin: usize,
    affinity: BoundaryAffinity,
    /// The history states before and after the exit, which was the only
    /// change in its undo unit.
    before: crate::document::HistoryLocation,
    after: crate::document::HistoryLocation,
}

impl InsertSession {
    /// Record user input once, independently of model preparation or commit.
    /// Count/dot replay updates restoration state but must not grow its own
    /// recipe or the last-insert register, nor take ownership from Ctrl-O.
    fn record_edit(
        &mut self,
        update: impl FnOnce(Option<&mut EditSessionProgram>, &mut RegisterValue),
    ) {
        if !self.replaying_program {
            self.preserve_normal_repeat = false;
            update(self.repeat_program.as_mut(), &mut self.last_inserted);
        }
    }

    fn record_step(&mut self, step: EditSessionStep) {
        self.record_edit(|program, _| {
            if let Some(program) = program {
                program.push(step);
            }
        });
    }

    fn record_inserted(&mut self, value: &RegisterValue, step: Option<EditSessionStep>) {
        self.record_inserted_intent(value, value, step);
    }

    fn record_inserted_intent(
        &mut self,
        value: &RegisterValue,
        intent: &RegisterValue,
        step: Option<EditSessionStep>,
    ) {
        self.record_edit(|program, inserted| {
            if let Some(program) = program {
                if let Some(step) = step {
                    program.push(step);
                } else {
                    program.append_text(intent);
                }
            }
            inserted.append_inserted_payload(value);
        });
    }

    fn record_deleted(&mut self, removed: &str, step: EditSessionStep) {
        self.record_edit(|program, inserted| {
            if let Some(program) = program {
                program.push(step);
            }
            remove_inserted_suffix(inserted, removed);
        });
    }
}

/// The deferred edit being collected after a Visual Block insert command.
///
/// Unlike ordinary Insert mode, the source is not changed while the payload is
/// typed. Escape commits every row through one `Document::apply_edits` call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VisualBlockInsertKind {
    Insert,
    Append,
    Change,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct VisualBlockInsertRow {
    insertion_offset: usize,
    ranges: Vec<Range<usize>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct VisualBlockInsertSession {
    kind: VisualBlockInsertKind,
    document_id: DocumentId,
    revision: Revision,
    rows: Vec<VisualBlockInsertRow>,
    payload: String,
    literal_ranges: Vec<Range<usize>>,
    cancel_collection: bool,
    count: usize,
    register: Option<char>,
    replaced: Option<RegisterValue>,
    cursor_target: usize,
    repeat_shape: VisualBlockRepeatShape,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OperatorRepeat {
    operator: Operator,
    target: RepeatTarget,
    count: usize,
    register: Option<char>,
}

/// Snapshot-independent size of a Visual Character or Visual Line selection.
///
/// Vim repeats the size of a completed Visual operation from the current
/// cursor. A multiline character selection is not a flat character count: it
/// retains its line count and the selected width on its final line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VisualRepeatShape {
    CharacterSingleLine {
        grapheme_count: usize,
        to_line_end: bool,
    },
    CharacterMultiLine {
        hard_line_count: usize,
        last_line_grapheme_count: usize,
        to_line_end: bool,
    },
    Line {
        hard_line_count: usize,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct VisualOperatorRepeat {
    operator: Operator,
    shape: VisualRepeatShape,
    application_count: usize,
    register: Option<char>,
}

/// Snapshot-independent display geometry for a repeated Visual Block change.
///
/// The endpoint-caret span is stored as finite IEEE bits so repeat recipes
/// remain exactly comparable without retaining an old layout snapshot. At
/// replay time both vertical endpoints and every row edge are hit-tested again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct VisualBlockRepeatShape {
    visual_row_count: usize,
    endpoint_x_span_bits: u32,
    to_line_end: bool,
}

impl VisualBlockRepeatShape {
    fn endpoint_x_span(self) -> f32 {
        f32::from_bits(self.endpoint_x_span_bits)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum VisualBlockRepeatAction {
    Operator {
        operator: Operator,
        register: Option<char>,
    },
    Replace {
        replacement: RegisterValue,
    },
    Shift {
        operator: Operator,
        application_count: usize,
    },
    Join {
        insert_space: bool,
    },
    NumberChange {
        count: usize,
        subtract: bool,
        progressive: bool,
    },
    Insert {
        kind: VisualBlockInsertKind,
        payload: String,
        literal_ranges: Vec<Range<usize>>,
        cancel_collection: bool,
        application_count: usize,
        register: Option<char>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct VisualBlockRepeat {
    shape: VisualBlockRepeatShape,
    action: VisualBlockRepeatAction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OperatorSearch {
    direction: SearchDirection,
    pattern: String,
    navigation: Vec<SearchDirection>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OperatorTarget {
    repeat: RepeatTarget,
    count: usize,
    jump_destination: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ExNormalTarget {
    pub(crate) anchor: TextAnchor,
    pub(crate) hard_line_id: u64,
    pub(crate) domain: ex_addresses::ExLineDomain,
    pub(crate) source: Option<crate::document::SourcePoint>,
    /// The end of a source line target's terminator, which bounds what an
    /// edit must remove for the line to count as deleted.
    pub(crate) source_end: Option<crate::document::SourcePoint>,
}

/// A compound command which the serial core coordinator must replay one input
/// event at a time. Keeping this out of `CommandOutput` prevents an internal
/// continuation from crossing the public controller boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ReplayPlan {
    /// The same physical key continues after its first edit is published, so
    /// the rest of the command resolves against the new revision's layout.
    /// It is neither recorded again nor a separate undo unit.
    ContinueAfterPublication(InputEvent),
    Mapping(mappings::MappingReplayPlan),
    Macro(MacroReplayPlan),
    ExNormal(ExNormalReplayPlan),
    Script(scripting::ScriptPlan),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MacroReplayPlan {
    pub(crate) register: char,
    pub(crate) iterations: usize,
    pub(crate) events: Vec<InputEvent>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExNormalReplayPlan {
    pub(crate) global: bool,
    pub(crate) global_map: Option<Box<PositionMap>>,
    pub(crate) literal: bool,
    pub(crate) events: Vec<InputEvent>,
    pub(crate) targets: Vec<Option<ExNormalTarget>>,
}

impl ExNormalReplayPlan {
    pub(crate) fn bound_target(
        &self,
        document: &Document,
        index: usize,
    ) -> Result<Option<ExNormalTarget>, PositionError> {
        let Some(mut target) = self.targets[index] else {
            return Ok(None);
        };
        if let Some(map) = self.global_map.as_ref() {
            if let Some(source) = target.source {
                target.source = match map.source_position_map() {
                    Some(source_map) if target.is_physical_line() => {
                        match rebase_physical_line(document, &target, source_map)? {
                            Some((start, end)) => {
                                target.source_end = Some(end);
                                Some(start)
                            }
                            None => return Ok(None),
                        }
                    }
                    Some(source_map) => match source_map.map_source_point(
                        source,
                        Association::AfterInsertion,
                        DeletionRecovery::PreferFollowingThenPreceding,
                    )? {
                        MappingOutcome::Exact(point)
                        | MappingOutcome::Moved(point)
                        | MappingOutcome::RecoveredFromProvenance(point) => Some(point),
                        MappingOutcome::CollapsedByDeletion(_)
                        | MappingOutcome::Ambiguous(_)
                        | MappingOutcome::Unresolvable(_) => return Ok(None),
                    },
                    None if source.revision() == map.target_revision() => Some(source),
                    None => return Ok(None),
                };
            }
            target.anchor = match map.map_text_anchor(target.anchor)? {
                MappingOutcome::Exact(anchor)
                | MappingOutcome::Moved(anchor)
                | MappingOutcome::RecoveredFromProvenance(anchor) => anchor,
                MappingOutcome::CollapsedByDeletion(_)
                | MappingOutcome::Ambiguous(_)
                | MappingOutcome::Unresolvable(_)
                    if target.source.is_none() =>
                {
                    return Ok(None)
                }
                _ => target.anchor,
            };
        }
        Ok(Some(target))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CommandStep {
    pub(crate) output: CommandOutput,
    pub(crate) replay: Option<ReplayPlan>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RepeatTarget {
    ViewLine(line_mode::LineShape, usize),
    VisualViewLine(line_mode::LineShape, usize),
    PhysicalLineAddress(OperatorMotion),
    Motion(OperatorMotion),
    Lines,
    TextObject(TextObject),
    Find(FindState),
    Mark { name: char, linewise: bool },
    Search(OperatorSearch),
    Characters,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RepeatAction {
    Noop,
    NumberChange {
        count: usize,
        subtract: bool,
    },
    DeleteForward {
        count: usize,
    },
    DeleteBackward {
        count: usize,
    },
    ReplaceCharacter {
        count: usize,
        value: RegisterValue,
    },
    Insert {
        placement: InsertPlacement,
        program: EditSessionProgram,
        count: usize,
    },
    Join {
        count: usize,
        insert_space: bool,
    },
    Operator {
        command: OperatorRepeat,
        edits: Option<EditSessionProgram>,
    },
    VisualOperator {
        command: VisualOperatorRepeat,
        edits: Option<EditSessionProgram>,
    },
    VisualReplace {
        shape: VisualRepeatShape,
        value: RegisterValue,
    },
    VisualJoin {
        shape: VisualRepeatShape,
        insert_space: bool,
    },
    /// Visual `CTRL-A`/`CTRL-X`, progressive with `g`.
    VisualNumberChange {
        shape: VisualRepeatShape,
        count: usize,
        subtract: bool,
        progressive: bool,
    },
    VisualBlock(VisualBlockRepeat),
    Paste {
        before: bool,
        follow: bool,
        count: usize,
        register: char,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MotionKind {
    Characterwise,
    Linewise,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct MotionExtent {
    range: Range<usize>,
    kind: MotionKind,
}

fn text_object_extent(
    document: &Document,
    object: TextObject,
    mut range: Range<usize>,
) -> MotionExtent {
    if object.kind == TextObjectKind::Paragraph && document.format().is_literal() {
        if let Ok(last) = document.hard_line_snapshot().line_at_offset(range.end) {
            if range.end == last.content_range().end {
                range.end = last.linewise_range().end;
            }
        }
        MotionExtent {
            range,
            kind: MotionKind::Linewise,
        }
    } else {
        MotionExtent {
            range,
            kind: MotionKind::Characterwise,
        }
    }
}

/// Buffer/session-owned Vim state temporarily installed into the active view
/// interpreter for one serial command dispatch.
///
/// This is a compatibility bridge while parsing and execution still live in
/// one `CommandInterpreter`: presentation and pending grammar remain per-view,
/// while registers, marks, histories, and repeat recipes have one
/// authoritative owner in the core buffer. `registers` is this buffer's copy
/// of the application-wide bank.
#[derive(Clone, Debug)]
pub(crate) struct BufferCommandState {
    mappings: mappings::KeyMappings,
    pub(crate) registers: Registers,
    drop_register: Option<RegisterValue>,
    pub(crate) marks: BTreeMap<char, usize>,
    pub(crate) file_mark_generations: BTreeMap<char, u64>,
    search_history: Vec<String>,
    ex_history: Vec<String>,
    last_command_line: Option<String>,
    last_expression: Option<String>,
    affected_insert_unit: Option<u64>,
    /// Marks at Vim's maximum column: `']` after a linewise yank and `'>`
    /// after a linewise Visual selection. `getpos()` reports that column.
    line_end_marks: std::collections::BTreeSet<char>,
    expression_history: Vec<String>,
    ex_state: ExExecutionState,
    fileformats: Vec<FileFormat>,
    search_options: search_regex::SearchOptions,
    pub(crate) selection_options: SelectionOptions,
    search_highlight_suppressed: bool,
    last_search: Option<(SearchDirection, String)>,
    last_repeat: Option<RepeatAction>,
    recording: Option<(char, Vec<InputEvent>)>,
    last_macro: Option<char>,
    /// Buffer-owned `textwidth`: inherited default plus optional override.
    pub(crate) text_width: crate::document::TextWidthSetting,
    pub(crate) reflow_options: crate::document::ReflowOptions,
    pub(crate) indentation: crate::document::IndentationSetting,
    /// Shared Vim script state: variables, functions, commands, autocmds.
    script: crate::vimscript::ScriptState,
    /// Values of Vim options outside the core `:set` implementation.
    vim_options: options::VimOptions,
}

/// Per-view Vim controller state.
#[derive(Clone, Debug)]
pub struct CommandInterpreter {
    table_cells: Option<tables::TableCellSelection>,
    table_tab_selection: bool,
    mappings: mappings::KeyMappings,
    mapping_pending: Vec<Key>,
    pub(crate) pending_yank_event: Option<scripting::YankEvent>,
    pub(crate) script_register_context: Option<char>,
    pub(crate) executing_macro: Option<char>,
    mapping_suppressed: bool,
    mode: Mode,
    selection_behavior: SelectionBehavior,
    select_visual_return: SelectionBehavior,
    selection_exclusive: bool,
    selection_return_mode: Mode,
    select_register_pending: bool,
    select_delete_register: Option<char>,
    select_visual_once: bool,
    select_visual_just_started: bool,
    select_visual_yanked: bool,
    cursor: usize,
    position_revision: Option<Revision>,
    boundary_affinity: BoundaryAffinity,
    visual_position: Option<VisualPosition>,
    desired_x: Option<f32>,
    preferred_column: Option<usize>,
    visual_anchor: Option<usize>,
    /// Initial whole word or line of the current pointer gesture; rebased with the
    /// selection anchors so dragging back across it can reverse direction.
    pointer_word_origin: Option<Range<usize>>,
    /// Complete clicked grapheme, retained through native drag reversal and
    /// rebased through document edits using inward-associated stable anchors.
    pointer_character_origin: Option<Range<usize>>,
    /// Whether hard-line `$` established the moving edge of the active
    /// character/line Visual selection. Vim carries this sentinel through
    /// vertical extension and dot repeats it to the target line end.
    visual_to_line_end: bool,
    visual_block: Option<BlockSelection>,
    active_visual_block: Option<ActiveVisualBlock>,
    visual_block_rebind_error: Option<VisualBlockRebindError>,
    /// Vim's window-local CTRL-D/CTRL-U row amount. `None` means derive half
    /// of the currently visible visual rows; an explicit count replaces it.
    half_page_scroll_rows: Option<usize>,
    count: Option<usize>,
    /// Discards the remainder of one overflowing decimal token so its tail
    /// cannot accidentally become a second, executable count.
    count_overflowed: bool,
    register_pending: bool,
    requested_register: Option<char>,
    clipboard_copy_as_seen: bool,
    pending: Pending,
    registers: Registers,
    command_line_state: Option<CommandLineState>,
    expression_prompt: Option<Box<special_registers::ExpressionPrompt>>,
    expression_input: Option<RegisterValue>,
    alternate_artifact: Option<crate::document::ArtifactPath>,
    current_artifact: Option<crate::document::ArtifactPath>,
    drop_register: Option<RegisterValue>,
    substitute_confirmation: Option<Box<substitute_confirmation::SubstituteConfirmation>>,
    search_history: Vec<String>,
    ex_history: Vec<String>,
    last_command_line: Option<String>,
    last_expression: Option<String>,
    affected_insert_unit: Option<u64>,
    /// Marks at Vim's maximum column: `']` after a linewise yank and `'>`
    /// after a linewise Visual selection. `getpos()` reports that column.
    line_end_marks: std::collections::BTreeSet<char>,
    expression_history: Vec<String>,
    ex_state: ExExecutionState,
    wrap: bool,
    number: bool,
    line_mode: LineMode,
    /// Whether the view chose a line mode other than its format's default.
    /// Otherwise the view follows the default when the format changes.
    line_mode_explicit: bool,
    /// Native Paste inserts external text without typing assistance.
    native_paste: bool,
    line_layout: Option<LayoutSnapshot>,
    ex_address_endpoints: Option<ex_addresses::ExAddressEndpointCache>,
    physical_cursor: Option<line_mode::PhysicalCursor>,
    visual_source_anchor: Option<crate::document::SourcePoint>,
    fileformats: Vec<FileFormat>,
    search_options: search_regex::SearchOptions,
    selection_options: SelectionOptions,
    search_highlight_suppressed: bool,
    last_search: Option<(SearchDirection, String)>,
    last_repeat: Option<RepeatAction>,
    insert_session: Option<InsertSession>,
    /// A paragraph that Normal-mode Down opened after a final table row.
    /// Until it changes, moving away from it in Normal removes it again.
    normal_table_exit: Option<TableExitRetraction>,
    typing_style: typing_style::TypingStyle,
    input_assistance: input_assistance::InputAssistance,
    literal_input: Option<literal_input::LiteralInput>,
    insert_controls: insert_controls::InsertControls,
    visual_block_insert: Option<VisualBlockInsertSession>,
    replaying: bool,
    last_find: Option<FindState>,
    pub(crate) marks: BTreeMap<char, usize>,
    pub(crate) file_mark_generations: BTreeMap<char, u64>,
    file_mark_ownership: u32,
    jumps: Vec<usize>,
    jumps_revision: Option<Revision>,
    previous_jump_anchor: Option<TextAnchor>,
    jump_index: usize,
    /// Positions of the buffer's changes, oldest first (`g;`, `g,`). Every
    /// view records each change; the index is this view's place in the list.
    changes: Vec<usize>,
    change_index: usize,
    /// Undo-unit identity of the latest recorded change, and whether that
    /// change opened a new entry (Vim's `b_new_change`).
    last_change_unit: Option<(u64, bool)>,
    last_visual: Option<VisualMemory>,
    status_input: String,
    recording: Option<(char, Vec<InputEvent>)>,
    last_macro: Option<char>,
    compound_replay_depth: usize,
    pub(crate) global_replay_depth: usize,
    /// Running Vim scripts (command lines with several commands, sourced
    /// files, functions); interactive confirmation is unavailable inside.
    pub(crate) script_depth: u32,
    macro_recording_suppressed: bool,
    /// Core-facing dispatch asks compound commands to emit a replay plan.
    /// Direct `CommandInterpreter` users replay recursively instead; the
    /// coordinator remains the product execution boundary.
    plan_compound_replay: bool,
    tracking_positions: bool,
    affected_change_marks: Option<(Revision, marks::AffectedMarks)>,
    pending_replay: Option<ReplayPlan>,
    insert_normal_once: Option<Mode>,
    ctrl_o_just_started: bool,
    /// Set for the publication turn only when Ctrl-O completion reopens the
    /// surrounding edit group after its Normal command has finished.
    reopened_group_after_insert_normal_once: bool,
    /// One-turn external register inputs. Never exported as buffer state.
    clipboard_context: ClipboardCommandContext,
    /// Effects accumulated by low-level register policy until the enclosing
    /// command output is published or rolled back.
    pending_clipboard_writes: Vec<ClipboardWriteRequest>,
    /// Buffer-owned `textwidth`, bridged through the buffer command state.
    text_width: crate::document::TextWidthSetting,
    reflow_options: crate::document::ReflowOptions,
    indentation: crate::document::IndentationSetting,
    generated_indent: Option<indentation::GeneratedIndent>,
    restored_indent: Option<usize>,
    visible_whitespace: VisibleWhitespaceSetting,
    /// Canonical language selecting the reflow comment profile.
    reflow_language: Option<String>,
    /// The buffer's Vim script state, shared by its views.
    script: crate::vimscript::ScriptState,
    /// A host command or editor action staged by a running script; the
    /// next submitted command line executes it directly.
    script_action: Option<scripting::ScriptAction>,
    /// Synchronous native lifecycle callbacks may edit the core but cannot
    /// start another native operation or publish an application option.
    pub(crate) native_requests_blocked: bool,
    /// `v:count` for `<expr>` mappings while they evaluate.
    script_count: Option<usize>,
    /// Text of a `<Cmd>` mapping command line being collected.
    cmd_key: Option<String>,
    /// An abbreviation's keys are being input; they cannot expand again.
    expanding_abbreviation: bool,
    /// Values of Vim options outside the core `:set` implementation.
    vim_options: options::VimOptions,
}

#[derive(Clone, Debug)]
pub(crate) struct CommandPositionAnchors {
    revision: Revision,
    cursor: TextAnchor,
    visual_anchor: Option<TextAnchor>,
    pointer_word_origin: Option<(TextAnchor, TextAnchor)>,
    pointer_character_origin: Option<(TextAnchor, TextAnchor)>,
    /// True when the invoking active Visual Character selection occupied one
    /// hard line. Vim retains the old byte columns for `gv` after a same-line
    /// destructive operator (clamped against the result), while cross-line
    /// and linewise endpoints follow the edit map and commonly collapse.
    active_visual_was_single_hard_line: bool,
    marks: BTreeMap<char, TextAnchor>,
    jumps: Vec<TextAnchor>,
    changes: Vec<TextAnchor>,
    last_visual: Option<(TextAnchor, TextAnchor)>,
    /// Logical endpoints of the active revision-bound Visual Block. If an
    /// invoking edit remembers that block while leaving Visual mode, these
    /// are the source-revision anchors used to publish the new memory.
    visual_block_memory: Option<(TextAnchor, TextAnchor)>,
    /// Persistent row identities for an active Visual Block. These may differ
    /// from its current hit-tested corner carets after a reflow.
    active_visual_block: Option<(TextAnchor, TextAnchor)>,
    insert_unit_floor: Option<TextAnchor>,
}

impl CommandPositionAnchors {
    pub(crate) fn revision(&self) -> Revision {
        self.revision
    }

    pub(crate) fn history_snapshot(&self) -> HistoryRestorationSnapshot {
        HistoryRestorationSnapshot::new(self.cursor, self.marks.clone())
    }
}

impl Default for CommandInterpreter {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandInterpreter {
    pub fn new() -> Self {
        Self {
            mappings: Default::default(),
            mapping_pending: Vec::new(),
            pending_yank_event: None,
            script_register_context: None,
            executing_macro: None,
            mapping_suppressed: false,
            mode: Mode::Normal,
            table_cells: None,
            table_tab_selection: false,
            selection_behavior: SelectionBehavior::Visual,
            select_visual_return: SelectionBehavior::Select,
            selection_exclusive: false,
            selection_return_mode: Mode::Normal,
            select_register_pending: false,
            select_delete_register: None,
            select_visual_once: false,
            select_visual_just_started: false,
            select_visual_yanked: false,
            cursor: 0,
            position_revision: None,
            boundary_affinity: BoundaryAffinity::Downstream,
            visual_position: None,
            desired_x: None,
            preferred_column: None,
            visual_anchor: None,
            pointer_word_origin: None,
            pointer_character_origin: None,
            visual_to_line_end: false,
            visual_block: None,
            active_visual_block: None,
            visual_block_rebind_error: None,
            half_page_scroll_rows: None,
            count: None,
            count_overflowed: false,
            register_pending: false,
            requested_register: None,
            clipboard_copy_as_seen: false,
            pending: Pending::None,
            registers: Registers::default(),
            command_line_state: None,
            expression_prompt: None,
            expression_input: None,
            alternate_artifact: None,
            current_artifact: None,
            drop_register: None,
            substitute_confirmation: None,
            search_history: Vec::new(),
            ex_history: Vec::new(),
            last_command_line: None,
            last_expression: None,
            affected_insert_unit: None,
            line_end_marks: std::collections::BTreeSet::new(),
            expression_history: Vec::new(),
            ex_state: ExExecutionState::default(),
            wrap: false,
            number: false,
            line_mode: LineMode::Visual,
            line_mode_explicit: false,
            native_paste: false,
            line_layout: None,
            ex_address_endpoints: None,
            physical_cursor: None,
            visual_source_anchor: None,
            fileformats: vec![FileFormat::Unix, FileFormat::Dos],
            search_options: search_regex::SearchOptions::default(),
            selection_options: SelectionOptions::default(),
            search_highlight_suppressed: false,
            last_search: None,
            last_repeat: None,
            insert_session: None,
            normal_table_exit: None,
            typing_style: Default::default(),
            input_assistance: Default::default(),
            literal_input: None,
            insert_controls: Default::default(),
            visual_block_insert: None,
            replaying: false,
            last_find: None,
            marks: BTreeMap::new(),
            file_mark_generations: BTreeMap::new(),
            file_mark_ownership: (1 << 26) - 1,
            jumps: Vec::new(),
            jumps_revision: None,
            previous_jump_anchor: None,
            changes: Vec::new(),
            change_index: 0,
            last_change_unit: None,
            jump_index: 0,
            last_visual: None,
            status_input: String::new(),
            recording: None,
            last_macro: None,
            compound_replay_depth: 0,
            global_replay_depth: 0,
            script_depth: 0,
            macro_recording_suppressed: false,
            plan_compound_replay: false,
            tracking_positions: false,
            affected_change_marks: None,
            pending_replay: None,
            insert_normal_once: None,
            ctrl_o_just_started: false,
            reopened_group_after_insert_normal_once: false,
            clipboard_context: ClipboardCommandContext::default(),
            pending_clipboard_writes: Vec::new(),
            text_width: crate::document::TextWidthSetting::default(),
            reflow_options: crate::document::ReflowOptions::default(),
            indentation: Default::default(),
            generated_indent: None,
            restored_indent: None,
            visible_whitespace: Default::default(),
            reflow_language: None,
            script: crate::vimscript::ScriptState::new(),
            script_action: None,
            native_requests_blocked: false,
            script_count: None,
            cmd_key: None,
            expanding_abbreviation: false,
            vim_options: Default::default(),
        }
    }

    pub(crate) fn export_buffer_state(&self) -> BufferCommandState {
        BufferCommandState {
            mappings: self.mappings.clone(),
            registers: self.registers.clone(),
            drop_register: self.drop_register.clone(),
            file_mark_generations: self.file_mark_generations.clone(),
            marks: self
                .marks
                .iter()
                .filter(|(name, _)| **name != '\'')
                .map(|(name, offset)| (*name, *offset))
                .collect(),
            search_history: self.search_history.clone(),
            ex_history: self.ex_history.clone(),
            last_command_line: self.last_command_line.clone(),
            last_expression: self.last_expression.clone(),
            affected_insert_unit: self.affected_insert_unit,
            line_end_marks: self.line_end_marks.clone(),
            expression_history: self.expression_history.clone(),
            ex_state: self.ex_state.clone(),
            fileformats: self.fileformats.clone(),
            search_options: self.search_options,
            selection_options: self.selection_options.clone(),
            search_highlight_suppressed: self.search_highlight_suppressed,
            last_search: self.last_search.clone(),
            last_repeat: self.last_repeat.clone(),
            recording: self.recording.clone(),
            last_macro: self.last_macro,
            text_width: self.text_width,
            reflow_options: self.reflow_options.clone(),
            indentation: self.indentation,
            script: self.script.clone(),
            vim_options: self.vim_options.clone(),
        }
    }

    pub(crate) fn install_buffer_state(&mut self, state: &BufferCommandState) {
        self.mappings.clone_from(&state.mappings);
        self.registers.clone_from(&state.registers);
        self.drop_register.clone_from(&state.drop_register);
        let previous = self.marks.get(&'\'').copied();
        self.marks.clone_from(&state.marks);
        if let Some(previous) = previous {
            self.marks.insert('\'', previous);
        }
        self.file_mark_generations
            .clone_from(&state.file_mark_generations);
        self.search_history.clone_from(&state.search_history);
        self.ex_history.clone_from(&state.ex_history);
        self.last_command_line.clone_from(&state.last_command_line);
        self.last_expression.clone_from(&state.last_expression);
        self.affected_insert_unit = state.affected_insert_unit;
        self.line_end_marks.clone_from(&state.line_end_marks);
        self.expression_history
            .clone_from(&state.expression_history);
        self.ex_state.clone_from(&state.ex_state);
        self.fileformats.clone_from(&state.fileformats);
        self.search_options = state.search_options;
        self.selection_options = state.selection_options.clone();
        self.search_highlight_suppressed = state.search_highlight_suppressed;
        self.last_search.clone_from(&state.last_search);
        self.last_repeat.clone_from(&state.last_repeat);
        self.recording.clone_from(&state.recording);
        self.last_macro = state.last_macro;
        self.text_width = state.text_width;
        if self.reflow_options.comments() != state.reflow_options.comments() {
            self.generated_indent = None;
        }
        self.reflow_options = state.reflow_options.clone();
        self.reflow_options
            .set_language(self.reflow_language.as_deref());
        let defaults = state.indentation.defaults();
        self.reflow_options.set_continuation_defaults(
            defaults.continue_comments_on_enter,
            defaults.continue_comments_on_open_line,
        );
        self.indentation = state.indentation;
        self.script = state.script.clone();
        self.vim_options.clone_from(&state.vim_options);
    }

    /// Adopt a newer application register bank written by another buffer.
    pub(crate) fn install_registers(&mut self, registers: &Registers) {
        self.registers.clone_from(registers);
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Tab presents a nonempty cell as a Visual selection while keeping
    /// the insertion session alive. Its undo group still belongs to this
    /// view, including on a second Tab or a switch to another writer.
    pub(crate) fn holds_input_edit_group(&self, document: &Document) -> bool {
        matches!(self.mode, Mode::Insert | Mode::Replace)
            || self.table_tab_selection
            || self.holds_substitute_confirmation_group(document)
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Install a literal string as the buffer's forward search target without
    /// moving the cursor or entering command-line mode. Native "Use Selection
    /// for Find" uses this after the coordinator has validated the exact
    /// core-owned Visual selection. Escaping here keeps arbitrary prose (and
    /// regex metacharacters in it) literal while `n`/`N` continue through the
    /// ordinary Vim search engine.
    pub(crate) fn set_literal_search_pattern(&mut self, literal: &str) -> bool {
        if literal.is_empty() {
            return false;
        }
        self.last_search = Some((
            SearchDirection::Forward,
            search_regex::escape_literal(literal),
        ));
        self.search_highlight_suppressed = false;
        true
    }

    /// Native gutters and Ex share this view-local presentation option.
    pub fn number(&self) -> bool {
        self.number
    }
    pub fn set_number(&mut self, enabled: bool) {
        self.number = enabled;
    }

    pub(crate) fn set_layout_options(&mut self, wrap: bool) {
        self.wrap = wrap;
    }

    pub fn boundary_affinity(&self) -> BoundaryAffinity {
        self.boundary_affinity
    }

    pub fn visual_position(&self) -> Option<VisualPosition> {
        self.visual_position
    }

    pub fn desired_x(&self) -> Option<f32> {
        self.desired_x
    }

    pub fn visual_anchor(&self) -> Option<usize> {
        self.visual_anchor
    }

    pub fn visual_block(&self) -> Option<&BlockSelection> {
        self.visual_block.as_ref()
    }

    /// Resolve the active linear Visual selection to the exact logical
    /// half-open range consumed by operators. Keeping this query beside the
    /// command implementation prevents presentation adapters from separately
    /// approximating Character- and Linewise inclusive endpoint rules.
    pub(crate) fn linear_visual_selection_range(
        &self,
        document: &Document,
    ) -> Option<Range<usize>> {
        matches!(self.mode, Mode::VisualCharacter | Mode::VisualLine)
            .then(|| self.visual_extent(document).range)
    }

    /// Whether the active Visual Block right edge follows each row's semantic
    /// end rather than a fixed x coordinate.
    pub(crate) fn visual_block_to_line_end(&self) -> bool {
        self.mode == Mode::VisualBlock && self.visual_to_line_end
    }

    /// Reports the deferred Visual Block insert/change currently collecting
    /// text. No document bytes change until Escape commits the batch.
    pub fn visual_block_insert_kind(&self) -> Option<VisualBlockInsertKind> {
        self.visual_block_insert
            .as_ref()
            .map(|session| session.kind)
    }

    pub fn visual_block_insert_payload(&self) -> Option<&str> {
        self.visual_block_insert
            .as_ref()
            .map(|session| session.payload.as_str())
    }

    pub fn command_line(&self) -> Option<&str> {
        self.command_line_state
            .as_ref()
            .map(|state| state.buffer.input.as_str())
    }

    pub fn command_line_kind(&self) -> Option<CommandLineKind> {
        self.command_line_state.as_ref().map(|state| state.kind)
    }

    pub fn command_line_cursor(&self) -> Option<usize> {
        self.command_line_state
            .as_ref()
            .map(|state| state.buffer.cursor)
    }

    pub fn wrap_option(&self) -> bool {
        self.wrap
    }

    pub fn fileformats_option(&self) -> &[FileFormat] {
        &self.fileformats
    }

    pub fn is_recording_macro(&self) -> bool {
        self.recording.is_some()
    }
}

#[derive(Clone, Copy, Debug)]
enum Motion {
    Horizontal(isize),
    ArrowHorizontal(isize),
    InsertionHorizontal(isize),
    Vertical(isize),
    LineStart,
    FirstNonBlank,
    LineEnd,
    InsertionLineEnd,
    WordForward(bool),
    WordEnd(bool),
    WordBackward(bool),
    WordEndBackward(bool),
    LastNonBlank,
    Column(usize),
    LineOffsetFirstNonBlank(isize),
    Sentence(bool),
    Paragraph(bool),
}
