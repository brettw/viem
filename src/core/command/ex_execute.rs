//! Execution planning for parsed Ex commands.
//!
//! This module deliberately separates preparation from commit. Preparation is
//! read-only and stages document mutations, register changes, view-option
//! changes, navigation, and frontend work in one [`ExPlan`]. The coordinator
//! can therefore validate every effect before committing the document change.
//!
//! Substitution uses the versioned portable Regex v2 language and semantic
//! hard-line assertions. Replacement captures retain their formatted content.

mod regions;
pub use super::ex_addresses::{ExLineDomain, ResolvedExAddresses, ResolvedExLine, ResolvedExRange};

use std::fmt;
use std::ops::Range;

use super::search_regex::{
    CompiledRegex, ExpandedFragment, RegexError, RegexInput, RegexLimits, RegexWork,
    ReplacementTemplate,
};
use unicode_segmentation::UnicodeSegmentation;

use super::ex::{
    AddressBase, ExAction, ExAddress, ExCommand, ExRange, OptionAction, OptionOperation,
    RangeSeparator, RepeatPattern, SetOperation, SetScope, Substitute, SubstituteFlags,
};
use crate::document::{
    ArtifactWriteCompletionStatus, BoundaryAffinity, CommittedModelTransaction, Document,
    DocumentError, DocumentId, FileFormat, FormattedPayloadEdit, FormattedPayloadEditRequest,
    FormattedPayloadError, FormattedTextPayload, HardLineSnapshot, HardLineTransfer,
    HistoryBoundary, HistoryChangeNumber, HistoryLocation, HistoryNavigationRequest, ModelRequest,
    ModelTransactionError, PreparedArtifactWrite, Revision, SourceToTextError, TextEdit,
};

/// An inclusive, zero-based range of hard lines.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HardLineRange {
    pub start: usize,
    pub end: usize,
}

impl HardLineRange {
    pub fn new(start: usize, end: usize) -> Result<Self, ExExecuteError> {
        if start > end {
            return Err(ExExecuteError::InvertedRange { start, end });
        }
        Ok(Self { start, end })
    }

    pub fn line_count(self) -> usize {
        self.end - self.start + 1
    }
}

/// View/buffer state needed to interpret an Ex command without reaching into
/// the frontend or the main command interpreter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExExecutionContext {
    /// Zero-based current hard line.
    pub current_line: usize,
    /// Exact addresses bound against the current view; absent for document-only callers.
    pub resolved_addresses: Option<ResolvedExAddresses>,
    pub wrap: bool,
    pub number: bool,
    pub fileformats: Vec<FileFormat>,
    pub search_options: super::search_regex::SearchOptions,
    pub selection_options: super::SelectionOptions,
    /// Buffer-owned `textwidth` state.
    pub text_width: crate::document::TextWidthSetting,
    pub reflow_options: crate::document::ReflowOptions,
    pub indentation: crate::document::IndentationSetting,
    pub visible_whitespace: super::VisibleWhitespaceSetting,
    pub last_search_pattern: Option<String>,
    /// Values of Vim options outside Viem's `:set` implementation.
    pub vim_options: super::options::VimOptions,
}

impl Default for ExExecutionContext {
    fn default() -> Self {
        Self {
            current_line: 0,
            resolved_addresses: None,
            wrap: false,
            number: false,
            fileformats: vec![FileFormat::Unix, FileFormat::Dos],
            search_options: super::search_regex::SearchOptions::default(),
            selection_options: Default::default(),
            text_width: crate::document::TextWidthSetting::default(),
            reflow_options: crate::document::ReflowOptions::default(),
            indentation: Default::default(),
            visible_whitespace: Default::default(),
            last_search_pattern: None,
            vim_options: Default::default(),
        }
    }
}

/// Ex-specific persistent state. It is separate from a document because
/// substitute history is command/session state and is not restored by undo.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExExecutionState {
    last_substitute: Option<StoredSubstitute>,
}

impl ExExecutionState {
    pub(super) fn remember_global_pattern(&mut self, pattern: &str) {
        if let Some(previous) = &mut self.last_substitute {
            previous.pattern = pattern.into();
        }
    }
    pub fn has_previous_substitute(&self) -> bool {
        self.last_substitute.is_some()
    }

    pub fn previous_substitute_pattern(&self) -> Option<&str> {
        self.last_substitute
            .as_ref()
            .map(|substitute| substitute.pattern.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StoredSubstitute {
    pattern: String,
    replacement: String,
    flags: SubstituteFlags,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExRegisterKind {
    Characterwise,
    Linewise,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExRegisterValue {
    pub text: String,
    pub kind: ExRegisterKind,
    hard_break_offsets: Vec<usize>,
}

impl ExRegisterValue {
    pub fn characterwise(text: impl Into<String>) -> Self {
        let text = text.into();
        let hard_break_offsets = ex_line_feed_offsets(&text);
        Self::try_new(text, ExRegisterKind::Characterwise, hard_break_offsets)
            .expect("line-feed offsets derived from Ex register text are valid")
    }

    pub fn linewise(text: impl Into<String>) -> Self {
        let text = text.into();
        let hard_break_offsets = ex_line_feed_offsets(&text);
        Self::try_new(text, ExRegisterKind::Linewise, hard_break_offsets)
            .expect("line-feed offsets derived from Ex register text are valid")
    }

    pub fn try_new(
        text: impl Into<String>,
        kind: ExRegisterKind,
        hard_break_offsets: Vec<usize>,
    ) -> Result<Self, ExRegisterValueError> {
        let text = text.into();
        validate_ex_register_break_offsets(&text, &hard_break_offsets)?;
        Ok(Self {
            text,
            kind,
            hard_break_offsets,
        })
    }

    pub fn hard_break_offsets(&self) -> &[usize] {
        &self.hard_break_offsets
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExRegisterValueError {
    BreakOffsetOutOfBounds { offset: usize, text_length: usize },
    BreakOffsetIsNotLineFeed { offset: usize },
    BreakOffsetsNotStrictlyIncreasing { previous: usize, offset: usize },
}

impl fmt::Display for ExRegisterValueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BreakOffsetOutOfBounds {
                offset,
                text_length,
            } => write!(
                formatter,
                "Ex register break offset {offset} is outside text length {text_length}"
            ),
            Self::BreakOffsetIsNotLineFeed { offset } => write!(
                formatter,
                "Ex register break offset {offset} does not name U+000A"
            ),
            Self::BreakOffsetsNotStrictlyIncreasing { previous, offset } => write!(
                formatter,
                "Ex register break offsets are not strictly increasing at {previous}, {offset}"
            ),
        }
    }
}

impl std::error::Error for ExRegisterValueError {}

fn ex_line_feed_offsets(text: &str) -> Vec<usize> {
    text.bytes()
        .enumerate()
        .filter_map(|(offset, byte)| (byte == b'\n').then_some(offset))
        .collect()
}

fn validate_ex_register_break_offsets(
    text: &str,
    hard_break_offsets: &[usize],
) -> Result<(), ExRegisterValueError> {
    let mut previous = None;
    for &offset in hard_break_offsets {
        if offset >= text.len() {
            return Err(ExRegisterValueError::BreakOffsetOutOfBounds {
                offset,
                text_length: text.len(),
            });
        }
        if let Some(previous) = previous {
            if previous >= offset {
                return Err(ExRegisterValueError::BreakOffsetsNotStrictlyIncreasing {
                    previous,
                    offset,
                });
            }
        }
        if text.as_bytes()[offset] != b'\n' {
            return Err(ExRegisterValueError::BreakOffsetIsNotLineFeed { offset });
        }
        previous = Some(offset);
    }
    Ok(())
}

/// Read-only register access used while preparing `:put`.
pub trait ExRegisterReader {
    fn read(&self, requested: Option<char>) -> Option<ExRegisterValue>;
}

impl ExRegisterReader for () {
    fn read(&self, _requested: Option<char>) -> Option<ExRegisterValue> {
        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExRegisterEffectKind {
    Yank,
    Delete,
}

/// A staged register update. Applying it is infallible in the command-layer
/// register implementation, so a coordinator can publish it with a successful
/// document commit without exposing partial state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExRegisterEffect {
    pub kind: ExRegisterEffectKind,
    pub requested: Option<char>,
    pub range: std::ops::Range<usize>,
    pub value: ExRegisterValue,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExOptionName {
    Wrap,
    Number,
    FileFormat,
    FileFormats,
    HlSearch,
    IncSearch,
    IgnoreCase,
    SmartCase,
    WrapScan,
    TextWidth,
    FormatOptions,
    Comments,
    FormatListPat,
    AutoIndent,
    TabStop,
    ShiftWidth,
    SoftTabStop,
    ExpandTab,
    SmartTab,
    ContinueCommentsOnEnter,
    ContinueCommentsOnOpenLine,
    List,
    ListChars,
    KeyModel,
    SelectMode,
    AutoSelect,
    ShiftSelect,
}

impl ExOptionName {
    /// The full option name as Vim spells it (Viem's own for Viem options).
    pub fn vim_name(&self) -> &'static str {
        match self {
            Self::Wrap => "wrap",
            Self::Number => "number",
            Self::FileFormat => "fileformat",
            Self::FileFormats => "fileformats",
            Self::HlSearch => "hlsearch",
            Self::IncSearch => "incsearch",
            Self::IgnoreCase => "ignorecase",
            Self::SmartCase => "smartcase",
            Self::WrapScan => "wrapscan",
            Self::TextWidth => "textwidth",
            Self::FormatOptions => "formatoptions",
            Self::Comments => "comments",
            Self::FormatListPat => "formatlistpat",
            Self::AutoIndent => "autoindent",
            Self::TabStop => "tabstop",
            Self::ShiftWidth => "shiftwidth",
            Self::SoftTabStop => "softtabstop",
            Self::ExpandTab => "expandtab",
            Self::SmartTab => "smarttab",
            Self::ContinueCommentsOnEnter => "continuecommentsonenter",
            Self::ContinueCommentsOnOpenLine => "continuecommentsonopenline",
            Self::List => "list",
            Self::ListChars => "listchars",
            Self::KeyModel => "keymodel",
            Self::SelectMode => "selectmode",
            Self::AutoSelect => "autoselect",
            Self::ShiftSelect => "shiftselect",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExOptionValue {
    Boolean(bool),
    String(String),
    Integer(i32),
    Indentation(crate::document::IndentationSetting),
    Reflow(crate::document::ReflowOptions),
    VisibleWhitespace(super::VisibleWhitespaceSetting),
    FileFormat(FileFormat),
    FileFormats(Vec<FileFormat>),
    /// A displayed numeric value, such as the effective `textwidth`.
    Number(u32),
    /// A buffer-local numeric override; `None` returns to inheritance.
    OptionalNumber(Option<u32>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExOptionEffect {
    pub scope: SetScope,
    pub name: ExOptionName,
    pub old_value: ExOptionValue,
    pub new_value: ExOptionValue,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExOptionDisplay {
    pub name: ExOptionName,
    pub value: ExOptionValue,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExInsertionPoint {
    pub offset: usize,
    pub source: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExFileRequest {
    Only {
        force: bool,
    },
    Read {
        path: Option<String>,
        after: ExInsertionPoint,
    },
    File {
        path: Option<String>,
        truncate: bool,
    },
    NavigateArgument {
        target: super::argument_list::ExArgumentTarget,
        force: bool,
        write_first: bool,
        path: Option<String>,
        /// One-based line; zero requests the last line.
        line: Option<u64>,
    },
    EditNewWindow {
        path: Option<String>,
    },
    PrintWorkingDirectory,
    CheckTime,
    ChangeDirectory {
        path: Option<String>,
    },
    Split {
        path: Option<String>,
        height: Option<usize>,
        vertical: bool,
    },
    /// A new empty document in a new pane; the current buffer remains open.
    NewPane {
        height: Option<usize>,
        vertical: bool,
    },
    Edit {
        path: Option<String>,
        force: bool,
    },
    /// `CTRL-^`: edit the file the pane showed before its current one.
    /// The host owns that per-pane history.
    EditAlternate {
        force: bool,
    },
    JumpFileMark {
        name: char,
        linewise: bool,
    },
    New {
        force: bool,
    },
    Write {
        path: Option<String>,
        force: bool,
        range: Option<ResolvedExRange>,
    },
    SaveAs {
        path: String,
        force: bool,
    },
    Quit {
        force: bool,
    },
    QuitAll {
        force: bool,
    },
    Cquit {
        exit_code: u32,
    },
    WriteQuit {
        path: Option<String>,
        force: bool,
        range: Option<ResolvedExRange>,
    },
    Xit {
        path: Option<String>,
        force: bool,
    },
    WriteAll {
        force: bool,
    },
}

/// Immutable identity of the document snapshot against which an outbound Ex
/// request was prepared. Hosts must not infer either value from whichever
/// buffer happens to be current when asynchronous work completes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExRequestTag {
    document: DocumentId,
    revision: Revision,
}

impl ExRequestTag {
    pub(crate) fn new(document: DocumentId, revision: Revision) -> Self {
        Self { document, revision }
    }

    pub fn document(self) -> DocumentId {
        self.document
    }

    pub fn revision(self) -> Revision {
        self.revision
    }
}

/// A request that still belongs to the host/session layer, tagged with the
/// exact document snapshot that emitted it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaggedExFileRequest {
    tag: ExRequestTag,
    request: ExFileRequest,
}

impl TaggedExFileRequest {
    pub(crate) fn new(tag: ExRequestTag, request: ExFileRequest) -> Self {
        Self { tag, request }
    }

    pub fn tag(&self) -> ExRequestTag {
        self.tag
    }

    pub fn request(&self) -> &ExFileRequest {
        &self.request
    }
}

/// Source-authoritative storage work derived from one Ex write-family
/// request. The optional host request is released only after this exact write
/// succeeds and the originating document state has not changed meanwhile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedExArtifactWrite {
    tag: ExRequestTag,
    write: PreparedArtifactWrite,
    after_success: Option<TaggedExFileRequest>,
}

impl PreparedExArtifactWrite {
    pub(crate) fn new(
        tag: ExRequestTag,
        write: PreparedArtifactWrite,
        after_success: Option<TaggedExFileRequest>,
    ) -> Self {
        debug_assert_eq!(tag.document(), write.document());
        debug_assert_eq!(tag.revision(), write.revision());
        Self {
            tag,
            write,
            after_success,
        }
    }

    pub fn tag(&self) -> ExRequestTag {
        self.tag
    }

    pub fn write(&self) -> &PreparedArtifactWrite {
        &self.write
    }

    pub fn after_success(&self) -> Option<&TaggedExFileRequest> {
        self.after_success.as_ref()
    }
}

/// Result of adapting an outbound Ex file request at the serial core
/// boundary. Storage writes are ready for execution without holding a core
/// borrow; other variants deliberately remain host/session work.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreparedExFileRequest {
    ArtifactWrite(PreparedExArtifactWrite),
    Host(TaggedExFileRequest),
}

/// Whether a host action attached to `:wq`/`:xit` may run after storage
/// completion. A failed write and an edit made while I/O was in flight both
/// retain the action for diagnostics but never authorize it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExPostWriteDisposition {
    NotRequested,
    Ready(TaggedExFileRequest),
    WriteFailed(TaggedExFileRequest),
    DocumentChanged {
        request: TaggedExFileRequest,
        captured_history: HistoryLocation,
        current_history: HistoryLocation,
        current_revision: Revision,
    },
}

impl ExPostWriteDisposition {}

/// Model publication plus any now-authorized host action for one completed Ex
/// artifact write.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletedExArtifactWrite {
    status: ArtifactWriteCompletionStatus,
    post_write: ExPostWriteDisposition,
}

impl CompletedExArtifactWrite {
    pub(crate) fn new(
        status: ArtifactWriteCompletionStatus,
        post_write: ExPostWriteDisposition,
    ) -> Self {
        Self { status, post_write }
    }

    pub fn status(&self) -> &ArtifactWriteCompletionStatus {
        &self.status
    }

    pub fn post_write(&self) -> &ExPostWriteDisposition {
        &self.post_write
    }

    pub fn into_parts(self) -> (ArtifactWriteCompletionStatus, ExPostWriteDisposition) {
        (self.status, self.post_write)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExInfoRequest {
    /// Plain informational or warning text for a persistent, selectable output surface.
    Message(String),
    Marks(Vec<char>),
    Registers(Vec<char>),
    Jumps,
    Options(Vec<ExOptionDisplay>),
    PrintLines {
        range: ResolvedExRange,
        number: bool,
        list: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExNormalRequest {
    pub range: ResolvedExRange,
    pub commands: String,
    /// `:normal!` requests literal built-in commands. Mappings are currently
    /// deferred, but retaining this bit avoids changing the interface later.
    pub literal: bool,
    /// Without a range, `:normal` runs at the cursor rather than at the start
    /// of each line of its range.
    pub at_cursor: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExFrontendRequest {
    File(ExFileRequest),
    Info(ExInfoRequest),
    /// A `CTRL-W` window effect. The frontend owns pane geometry and focus;
    /// the core only resolves which effect the grammar named.
    Window(super::window::WindowRequest),
    /// An application-wide setting requested by a script or command, such
    /// as `:colorscheme`. The frontend owns these settings.
    Application(ApplicationRequest),
    /// Startup application configuration, applied once by each native process.
    StartupApplication(ApplicationRequest),
    /// A single-use acknowledgement after preceding native effects complete.
    ScriptContinuation(u64),
    /// Internal continuation staged for the main command interpreter. The
    /// interpreter consumes this before publishing an Ex outcome; it is kept
    /// in this compatibility enum only to avoid widening `ExPlan` while Ex
    /// execution is incrementally migrated to typed controller plans.
    Normal(ExNormalRequest),
}

/// Application settings scripts can request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApplicationRequest {
    /// Select the theme with this exact name (`:colorscheme`).
    Theme(String),
    /// A Vim option mapped onto an application setting, with its new value
    /// in `:set` spelling (Booleans are "0" or "1").
    Option { name: &'static str, value: String },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExNavigation {
    TextOffset(usize),
    /// Exact source boundary for a physical address, including hidden Markdown lines.
    PhysicalSourceOffset(usize),
    HistoryRestoration,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExOutcome {
    /// Temporarily hide search matches without changing hlsearch.
    pub suppress_search_highlight: bool,
    pub document_changed: bool,
    /// Exact model publications produced by mutating Ex commands, in commit
    /// order.
    ///
    /// An ordinary Ex command contributes zero or one entry. Compound command
    /// replay may contribute several entries, and retaining each publication
    /// preserves its exact summary and position map. The entries are not
    /// collapsed into one Ex-only map because non-Ex edits may have committed
    /// between them; the outer command coordinator captures that complete
    /// event-level transition separately.
    model_transactions: Vec<CommittedModelTransaction>,
    pub navigation: Option<ExNavigation>,
    pub register_effects: Vec<ExRegisterEffect>,
    pub option_effects: Vec<ExOptionEffect>,
    /// Changes to Vim options outside Viem's `:set` implementation.
    pub vim_option_effects: Vec<super::options::VimOptionEffect>,
    pub frontend_requests: Vec<ExFrontendRequest>,
    pub substitutions: usize,
    /// Mark locations in the committed projection, chosen by the command.
    pub(crate) affected_marks: Option<super::marks::AffectedMarks>,
}

impl ExOutcome {
    /// Return the exact publication for an ordinary Ex outcome.
    ///
    /// Aggregate outcomes containing more than one publication deliberately
    /// return `None`; callers inspecting compound replay must use
    /// [`Self::model_transactions`] so no transaction is mistaken for the
    /// complete transition.
    pub fn model_transaction(&self) -> Option<&CommittedModelTransaction> {
        match self.model_transactions.as_slice() {
            [transaction] => Some(transaction),
            [] | [_, _, ..] => None,
        }
    }

    /// Return every exact model publication in commit order.
    pub fn model_transactions(&self) -> &[CommittedModelTransaction] {
        &self.model_transactions
    }

    /// Merge sequential command output without flattening model publications.
    ///
    /// Collection-valued effects retain execution order, navigation composes
    /// as sequential state (the last destination wins), and substitution
    /// counts remain exact. An overflow is detected before `self` is changed.
    /// This is the merge primitive intended for compound command output.
    pub fn try_merge(&mut self, mut next: Self) -> Result<(), ExOutcomeMergeError> {
        let substitutions = self
            .substitutions
            .checked_add(next.substitutions)
            .ok_or(ExOutcomeMergeError::SubstitutionCountOverflow)?;

        self.suppress_search_highlight |= next.suppress_search_highlight;
        self.document_changed |= next.document_changed;
        self.model_transactions.append(&mut next.model_transactions);
        if next.navigation.is_some() {
            self.navigation = next.navigation;
        }
        self.register_effects.extend(next.register_effects);
        self.option_effects.extend(next.option_effects);
        self.vim_option_effects.extend(next.vim_option_effects);
        self.frontend_requests.extend(next.frontend_requests);
        self.substitutions = substitutions;
        if next.affected_marks.is_some() {
            self.affected_marks = next.affected_marks;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExOutcomeMergeError {
    SubstitutionCountOverflow,
}

impl fmt::Display for ExOutcomeMergeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SubstitutionCountOverflow => {
                formatter.write_str("compound Ex substitution count overflowed")
            }
        }
    }
}

impl std::error::Error for ExOutcomeMergeError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubstitutePreview {
    document_id: DocumentId,
    revision: Revision,
    stored: StoredSubstitute,
    lines: ResolvedExRange,
    pub pattern: String,
    pub replacement: String,
    pub matches: usize,
    pub edits: Vec<TextEdit>,
    /// The same replacements with semantic hard breaks distinguished from
    /// literal U+000A content, ready for a policy-approved model commit.
    pub payload_edits: Vec<FormattedPayloadEdit>,
    /// Authoritative replacement pieces preserving captured styles.
    pub fragment_edits: Vec<crate::document::FragmentEdit>,
}

impl SubstitutePreview {
    pub fn is_current(&self, document: &Document) -> bool {
        self.document_id == document.id() && self.revision == document.revision()
    }

    /// Commit only approved matches against the original exact snapshot. Keeping
    /// decisions separate from mutation makes the entire interaction one undo unit.
    pub(super) fn approved_plan(&self, approved: &[usize]) -> ExPlan {
        let mut outcome = ExOutcome {
            substitutions: approved.len(),
            ..ExOutcome::default()
        };
        if let Some(index) = approved.last() {
            outcome.navigation = Some(ExNavigation::TextOffset(self.edits[*index].range.start));
        }
        if self.stored.flags.print || self.stored.flags.number || self.stored.flags.list {
            outcome
                .frontend_requests
                .push(ExFrontendRequest::Info(ExInfoRequest::PrintLines {
                    range: self.lines.clone(),
                    number: self.stored.flags.number,
                    list: self.stored.flags.list,
                }));
        }
        let mutation = if approved.is_empty() {
            ExMutation::None
        } else {
            ExMutation::Model(ModelRequest::ApplyFragmentEdits {
                document: self.document_id,
                revision: self.revision,
                edits: approved
                    .iter()
                    .map(|index| self.fragment_edits[*index].clone())
                    .collect(),
            })
        };
        ExPlan {
            document_id: self.document_id,
            expected_revision: self.revision,
            navigation_is_candidate: false,
            mutation,
            outcome,
            next_substitute: Some(self.stored.clone()),
            affected_marks: Some((
                ExAffectedMarkKind::Substitute,
                self.lines.start.content.start..self.lines.end.content.end,
            )),
        }
    }
}

/// Whether an ordinary or repeated substitution requests confirmation, including
/// flags inherited by :&& and :s///&.
pub(super) fn substitution_confirms(state: &ExExecutionState, action: &ExAction) -> bool {
    let flags = match action {
        ExAction::Substitute(value) => &value.flags,
        ExAction::RepeatSubstitute { flags, .. } => flags,
        _ => return false,
    };
    effective_flags(flags, state.last_substitute.as_ref(), false).confirm
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExPolicyRequest {
    ConfirmSubstitution(Box<SubstitutePreview>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExCapability {
    /// Copying or moving formatted Markdown blocks must preserve source syntax,
    /// styles, objects, and provenance rather than flattening to plain text.
    SourcePreservingBlockTransfer,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExExecuteError {
    Document(DocumentError),
    FormattedPayload(FormattedPayloadError),
    CurrentLineOutOfBounds {
        current: usize,
        line_count: usize,
    },
    AddressOutOfBounds {
        value: i128,
        line_count: usize,
        zero_allowed: bool,
    },
    AddressOverflow,
    UnresolvedAddress,
    MarkNotSet(char),
    UnsupportedGlobalCommand,
    InvertedRange {
        start: usize,
        end: usize,
    },
    InvalidCount(u64),
    NoUndo,
    NoRedo,
    ReadOnly,
    EmptyRegister(Option<char>),
    NoPreviousSubstitute,
    NoPreviousSearch,
    InvalidSortArgument(String),
    InvalidRegex(String),
    UnsupportedRegexAtom(String),
    UnsupportedReplacementAtom(String),
    UnrepresentableReplacementLineFeed,
    Regex(RegexError),
    PatternNotFound(String),
    DestinationInsideRange,
    InvalidOptionValue {
        option: String,
        value: String,
    },
    UnsupportedCommand(String),
    UnsupportedOption(String),
    UnsupportedOptionOperation(String),
    ConflictingOptionChanges(String),
    StalePlan {
        expected: Revision,
        actual: Revision,
    },
    WrongDocument,
    Model(ModelTransactionError),
    SourceMapping(SourceToTextError),
    NeedsPolicy(ExPolicyRequest),
    NeedsCapability(ExCapability),
}

impl From<RegexError> for ExExecuteError {
    fn from(value: RegexError) -> Self {
        match value {
            RegexError::InvalidRegex(error) => Self::InvalidRegex(error),
            RegexError::UnsupportedRegexAtom(atom) => Self::UnsupportedRegexAtom(atom),
            RegexError::UnsupportedReplacementAtom(atom) => Self::UnsupportedReplacementAtom(atom),
            other => Self::Regex(other),
        }
    }
}

impl From<DocumentError> for ExExecuteError {
    fn from(value: DocumentError) -> Self {
        Self::Document(value)
    }
}

impl From<FormattedPayloadError> for ExExecuteError {
    fn from(value: FormattedPayloadError) -> Self {
        Self::FormattedPayload(value)
    }
}

impl fmt::Display for ExExecuteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Regex(error) => error.fmt(formatter),
            Self::Document(error) => error.fmt(formatter),
            Self::FormattedPayload(error) => error.fmt(formatter),
            Self::CurrentLineOutOfBounds {
                current,
                line_count,
            } => write!(
                formatter,
                "current hard line {} is outside a {line_count}-line document",
                current + 1
            ),
            Self::AddressOutOfBounds {
                value,
                line_count,
                zero_allowed,
            } => write!(
                formatter,
                "line address {value} is outside {}..={line_count}",
                if *zero_allowed { 0 } else { 1 }
            ),
            Self::UnresolvedAddress => formatter.write_str("symbolic address requires the command interpreter"),
            Self::MarkNotSet(name) => write!(formatter, "mark {name} is not set"),
            Self::UnsupportedGlobalCommand => formatter.write_str("this command cannot run inside :global"),
            Self::AddressOverflow => formatter.write_str("line address arithmetic overflowed"),
            Self::InvertedRange { start, end } => {
                write!(
                    formatter,
                    "line range {}..={} is inverted",
                    start + 1,
                    end + 1
                )
            }
            Self::InvalidCount(count) => write!(formatter, "invalid line count {count}"),
            Self::ReadOnly => {
                formatter.write_str("E45: readonly option is set (use ! to override)")
            }
            Self::NoUndo => formatter.write_str("already at oldest change"),
            Self::NoRedo => formatter.write_str("already at newest change"),
            Self::EmptyRegister(name) => match name {
                Some(name) => write!(formatter, "register {name:?} is empty"),
                None => formatter.write_str("unnamed register is empty"),
            },
            Self::NoPreviousSubstitute => formatter.write_str("no previous substitute"),
            Self::NoPreviousSearch => formatter.write_str("no previous search pattern"),
            Self::InvalidSortArgument(error) => write!(formatter, "invalid sort argument: {error}"),
            Self::InvalidRegex(error) => write!(formatter, "invalid regular expression: {error}"),
            Self::UnsupportedRegexAtom(atom) => {
                write!(
                    formatter,
                    "unsupported Vim regular-expression atom {atom:?}"
                )
            }
            Self::UnrepresentableReplacementLineFeed => formatter.write_str(
                "A literal line-feed character cannot be inserted with this format and line-ending setting; use \\r in the replacement for a line break.",
            ),
            Self::UnsupportedReplacementAtom(atom) => {
                write!(
                    formatter,
                    "unsupported substitute replacement atom {atom:?}"
                )
            }
            Self::PatternNotFound(pattern) => write!(formatter, "pattern not found: {pattern}"),
            Self::DestinationInsideRange => {
                formatter.write_str("cannot move lines into themselves")
            }
            Self::InvalidOptionValue { option, value } => {
                write!(formatter, "invalid value {value:?} for option {option}")
            }
            Self::UnsupportedCommand(message) => formatter.write_str(message),
            Self::UnsupportedOption(option) => write!(formatter, "E518: Unknown option: {option}"),
            Self::UnsupportedOptionOperation(option) => {
                write!(formatter, "unsupported operation for option {option}")
            }
            Self::ConflictingOptionChanges(option) => {
                write!(formatter, "conflicting changes to option {option}")
            }
            Self::StalePlan { expected, actual } => write!(
                formatter,
                "stale Ex plan for revision {}; current revision is {}",
                expected.0, actual.0
            ),
            Self::WrongDocument => formatter.write_str("Ex plan belongs to another document"),
            Self::Model(error) => error.fmt(formatter),
            Self::SourceMapping(error) => error.fmt(formatter),
            Self::NeedsPolicy(_) => formatter.write_str("command requires a policy decision"),
            Self::NeedsCapability(capability) => {
                write!(
                    formatter,
                    "command requires unavailable capability {capability:?}"
                )
            }
        }
    }
}

impl std::error::Error for ExExecuteError {}

#[derive(Clone, Debug, PartialEq)]
pub enum ExMutation {
    None,
    Model(ModelRequest),
    FormattedPayload(FormattedPayloadEditRequest),
}

/// How an Ex command names its affected text independently of its patches.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ExAffectedMarkKind {
    Shift,
    Join,
    Substitute,
}

/// A revision-bound, fully validated command plan.
#[derive(Clone, Debug, PartialEq)]
pub struct ExPlan {
    document_id: DocumentId,
    expected_revision: Revision,
    pub mutation: ExMutation,
    pub outcome: ExOutcome,
    next_substitute: Option<StoredSubstitute>,
    navigation_is_candidate: bool,
    affected_marks: Option<(ExAffectedMarkKind, Range<usize>)>,
}

impl ExPlan {
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub fn expected_revision(&self) -> Revision {
        self.expected_revision
    }

    fn empty(document: &Document) -> Self {
        Self {
            document_id: document.id(),
            expected_revision: document.revision(),
            mutation: ExMutation::None,
            outcome: ExOutcome::default(),
            next_substitute: None,
            navigation_is_candidate: false,
            affected_marks: None,
        }
    }

    fn stage_text_edits(&mut self, document: &Document, edits: Vec<TextEdit>) {
        self.mutation = ExMutation::Model(ModelRequest::ApplyTextEdits {
            document: document.id(),
            revision: document.revision(),
            edits,
        });
    }

    fn stage_formatted_payload_edits(
        &mut self,
        document: &Document,
        edits: Vec<FormattedPayloadEdit>,
    ) {
        self.mutation = ExMutation::FormattedPayload(FormattedPayloadEditRequest::new(
            document.id(),
            document.revision(),
            edits,
        ));
    }

    fn stage_history_navigation(
        &mut self,
        document: &Document,
        navigation: HistoryNavigationRequest,
    ) {
        self.mutation = ExMutation::Model(ModelRequest::NavigateHistory {
            document: document.id(),
            revision: document.revision(),
            navigation,
        });
    }

    fn stage_file_format(&mut self, document: &Document, target: FileFormat) {
        self.mutation = ExMutation::Model(ModelRequest::SetFileFormat {
            document: document.id(),
            revision: document.revision(),
            target,
        });
    }

    fn stage_hard_line_transfer(
        &mut self,
        document: &Document,
        operation: HardLineTransfer,
        source_lines: Range<usize>,
        destination: usize,
    ) {
        self.mutation = ExMutation::Model(ModelRequest::TransferHardLines {
            document: document.id(),
            revision: document.revision(),
            operation,
            source_lines,
            destination,
        });
    }
}

/// Capture an exact range of complete formatted hard lines.
pub fn hard_line_text_range(
    document: &Document,
    lines: HardLineRange,
) -> Result<Range<usize>, ExExecuteError> {
    let hard_lines = document.hard_line_snapshot();
    validate_line_range(lines, hard_lines.line_count())?;
    let end = lines
        .end
        .checked_add(1)
        .ok_or(ExExecuteError::AddressOverflow)?;
    hard_lines
        .linewise_extent(lines.start..end)
        .map_err(|_| ExExecuteError::AddressOverflow)
}

fn capture_linewise_register(
    document: &Document,
    range: Range<usize>,
) -> Result<ExRegisterValue, ExExecuteError> {
    let snapshot = document.hard_line_snapshot();
    let captured = snapshot.capture(range)?;
    let mut text = captured.text().to_owned();
    let mut hard_break_offsets = captured.break_offsets().to_vec();
    let ends_with_hard_break = hard_break_offsets
        .last()
        .is_some_and(|offset| offset.saturating_add(1) == text.len());
    if !ends_with_hard_break {
        hard_break_offsets.push(text.len());
        text.push('\n');
    }
    Ok(
        ExRegisterValue::try_new(text, ExRegisterKind::Linewise, hard_break_offsets)
            .expect("captured and synthetic Ex register breaks are valid"),
    )
}

/// Prepare a parsed command without mutating document, command, register, or
/// frontend state.
pub fn prepare_ex<R: ExRegisterReader + ?Sized>(
    document: &Document,
    state: &ExExecutionState,
    context: &ExExecutionContext,
    command: &ExCommand,
    registers: &R,
) -> Result<ExPlan, ExExecuteError> {
    validate_current_line(context.current_line, document.line_count())?;
    if document.is_read_only()
        && !command.bang
        && (matches!(
            &command.action,
            ExAction::Write { .. }
                | ExAction::NavigateArgument {
                    write_first: true,
                    ..
                }
                | ExAction::SaveAs { .. }
                | ExAction::WriteQuit { .. }
                | ExAction::WriteAll
        ) || matches!(&command.action,ExAction::Xit{path} if path.is_some()||document.is_dirty()))
    {
        return Err(ExExecuteError::ReadOnly);
    }
    let addresses = if let Some(addresses) = &context.resolved_addresses {
        if addresses.document != document.id() {
            return Err(ExExecuteError::WrongDocument);
        }
        if addresses.revision != document.revision() {
            return Err(ExExecuteError::StalePlan {
                expected: addresses.revision,
                actual: document.revision(),
            });
        }
        addresses.clone()
    } else {
        super::ex_addresses::resolve_document_ex_addresses(
            document,
            command,
            context.current_line,
            context.search_options,
            context.last_search_pattern.as_deref(),
        )?
    };
    if let Some(range) = &addresses.range {
        if range.document != document.id() {
            return Err(ExExecuteError::WrongDocument);
        }
        if range.revision != document.revision() {
            return Err(ExExecuteError::StalePlan {
                expected: range.revision,
                actual: document.revision(),
            });
        }
    }
    if let Some(plan) = regions::prepare(document, state, context, command, registers, &addresses)?
    {
        return Ok(plan);
    }
    let mut context = context.clone();
    context.resolved_addresses = Some(addresses.clone());
    let context = &context;
    let mut plan = ExPlan::empty(document);

    match &command.action {
        ExAction::Global { .. } => return Err(ExExecuteError::UnsupportedGlobalCommand),
        ExAction::NavigateArgument {
            target,
            write_first,
            path,
            line,
        } => push_file(
            &mut plan,
            ExFileRequest::NavigateArgument {
                target: *target,
                force: command.bang,
                write_first: *write_first,
                path: path.clone(),
                line: *line,
            },
        ),
        ExAction::EditNewWindow { path } => push_file(
            &mut plan,
            ExFileRequest::EditNewWindow { path: path.clone() },
        ),
        ExAction::CheckTime => push_file(&mut plan, ExFileRequest::CheckTime),
        ExAction::PrintWorkingDirectory => {
            push_file(&mut plan, ExFileRequest::PrintWorkingDirectory)
        }
        ExAction::ChangeDirectory { path } => push_file(
            &mut plan,
            ExFileRequest::ChangeDirectory { path: path.clone() },
        ),
        ExAction::Update => {
            if document.is_dirty() {
                if document.is_read_only() && !command.bang {
                    return Err(ExExecuteError::ReadOnly);
                }
                push_file(
                    &mut plan,
                    ExFileRequest::Write {
                        path: None,
                        force: command.bang,
                        range: None,
                    },
                );
            }
        }
        ExAction::Split {
            path,
            vertical,
            size,
        } => push_file(
            &mut plan,
            ExFileRequest::Split {
                path: path.clone(),
                height: *size,
                vertical: *vertical,
            },
        ),
        ExAction::NewPane { vertical, size } => push_file(
            &mut plan,
            ExFileRequest::NewPane {
                height: *size,
                vertical: *vertical,
            },
        ),
        ExAction::Window(request) => plan
            .outcome
            .frontend_requests
            .push(ExFrontendRequest::Window(*request)),
        ExAction::Edit { path } => push_file(
            &mut plan,
            ExFileRequest::Edit {
                path: path.clone(),
                force: command.bang,
            },
        ),
        ExAction::New => push_file(
            &mut plan,
            ExFileRequest::New {
                force: command.bang,
            },
        ),
        ExAction::Write { path } => {
            let range = addresses
                .range
                .clone()
                .map(|mut range| -> Result<_, ExExecuteError> {
                    range.source = Some(document.addressed_source_range(
                        range.text.clone(),
                        range.start.source.as_ref().map(|source| source.start),
                        range.end.source.as_ref().map(|source| source.end),
                    )?);
                    Ok(range)
                })
                .transpose()?;
            push_file(
                &mut plan,
                ExFileRequest::Write {
                    path: path.clone(),
                    force: command.bang,
                    range,
                },
            );
        }
        ExAction::SaveAs { path } => push_file(
            &mut plan,
            ExFileRequest::SaveAs {
                path: path.clone(),
                force: command.bang,
            },
        ),
        ExAction::Quit => push_file(
            &mut plan,
            ExFileRequest::Quit {
                force: command.bang,
            },
        ),
        ExAction::Cquit { exit_code } => push_file(
            &mut plan,
            ExFileRequest::Cquit {
                exit_code: *exit_code,
            },
        ),
        ExAction::QuitAll => push_file(
            &mut plan,
            ExFileRequest::QuitAll {
                force: command.bang,
            },
        ),
        ExAction::WriteQuit { path } => {
            let range = addresses
                .range
                .clone()
                .map(|mut range| -> Result<_, ExExecuteError> {
                    range.source = Some(document.addressed_source_range(
                        range.text.clone(),
                        range.start.source.as_ref().map(|source| source.start),
                        range.end.source.as_ref().map(|source| source.end),
                    )?);
                    Ok(range)
                })
                .transpose()?;
            push_file(
                &mut plan,
                ExFileRequest::WriteQuit {
                    path: path.clone(),
                    force: command.bang,
                    range,
                },
            );
        }
        ExAction::Xit { path } => push_file(
            &mut plan,
            ExFileRequest::Xit {
                path: path.clone(),
                force: command.bang,
            },
        ),
        ExAction::WriteAll => push_file(
            &mut plan,
            ExFileRequest::WriteAll {
                force: command.bang,
            },
        ),
        ExAction::Undo { change } => {
            let navigation = change.map_or(HistoryNavigationRequest::Undo, |change| {
                HistoryNavigationRequest::SelectChange(HistoryChangeNumber::from_u64(change))
            });
            plan.stage_history_navigation(document, navigation);
            plan.outcome.navigation = Some(ExNavigation::HistoryRestoration);
        }
        ExAction::Redo => {
            plan.stage_history_navigation(document, HistoryNavigationRequest::Redo);
            plan.outcome.navigation = Some(ExNavigation::HistoryRestoration);
        }
        ExAction::HistoryTime { later, amount } => {
            document.require_modifiable()?;
            let target = document.history_time_target(*later, *amount);
            if target != document.history_status().current {
                plan.stage_history_navigation(
                    document,
                    HistoryNavigationRequest::SelectNode(target.node),
                );
                plan.outcome.navigation = Some(ExNavigation::HistoryRestoration);
            }
        }
        ExAction::UndoList => {
            plan.outcome
                .frontend_requests
                .push(ExFrontendRequest::Info(ExInfoRequest::Message(
                    super::ex_history::format_undo_list(document),
                )))
        }
        ExAction::PutExpression(_) => {
            return Err(ExExecuteError::UnsupportedCommand(
                "expression put requires the command interpreter".into(),
            ))
        }
        ExAction::Delete(_)
        | ExAction::Yank(_)
        | ExAction::Put { .. }
        | ExAction::Join { .. }
        | ExAction::Copy { .. }
        | ExAction::Move { .. }
        | ExAction::Sort(_) => unreachable!("addressed line actions were prepared above"),
        ExAction::Normal { commands } => {
            let range = addresses
                .range
                .clone()
                .ok_or(ExExecuteError::AddressOverflow)?;
            plan.outcome
                .frontend_requests
                .push(ExFrontendRequest::Normal(ExNormalRequest {
                    range,
                    commands: commands.clone(),
                    literal: command.bang,
                    at_cursor: command.range.is_none(),
                }));
        }
        ExAction::Substitute(substitute) => {
            prepare_substitute(document, state, context, command, substitute, &mut plan)?;
        }
        ExAction::RepeatSubstitute {
            pattern,
            flags,
            count,
        } => {
            prepare_repeat_substitute(
                document, state, context, command, *pattern, flags, *count, &mut plan,
            )?;
        }
        ExAction::GoToLine(address) => {
            let line = addresses
                .navigation
                .as_ref()
                .ok_or(ExExecuteError::AddressOverflow)?;
            plan.outcome.navigation = Some(address_navigation(document, line)?);
            if let AddressBase::Absolute(value) = address.base {
                if i128::from(value) + i128::from(address.offset)
                    > document.physical_source_line_number_count() as i128
                {
                    plan.outcome.frontend_requests.push(ExFrontendRequest::Info(
                        ExInfoRequest::Message("E16: Invalid range".into()),
                    ));
                }
            }
        }
        ExAction::GoToByte { count } => {
            let count = effective_goto_count(
                command.range.as_ref(),
                *count,
                context.current_line,
                document.line_count(),
            )?;
            let source_offset = goto_source_offset(count, document.source_byte_len());
            let source = document
                .source_point(source_offset)
                .map_err(|_| ExExecuteError::AddressOverflow)?;
            let mapped = document
                .map_source_point(source, BoundaryAffinity::Downstream)
                .map_err(ExExecuteError::SourceMapping)?;
            plan.outcome.navigation = Some(ExNavigation::TextOffset(mapped.text().offset()));
        }
        ExAction::Marks { names } => plan
            .outcome
            .frontend_requests
            .push(ExFrontendRequest::Info(ExInfoRequest::Marks(names.clone()))),
        ExAction::Registers { names } => {
            plan.outcome
                .frontend_requests
                .push(ExFrontendRequest::Info(ExInfoRequest::Registers(
                    names.clone(),
                )))
        }
        ExAction::Jumps => plan
            .outcome
            .frontend_requests
            .push(ExFrontendRequest::Info(ExInfoRequest::Jumps)),
        ExAction::Print { number, list, .. } => {
            let range = addresses
                .range
                .clone()
                .ok_or(ExExecuteError::AddressOverflow)?;
            plan.outcome.navigation = Some(address_navigation(document, &range.end)?);
            plan.outcome.frontend_requests.push(ExFrontendRequest::Info(
                ExInfoRequest::PrintLines {
                    range,
                    number: *number,
                    list: *list,
                },
            ));
        }
        ExAction::Shift { .. } | ExAction::Retab { .. } | ExAction::Align { .. } => {
            unreachable!("addressed line actions were prepared above")
        }
        ExAction::Only => push_file(
            &mut plan,
            ExFileRequest::Only {
                force: command.bang,
            },
        ),
        ExAction::Read { path } => {
            let after = if addresses.destination_before_first {
                ExInsertionPoint {
                    offset: document.physical_line_ranges(0)?.0.start,
                    source: true,
                }
            } else {
                let line = addresses
                    .range
                    .as_ref()
                    .map(|range| &range.end)
                    .ok_or(ExExecuteError::AddressOverflow)?;
                ExInsertionPoint {
                    offset: line
                        .source
                        .as_ref()
                        .map_or(line.text.end, |source| source.end),
                    source: line.source.is_some(),
                }
            };
            push_file(
                &mut plan,
                ExFileRequest::Read {
                    path: path.clone(),
                    after,
                },
            );
        }
        ExAction::File { path } => push_file(
            &mut plan,
            ExFileRequest::File {
                path: path.clone(),
                truncate: command.bang,
            },
        ),
        ExAction::DeleteMarks { .. } => {
            return Err(ExExecuteError::UnsupportedCommand(
                "mark deletion requires the command interpreter".into(),
            ))
        }
        ExAction::Mark { .. } => {
            return Err(ExExecuteError::UnsupportedCommand(
                "setting a mark requires the command interpreter".into(),
            ))
        }
        ExAction::NoHighlight => plan.outcome.suppress_search_highlight = true,
        ExAction::Set(set) => prepare_set(document, context, set.scope, &set.operation, &mut plan)?,
    }
    Ok(plan)
}

/// Commit a previously prepared plan. Revision validation happens before any
/// mutation, and Ex history is updated only after the document operation
/// succeeds.
pub fn commit_ex(
    document: &mut Document,
    state: &mut ExExecutionState,
    mut plan: ExPlan,
) -> Result<ExOutcome, ExExecuteError> {
    if document.id() != plan.document_id {
        return Err(ExExecuteError::WrongDocument);
    }
    if document.revision() != plan.expected_revision {
        return Err(ExExecuteError::StalePlan {
            expected: plan.expected_revision,
            actual: document.revision(),
        });
    }

    let before = document.revision();
    let model_transaction = match plan.mutation {
        ExMutation::None => {
            validate_source_navigation(document, &plan.outcome)?;
            None
        }
        ExMutation::Model(request) => {
            let substitution_cursor = (!plan.navigation_is_candidate
                && matches!(request, ModelRequest::ApplyFragmentEdits { .. }))
            .then_some(match plan.outcome.navigation {
                Some(ExNavigation::TextOffset(at)) => Some(at),
                _ => None,
            })
            .flatten();
            let navigation = match &request {
                ModelRequest::NavigateHistory { navigation, .. } => Some(*navigation),
                _ => None,
            };
            let literal_line_feed = matches!(&request, ModelRequest::ApplyFragmentEdits { edits, .. }
                if edits.iter().any(|edit| edit.fragments.iter().any(|fragment|
                    matches!(fragment, crate::document::ReplacementFragment::Literal(payload)
                        if payload.text().match_indices('\n').any(|(at, _)| payload.break_offsets().binary_search(&at).is_err())))));
            let mut prepared = document.prepare_model_request(request).map_err(|error| {
                if literal_line_feed
                    && matches!(
                        error,
                        ModelTransactionError::Document(
                            DocumentError::FormattedPayloadCannotReproject
                        )
                    )
                {
                    ExExecuteError::UnrepresentableReplacementLineFeed
                } else {
                    ex_model_error(error, navigation)
                }
            })?;
            document
                .attach_prepared_source_map(&mut prepared)
                .map_err(|error| ex_model_error(error, navigation))?;
            rebase_print_requests(document, &prepared, &mut plan.outcome)?;
            rebase_affected_marks(
                document,
                &prepared,
                plan.affected_marks.as_ref(),
                &mut plan.outcome,
            )?;
            if let Some(at) = substitution_cursor {
                let cursor = super::prepared_cursor(
                    document,
                    &prepared,
                    at,
                    crate::document::Association::BeforeInsertion,
                )
                .map_err(ExExecuteError::Document)?;
                plan.outcome.navigation = Some(ExNavigation::TextOffset(cursor));
            }
            if matches!(
                plan.outcome.navigation,
                Some(ExNavigation::PhysicalSourceOffset(_))
            ) {
                let candidate = document.prepared_candidate_document(&prepared)?;
                validate_source_navigation(&candidate, &plan.outcome)?;
            }
            Some(
                document
                    .commit_model_transaction(prepared)
                    .map_err(|error| ex_model_error(error, navigation))?,
            )
        }
        ExMutation::FormattedPayload(request) => {
            let mut prepared = document
                .prepare_formatted_payload_request(request)
                .map_err(|error| ex_model_error(error, None))?;
            document
                .attach_prepared_source_map(&mut prepared)
                .map_err(|error| ex_model_error(error, None))?;
            rebase_print_requests(document, &prepared, &mut plan.outcome)?;
            rebase_affected_marks(
                document,
                &prepared,
                plan.affected_marks.as_ref(),
                &mut plan.outcome,
            )?;
            if matches!(
                plan.outcome.navigation,
                Some(ExNavigation::PhysicalSourceOffset(_))
            ) {
                let candidate = document.prepared_candidate_document(&prepared)?;
                validate_source_navigation(&candidate, &plan.outcome)?;
            }
            Some(
                document
                    .commit_model_transaction(prepared)
                    .map_err(|error| ex_model_error(error, None))?,
            )
        }
    };

    if let Some(transaction) = &model_transaction {
        for warning in transaction.summary().conversion_warnings() {
            if let crate::document::ConversionWarning::UnrepresentableCharacters {
                encoding,
                count,
            } = warning
            {
                plan.outcome.frontend_requests.push(ExFrontendRequest::Info(ExInfoRequest::Message(
                    format!("{count} unrepresentable characters replaced with ? while converting to {encoding:?}"))));
            }
        }
    }
    for effect in &plan.outcome.vim_option_effects {
        if effect.name == "modifiable" {
            document.set_modifiable(effect.new_value.number() != 0);
        }
        if effect.name == "readonly" {
            document.set_read_only(effect.new_value.number() != 0);
        }
    }
    if let Some(next) = plan.next_substitute.take() {
        state.last_substitute = Some(next);
    }
    plan.outcome.document_changed = document.revision() != before;
    plan.outcome.model_transactions.extend(model_transaction);
    Ok(plan.outcome)
}

/// Compute mark endpoints against the candidate before its atomic publication.
fn rebase_affected_marks(
    document: &Document,
    prepared: &crate::document::PreparedModelTransaction,
    marks: Option<&(ExAffectedMarkKind, Range<usize>)>,
    outcome: &mut ExOutcome,
) -> Result<(), ExExecuteError> {
    let Some((kind, range)) = marks else {
        return Ok(());
    };
    let start = super::prepared_cursor(
        document,
        prepared,
        range.start,
        crate::document::Association::BeforeInsertion,
    )?;
    let end = super::prepared_cursor(
        document,
        prepared,
        range.end,
        crate::document::Association::AfterInsertion,
    )?;
    let candidate = document.prepared_candidate_document(prepared)?;
    let lines = candidate.hard_line_snapshot();
    let (start, end) = match kind {
        ExAffectedMarkKind::Join => (start, end),
        ExAffectedMarkKind::Shift => {
            let start = super::line_start(&lines, start);
            let last = lines
                .line_at_offset(end)
                .map_err(|_| ExExecuteError::AddressOverflow)?
                .content_range();
            let end = if last.is_empty() {
                last.start
            } else {
                lines
                    .previous_grapheme_boundary(last.end)
                    .ok_or(ExExecuteError::AddressOverflow)?
            };
            (start, end)
        }
        ExAffectedMarkKind::Substitute => (
            super::line_start(&lines, start),
            super::line_start(&lines, end),
        ),
    };
    outcome.affected_marks = Some(super::marks::AffectedMarks { start, end });
    Ok(())
}

fn address_navigation(
    document: &Document,
    line: &ResolvedExLine,
) -> Result<ExNavigation, ExExecuteError> {
    if line.domain == ExLineDomain::PhysicalSource {
        return Ok(ExNavigation::PhysicalSourceOffset(
            regions::source_first_nonblank(document, line.index)?,
        ));
    }
    let text = document
        .hard_line_snapshot()
        .slice_utf8(line.content.clone())
        .map_err(DocumentError::FormattedTextStorage)?;
    Ok(ExNavigation::TextOffset(
        line.content.start + crate::document::leading_whitespace_len(&text),
    ))
}

fn validate_source_navigation(
    document: &Document,
    outcome: &ExOutcome,
) -> Result<(), ExExecuteError> {
    if let Some(ExNavigation::PhysicalSourceOffset(source)) = outcome.navigation {
        document
            .source_point(source)
            .map_err(|error| ExExecuteError::Model(ModelTransactionError::Position(error)))?;
        let visible = document.visible_point_for_source(source, true)?;
        document.text_point(visible)?;
    }
    Ok(())
}

fn rebase_print_requests(
    document: &Document,
    prepared: &crate::document::PreparedModelTransaction,
    outcome: &mut ExOutcome,
) -> Result<(), ExExecuteError> {
    if !outcome.frontend_requests.iter().any(|request| {
        matches!(
            request,
            ExFrontendRequest::Info(ExInfoRequest::PrintLines { .. })
        )
    }) {
        return Ok(());
    }
    let candidate = document.prepared_candidate_document(prepared)?;
    let map = prepared.text_position_map();
    let text_range = |range: &Range<usize>| -> Result<Range<usize>, ExExecuteError> {
        let start = map
            .map_text_point(
                document.text_point(range.start)?,
                crate::document::Association::BeforeInsertion,
                BoundaryAffinity::Downstream,
                crate::document::DeletionRecovery::PreferFollowingThenPreceding,
            )
            .map_err(|error| ExExecuteError::Model(ModelTransactionError::Position(error)))?
            .value()
            .ok_or(DocumentError::AmbiguousProjection)?
            .offset();
        let end = map
            .map_text_point(
                document.text_point(range.end)?,
                crate::document::Association::AfterInsertion,
                BoundaryAffinity::Upstream,
                crate::document::DeletionRecovery::PreferFollowingThenPreceding,
            )
            .map_err(|error| ExExecuteError::Model(ModelTransactionError::Position(error)))?
            .value()
            .ok_or(DocumentError::AmbiguousProjection)?
            .offset();
        Ok(start..end.max(start))
    };
    let source_range = |range: &Range<usize>| -> Result<Range<usize>, ExExecuteError> {
        let source = map
            .source_position_map()
            .ok_or(DocumentError::AmbiguousProjection)?;
        let start = source
            .map_source_point(
                document.source_point(range.start).map_err(|error| {
                    ExExecuteError::Model(ModelTransactionError::Position(error))
                })?,
                crate::document::Association::BeforeInsertion,
                crate::document::DeletionRecovery::PreferFollowingThenPreceding,
            )
            .map_err(|error| ExExecuteError::Model(ModelTransactionError::Position(error)))?
            .value()
            .ok_or(DocumentError::AmbiguousProjection)?
            .offset();
        let end = source
            .map_source_point(
                document.source_point(range.end).map_err(|error| {
                    ExExecuteError::Model(ModelTransactionError::Position(error))
                })?,
                crate::document::Association::AfterInsertion,
                crate::document::DeletionRecovery::PreferFollowingThenPreceding,
            )
            .map_err(|error| ExExecuteError::Model(ModelTransactionError::Position(error)))?
            .value()
            .ok_or(DocumentError::AmbiguousProjection)?
            .offset();
        Ok(start..end.max(start))
    };
    let rebase_line = |line: &mut ResolvedExLine, end: bool| -> Result<(), ExExecuteError> {
        line.content = text_range(&line.content)?;
        line.text = text_range(&line.text)?;
        if let Some(source) = &line.source {
            line.source = Some(source_range(source)?);
        }
        if let Some(source) = &line.source_content {
            line.source_content = Some(source_range(source)?);
        }
        if line.domain == ExLineDomain::PhysicalSource {
            let source = line
                .source
                .as_ref()
                .ok_or(DocumentError::AmbiguousProjection)?;
            let at = if end && !source.is_empty() {
                source.end - 1
            } else {
                source.start
            };
            line.index = candidate.physical_line_index_at_source(at)?.min(
                candidate
                    .physical_source_line_number_count()
                    .saturating_sub(1),
            );
            let (source, content) = candidate.physical_line_ranges(line.index)?;
            let start = candidate.visible_point_for_source(source.start, true)?;
            let content_end = candidate.visible_point_for_source(content.end, false)?;
            let text_end = candidate.visible_point_for_source(source.end, false)?;
            line.content = start..content_end.max(start);
            line.text = start..text_end.max(start);
            line.source = Some(source);
            line.source_content = Some(content);
        }
        line.position.text_offset = line.content.start;
        Ok(())
    };
    for request in &mut outcome.frontend_requests {
        let ExFrontendRequest::Info(ExInfoRequest::PrintLines { range, .. }) = request else {
            continue;
        };
        range.document = candidate.id();
        range.revision = candidate.revision();
        range.text = text_range(&range.text)?;
        if let Some(source) = &range.source {
            range.source = Some(source_range(source)?);
        }
        rebase_line(&mut range.start, false)?;
        rebase_line(&mut range.end, true)?;
        for line in &mut range.lines {
            rebase_line(line, false)?;
        }
    }
    Ok(())
}

fn ex_model_error(
    error: ModelTransactionError,
    navigation: Option<HistoryNavigationRequest>,
) -> ExExecuteError {
    match error {
        ModelTransactionError::Document(error) => ExExecuteError::Document(error),
        ModelTransactionError::WrongDocument { .. } => ExExecuteError::WrongDocument,
        ModelTransactionError::StaleRevision { expected, actual } => {
            ExExecuteError::StalePlan { expected, actual }
        }
        ModelTransactionError::History(crate::document::HistoryError::Boundary(
            HistoryBoundary::Oldest,
        )) if navigation == Some(HistoryNavigationRequest::Undo) => ExExecuteError::NoUndo,
        ModelTransactionError::History(crate::document::HistoryError::Boundary(
            HistoryBoundary::NoPreferredRedo,
        )) if navigation == Some(HistoryNavigationRequest::Redo) => ExExecuteError::NoRedo,
        other => ExExecuteError::Model(other),
    }
}

/// Convenience for hosts that do not need to inspect staged side effects.
pub fn execute_ex<R: ExRegisterReader + ?Sized>(
    document: &mut Document,
    state: &mut ExExecutionState,
    context: &ExExecutionContext,
    command: &ExCommand,
    registers: &R,
) -> Result<ExOutcome, ExExecuteError> {
    let plan = prepare_ex(document, state, context, command, registers)?;
    commit_ex(document, state, plan)
}

fn push_file(plan: &mut ExPlan, request: ExFileRequest) {
    plan.outcome
        .frontend_requests
        .push(ExFrontendRequest::File(request));
}

fn effective_goto_count(
    range: Option<&ExRange>,
    explicit_count: Option<u64>,
    current_line: usize,
    line_count: usize,
) -> Result<u64, ExExecuteError> {
    if let Some(count) = explicit_count {
        return Ok(count);
    }
    let Some(range) = range else {
        return Ok(1);
    };
    let current = i128::try_from(current_line)
        .ok()
        .and_then(|line| line.checked_add(1))
        .ok_or(ExExecuteError::AddressOverflow)?;
    let last = i128::try_from(line_count).map_err(|_| ExExecuteError::AddressOverflow)?;
    let value = match range {
        ExRange::WholeFile => last,
        ExRange::Single(address) => resolve_goto_address(address.clone(), current, last)?,
        ExRange::Between {
            start,
            end,
            separator,
        } => {
            let start = resolve_goto_address(start.clone(), current, last)?;
            let end_current = match separator {
                RangeSeparator::Comma => current,
                RangeSeparator::Semicolon => start,
            };
            resolve_goto_address(end.clone(), end_current, last)?
        }
    };
    u64::try_from(value).map_err(|_| ExExecuteError::AddressOverflow)
}

fn resolve_goto_address(
    address: ExAddress,
    current: i128,
    last: i128,
) -> Result<i128, ExExecuteError> {
    let base = match address.base {
        AddressBase::Mark(_) | AddressBase::Search { .. } => {
            return Err(ExExecuteError::UnresolvedAddress)
        }
        AddressBase::Absolute(value) => i128::from(value),
        AddressBase::Current => current,
        AddressBase::Last => last,
    };
    let value = base
        .checked_add(i128::from(address.offset))
        .ok_or(ExExecuteError::AddressOverflow)?;
    if value < 0 || value > i128::from(u64::MAX) {
        return Err(ExExecuteError::AddressOverflow);
    }
    Ok(value)
}

/// Vim treats a zero or oversized `:goto` count as end-of-file. The mapping
/// layer itself remains strictly checked; this command policy computes one
/// legal source boundary before invoking it.
fn goto_source_offset(count: u64, source_len: usize) -> usize {
    if count == 0 {
        return source_len;
    }
    usize::try_from(count - 1)
        .unwrap_or(source_len)
        .min(source_len)
}

fn validate_current_line(current: usize, line_count: usize) -> Result<(), ExExecuteError> {
    if line_count == 0 || current >= line_count {
        Err(ExExecuteError::CurrentLineOutOfBounds {
            current,
            line_count,
        })
    } else {
        Ok(())
    }
}

fn validate_line_range(range: HardLineRange, line_count: usize) -> Result<(), ExExecuteError> {
    if range.start > range.end {
        return Err(ExExecuteError::InvertedRange {
            start: range.start,
            end: range.end,
        });
    }
    if range.end >= line_count {
        return Err(ExExecuteError::AddressOutOfBounds {
            value: range.end as i128 + 1,
            line_count,
            zero_allowed: false,
        });
    }
    Ok(())
}

fn hard_line_deletion_range(
    document: &Document,
    lines: HardLineRange,
) -> Result<Range<usize>, ExExecuteError> {
    let hard_lines = document.hard_line_snapshot();
    validate_line_range(lines, hard_lines.line_count())?;
    let first = hard_lines
        .line(lines.start)
        .ok_or(ExExecuteError::AddressOverflow)?;
    if lines.end + 1 < hard_lines.line_count() {
        let after = hard_lines
            .line(lines.end + 1)
            .ok_or(ExExecuteError::AddressOverflow)?;
        return Ok(first.content_range().start..after.content_range().start);
    }
    if lines.start > 0 {
        let preceding = hard_lines
            .line(lines.start - 1)
            .and_then(|line| line.separator_range())
            .ok_or(ExExecuteError::AddressOverflow)?;
        Ok(preceding.start..hard_lines.text_length())
    } else {
        Ok(0..hard_lines.text_length())
    }
}

fn line_start_after_deletion(
    document: &Document,
    deleted: HardLineRange,
) -> Result<usize, ExExecuteError> {
    let hard_lines = document.hard_line_snapshot();
    let line_count = hard_lines.line_count();
    let following = deleted.end.checked_add(1).filter(|&line| line < line_count);
    let (target_line, rebased_start) = if let Some(following) = following {
        let rebased_start = hard_lines
            .line(deleted.start)
            .map(|line| line.content_range().start)
            .ok_or(ExExecuteError::AddressOverflow)?;
        (following, rebased_start)
    } else if deleted.start > 0 {
        let preceding = deleted.start - 1;
        let rebased_start = hard_lines
            .line(preceding)
            .map(|line| line.content_range().start)
            .ok_or(ExExecuteError::AddressOverflow)?;
        (preceding, rebased_start)
    } else {
        return Ok(0);
    };
    let target = hard_lines
        .line(target_line)
        .ok_or(ExExecuteError::AddressOverflow)?;
    let target_range = target.content_range();
    let target_offset = super::first_nonblank_document(document, &hard_lines, target_range.start)
        - target_range.start;
    rebased_start
        .checked_add(target_offset)
        .ok_or(ExExecuteError::AddressOverflow)
}

pub(crate) fn plan_put(
    document: &Document,
    insertion_line: usize,
    register: &ExRegisterValue,
) -> Result<(FormattedPayloadEdit, usize), ExExecuteError> {
    let hard_lines = document.hard_line_snapshot();
    let line_count = hard_lines.line_count();
    if insertion_line > line_count {
        return Err(ExExecuteError::AddressOutOfBounds {
            value: insertion_line as i128,
            line_count,
            zero_allowed: true,
        });
    }
    let inserted = ex_register_logical_lines(register);
    let insertion_offset = line_insertion_offset(&hard_lines, insertion_line)?;
    let (payload, relative_content_start) =
        line_insertion_payload(&hard_lines, &inserted, insertion_line, line_count)?;
    let last_line_start = inserted
        .iter()
        .take(inserted.len().saturating_sub(1))
        .try_fold(relative_content_start, |offset, line| {
            offset.checked_add(line.len())?.checked_add(1)
        })
        .ok_or(ExExecuteError::AddressOverflow)?;
    let last_line_indent = inserted
        .last()
        .map_or(0, |line| first_nonblank_relative(line));
    let inserted_at = insertion_offset
        .checked_add(last_line_start)
        .and_then(|offset| offset.checked_add(last_line_indent))
        .ok_or(ExExecuteError::AddressOverflow)?;
    let edit = FormattedPayloadEdit::new(insertion_offset..insertion_offset, payload);
    Ok((edit, inserted_at))
}

fn hard_line_first_nonblank_offset(
    document: &Document,
    line_index: usize,
) -> Result<usize, ExExecuteError> {
    let hard_lines = document.hard_line_snapshot();
    let line = hard_lines
        .line(line_index)
        .ok_or(ExExecuteError::AddressOverflow)?;
    let range = line.content_range();
    Ok(super::first_nonblank_document(
        document,
        &hard_lines,
        range.start,
    ))
}

fn first_nonblank_relative(text: &str) -> usize {
    text.grapheme_indices(true)
        .find(|(_, grapheme)| !grapheme.chars().all(char::is_whitespace))
        .map_or(0, |(offset, _)| offset)
}

/// Converts only explicitly marked semantic breaks into line boundaries.
/// Literal U+000A values remain inside their logical line. A linewise
/// register's conventional final semantic terminator describes its shape and
/// is not an extra empty line inserted by `:put`.
fn ex_register_logical_lines(register: &ExRegisterValue) -> Vec<String> {
    let mut text_end = register.text.len();
    let mut breaks = register.hard_break_offsets();
    if register.kind == ExRegisterKind::Linewise
        && breaks
            .last()
            .is_some_and(|offset| offset.saturating_add(1) == text_end)
    {
        text_end -= 1;
        breaks = &breaks[..breaks.len() - 1];
    }

    let mut lines = Vec::with_capacity(breaks.len() + 1);
    let mut start = 0;
    for &hard_break in breaks {
        if hard_break >= text_end {
            break;
        }
        lines.push(register.text[start..hard_break].to_owned());
        start = hard_break + 1;
    }
    lines.push(register.text[start..text_end].to_owned());
    lines
}

fn transfer_cursor_offset(
    document: &Document,
    operation: HardLineTransfer,
    source: Range<usize>,
    destination: usize,
) -> Result<usize, ExExecuteError> {
    let hard_lines = document.hard_line_snapshot();
    let line_count = hard_lines.line_count();
    if source.start >= source.end || source.end > line_count {
        return Err(ExExecuteError::AddressOutOfBounds {
            value: source.end as i128,
            line_count,
            zero_allowed: false,
        });
    }
    if destination > line_count {
        return Err(ExExecuteError::AddressOutOfBounds {
            value: destination as i128,
            line_count,
            zero_allowed: true,
        });
    }

    if operation == HardLineTransfer::Move && source.start < destination && destination < source.end
    {
        return Err(ExExecuteError::DestinationInsideRange);
    }

    // The cursor follows the last transferred line. Its relative position
    // inside the source span survives the transfer, including literal LFs.
    let first = line_insertion_offset(&hard_lines, source.start)?;
    let last = hard_lines
        .line(source.end - 1)
        .ok_or(ExExecuteError::AddressOverflow)?;
    let target = super::first_nonblank_document(document, &hard_lines, last.content_range().start);
    let mut insertion = line_insertion_offset(&hard_lines, destination)?;
    if destination == line_count {
        // Appending inserts a separator before the transferred rows.
        insertion = insertion
            .checked_add(1)
            .ok_or(ExExecuteError::AddressOverflow)?;
    }
    if operation == HardLineTransfer::Move && destination >= source.end {
        let removed = last.content_range().end - first + 1;
        insertion = insertion
            .checked_sub(removed)
            .ok_or(ExExecuteError::AddressOverflow)?;
    }
    insertion
        .checked_add(target - first)
        .ok_or(ExExecuteError::AddressOverflow)
}

fn line_insertion_offset(
    snapshot: &HardLineSnapshot,
    insertion_line: usize,
) -> Result<usize, ExExecuteError> {
    if insertion_line == snapshot.line_count() {
        Ok(snapshot.text_length())
    } else {
        snapshot
            .line(insertion_line)
            .map(|line| line.content_range().start)
            .ok_or(ExExecuteError::AddressOverflow)
    }
}

fn line_insertion_payload(
    snapshot: &HardLineSnapshot,
    inserted: &[String],
    insertion_line: usize,
    existing_line_count: usize,
) -> Result<(FormattedTextPayload, usize), ExExecuteError> {
    if inserted.is_empty() || insertion_line > existing_line_count {
        return Err(ExExecuteError::AddressOverflow);
    }
    let (mut text, mut hard_breaks) = render_logical_lines(inserted)?;
    let relative_content_start = if insertion_line == existing_line_count && insertion_line != 0 {
        text.insert(0, '\n');
        for offset in &mut hard_breaks {
            *offset = offset
                .checked_add(1)
                .ok_or(ExExecuteError::AddressOverflow)?;
        }
        hard_breaks.insert(0, 0);
        1
    } else {
        hard_breaks.push(text.len());
        text.push('\n');
        0
    };
    Ok((
        FormattedTextPayload::new(snapshot, text, hard_breaks)?,
        relative_content_start,
    ))
}

fn render_logical_lines(lines: &[String]) -> Result<(String, Vec<usize>), ExExecuteError> {
    let text_length = lines
        .iter()
        .try_fold(0usize, |length, line| length.checked_add(line.len()))
        .ok_or(ExExecuteError::AddressOverflow)?;
    let text_length = text_length
        .checked_add(lines.len().saturating_sub(1))
        .ok_or(ExExecuteError::AddressOverflow)?;
    let mut text = String::with_capacity(text_length);
    let mut hard_breaks = Vec::with_capacity(lines.len().saturating_sub(1));
    for (index, line) in lines.iter().enumerate() {
        text.push_str(line);
        if index + 1 < lines.len() {
            hard_breaks.push(text.len());
            text.push('\n');
        }
    }
    Ok((text, hard_breaks))
}

fn prepare_substitute(
    document: &Document,
    state: &ExExecutionState,
    context: &ExExecutionContext,
    command: &ExCommand,
    substitute: &Substitute,
    plan: &mut ExPlan,
) -> Result<(), ExExecuteError> {
    let pattern = if substitute.pattern.is_empty() {
        context
            .last_search_pattern
            .clone()
            .ok_or(ExExecuteError::NoPreviousSearch)?
    } else {
        substitute.pattern.clone()
    };
    let flags = effective_flags(
        &substitute.flags,
        state.last_substitute.as_ref(),
        context.vim_options.flag("gdefault"),
    );
    let stored = StoredSubstitute {
        pattern,
        replacement: substitute.replacement.clone(),
        flags: flags.clone(),
    };
    plan_substitution(
        document,
        context,
        command.range.as_ref(),
        substitute.count,
        stored,
        plan,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_repeat_substitute(
    document: &Document,
    state: &ExExecutionState,
    context: &ExExecutionContext,
    command: &ExCommand,
    pattern_source: RepeatPattern,
    flags: &SubstituteFlags,
    count: Option<u64>,
    plan: &mut ExPlan,
) -> Result<(), ExExecuteError> {
    let previous = state
        .last_substitute
        .as_ref()
        .ok_or(ExExecuteError::NoPreviousSubstitute)?;
    let pattern = match pattern_source {
        RepeatPattern::LastSubstitute => previous.pattern.clone(),
        RepeatPattern::LastSearch => context
            .last_search_pattern
            .clone()
            .ok_or(ExExecuteError::NoPreviousSearch)?,
    };
    let stored = StoredSubstitute {
        pattern,
        replacement: previous.replacement.clone(),
        flags: effective_flags(flags, Some(previous), context.vim_options.flag("gdefault")),
    };
    plan_substitution(
        document,
        context,
        command.range.as_ref(),
        count,
        stored,
        plan,
    )
}

fn effective_flags(
    requested: &SubstituteFlags,
    previous: Option<&StoredSubstitute>,
    gdefault: bool,
) -> SubstituteFlags {
    let mut result = if requested.use_previous_flags {
        previous
            .map(|value| value.flags.clone())
            .unwrap_or_default()
    } else {
        SubstituteFlags::default()
    };
    if !requested.use_previous_flags {
        result.global = gdefault;
    }
    result.global ^= requested.global;
    result.confirm |= requested.confirm;
    result.print |= requested.print;
    result.number |= requested.number;
    result.list |= requested.list;
    result.suppress_errors |= requested.suppress_errors;
    result.use_previous_flags = requested.use_previous_flags;
    if requested.ignore_case.is_some() {
        result.ignore_case = requested.ignore_case;
    }
    if requested.occurrence.is_some() {
        result.occurrence = requested.occurrence;
    }
    result
}

fn plan_substitution(
    document: &Document,
    context: &ExExecutionContext,
    _range: Option<&ExRange>,
    _count: Option<u64>,
    stored: StoredSubstitute,
    plan: &mut ExPlan,
) -> Result<(), ExExecuteError> {
    document.require_modifiable()?;
    let lines = context
        .resolved_addresses
        .as_ref()
        .and_then(|addresses| addresses.range.clone())
        .ok_or(ExExecuteError::AddressOverflow)?;
    let limits = RegexLimits::default();
    if document.format().is_markdown()
        && matches!(stored.pattern.as_str(), "\r" | r"\r")
        && stored.replacement.is_empty()
        && !stored.flags.confirm
        && lines.source.is_some()
    {
        return plan_physical_carriage_return_removal(document, &lines, stored, limits, plan);
    }
    let regex = CompiledRegex::compile(
        &stored.pattern,
        stored
            .flags
            .ignore_case
            .unwrap_or(context.search_options.case_insensitive(&stored.pattern)?),
        limits,
    )?;
    let replacement = ReplacementTemplate::compile(&stored.replacement, &regex)?;
    let (edits, payload_edits, fragment_edits, substitutions) =
        substitution_edits(document, &lines, &regex, &replacement, &stored, limits)?;
    if substitutions == 0 && !stored.flags.suppress_errors {
        return Err(ExExecuteError::PatternNotFound(stored.pattern));
    }
    if stored.flags.confirm && substitutions != 0 {
        return Err(ExExecuteError::NeedsPolicy(
            ExPolicyRequest::ConfirmSubstitution(Box::new(SubstitutePreview {
                document_id: document.id(),
                revision: document.revision(),
                stored: stored.clone(),
                lines,
                pattern: stored.pattern,
                replacement: stored.replacement,
                matches: substitutions,
                edits,
                payload_edits,
                fragment_edits,
            })),
        ));
    }

    if substitutions != 0 {
        plan.affected_marks = Some((
            ExAffectedMarkKind::Substitute,
            lines.start.content.start..lines.end.content.end,
        ));
    }
    plan.outcome.substitutions = substitutions;
    if let Some(first) = edits.first() {
        plan.outcome.navigation = Some(ExNavigation::TextOffset(first.range.start));
    }
    if stored.flags.print || stored.flags.number || stored.flags.list {
        plan.outcome
            .frontend_requests
            .push(ExFrontendRequest::Info(ExInfoRequest::PrintLines {
                range: lines,
                number: stored.flags.number,
                list: stored.flags.list,
            }));
    }
    plan.mutation = ExMutation::Model(ModelRequest::ApplyFragmentEdits {
        document: document.id(),
        revision: document.revision(),
        edits: fragment_edits,
    });
    plan.next_substitute = Some(stored);
    Ok(())
}

/// An exact CR deletion over physical addresses edits literal source. A CR
/// can hide in syntax or keep a blank row from collapsing in Preview.
fn plan_physical_carriage_return_removal(
    document: &Document,
    lines: &ResolvedExRange,
    stored: StoredSubstitute,
    limits: RegexLimits,
    plan: &mut ExPlan,
) -> Result<(), ExExecuteError> {
    use crate::document::SourcePatch;
    let occurrence = stored.flags.occurrence.unwrap_or(1);
    let skip = occurrence
        .checked_sub(1)
        .ok_or(ExExecuteError::InvalidCount(0))?;
    if lines.source.as_ref().unwrap().len() as u64 > limits.work {
        return Err(RegexError::RegexResourceLimit("search work").into());
    }
    let mut patches = Vec::new();
    for index in lines.start.index..=lines.end.index {
        patches.extend(
            document
                .physical_line_carriage_returns(index)?
                .into_iter()
                .skip(usize::try_from(skip).unwrap_or(usize::MAX))
                .take(if stored.flags.global { usize::MAX } else { 1 })
                .map(|range| SourcePatch::primary(range, Vec::new())),
        );
    }
    if patches.is_empty() && !stored.flags.suppress_errors {
        return Err(ExExecuteError::PatternNotFound(stored.pattern));
    }
    plan.outcome.substitutions = patches.len();
    if let Some(first) = patches.first() {
        plan.outcome.navigation = Some(ExNavigation::PhysicalSourceOffset(first.range().start));
        plan.affected_marks = Some((
            ExAffectedMarkKind::Substitute,
            lines.start.content.start..lines.end.content.end,
        ));
    }
    if stored.flags.print || stored.flags.number || stored.flags.list {
        plan.outcome
            .frontend_requests
            .push(ExFrontendRequest::Info(ExInfoRequest::PrintLines {
                range: lines.clone(),
                number: stored.flags.number,
                list: stored.flags.list,
            }));
    }
    plan.mutation = ExMutation::Model(ModelRequest::ApplyPhysicalSourcePatches {
        document: document.id(),
        revision: document.revision(),
        patches,
    });
    plan.next_substitute = Some(stored);
    Ok(())
}

/// Independent one-line substitutions can share a single verified transaction.
/// Keep each target's matching scope and ordered Ex state, but do not publish
/// intermediate revisions whose contents cannot affect the other targets.
pub(super) fn prepare_global_substitutions<R: ExRegisterReader + ?Sized>(
    document: &Document,
    state: &ExExecutionState,
    context: &ExExecutionContext,
    command: &ExCommand,
    registers: &R,
    lines: &[ResolvedExLine],
) -> Result<Option<ExPlan>, ExExecuteError> {
    let ExAction::Substitute(substitute) = &command.action else {
        return Ok(None);
    };
    if command.range.is_some()
        || substitute.count.is_some()
        || substitute.flags.confirm
        || substitute.flags.print
        || substitute.flags.number
        || substitute.flags.list
    {
        return Ok(None);
    }
    let mut combined = ExPlan::empty(document);
    let mut all_edits = Vec::new();
    for line in lines {
        let mut context = context.clone();
        context.current_line = document
            .hard_line_at_offset(line.content.start)
            .ok_or(ExExecuteError::AddressOverflow)?;
        context.resolved_addresses = Some(ResolvedExAddresses {
            document: document.id(),
            revision: document.revision(),
            range: Some(ResolvedExRange {
                document: document.id(),
                revision: document.revision(),
                start: line.clone(),
                end: line.clone(),
                text: line.text.clone(),
                source: line.source.clone(),
                lines: vec![line.clone()],
            }),
            destination: None,
            destination_before_first: false,
            navigation: None,
            search: None,
        });
        let plan = prepare_ex(document, state, &context, command, registers)?;
        if !plan.outcome.frontend_requests.is_empty() {
            return Ok(None);
        }
        let ExMutation::Model(ModelRequest::ApplyFragmentEdits { edits, .. }) = plan.mutation
        else {
            return Ok(None);
        };
        for edit in &edits {
            if edit.range.start < line.content.start
                || edit.range.end > line.content.end
                || edit.fragments.iter().any(|fragment| match fragment {
                    crate::document::ReplacementFragment::Literal(payload) => {
                        !payload.break_offsets().is_empty()
                    }
                    crate::document::ReplacementFragment::Capture(range) => {
                        range.start < line.content.start || range.end > line.content.end
                    }
                })
            {
                return Ok(None);
            }
        }
        if let Some(ExNavigation::TextOffset(at)) = plan.outcome.navigation {
            combined.outcome.navigation = Some(ExNavigation::TextOffset(at));
        }
        if plan.affected_marks.is_some() {
            combined.affected_marks = plan.affected_marks;
        }
        combined.outcome.substitutions += plan.outcome.substitutions;
        combined.next_substitute = plan.next_substitute;
        all_edits.extend(edits);
    }
    combined.mutation = ExMutation::Model(ModelRequest::ApplyFragmentEdits {
        document: document.id(),
        revision: document.revision(),
        edits: all_edits,
    });
    Ok(Some(combined))
}

/// A physical endpoint contributes its exact byte boundary; a contextual edge
/// contributes its verified visible boundary. No enclosing paragraph is added.
pub(super) fn addressed_source_bounds(
    document: &Document,
    range: &ResolvedExRange,
) -> Result<Option<Range<usize>>, ExExecuteError> {
    if let Some(source) = &range.source {
        return Ok(Some(source.clone()));
    }
    let start = range.start.source.as_ref().map(|source| source.start);
    let end = range.end.source.as_ref().map(|source| source.end);
    if start.is_none() && end.is_none() {
        return Ok(None);
    }
    Ok(Some(document.addressed_source_range(
        range.text.clone(),
        start,
        end,
    )?))
}

pub(super) fn addressed_match_scope(
    document: &Document,
    range: &ResolvedExRange,
) -> Result<Range<usize>, ExExecuteError> {
    let start = range.start.content.start;
    let end = range.end.content.end;
    document.text_point(start)?;
    document.text_point(end)?;
    Ok(start..end.max(start))
}

pub(crate) fn addressed_match_eligible(
    document: &Document,
    range: &ResolvedExRange,
    matched: Range<usize>,
) -> Result<bool, ExExecuteError> {
    if matched.start < range.text.start || range.text.end < matched.end {
        return Ok(false);
    }
    match addressed_source_bounds(document, range)? {
        Some(source) => {
            // Eligibility concerns complete contributors; edit validation still
            // checks the original regex endpoints after occurrence selection.
            let snapshot = document.hard_line_snapshot();
            let mut contributors = matched;
            for (at, start) in [(contributors.start, true), (contributors.end, false)] {
                if let Err(error) = document.text_point(at) {
                    if !matches!(error, DocumentError::NotGraphemeBoundary(_)) {
                        return Err(error.into());
                    }
                    if start {
                        contributors.start = snapshot
                            .previous_grapheme_boundary(at)
                            .ok_or(ExExecuteError::AddressOverflow)?;
                    } else {
                        contributors.end = snapshot
                            .next_grapheme_boundary(at)
                            .ok_or(ExExecuteError::AddressOverflow)?;
                    }
                }
            }
            Ok(document.formatted_range_within_source(contributors, source)?)
        }
        None => Ok(true),
    }
}

pub(super) fn addressed_match_line(
    document: &Document,
    range: &ResolvedExRange,
    at: usize,
) -> Result<usize, ExExecuteError> {
    if !range.lines.is_empty() {
        let index = range
            .lines
            .partition_point(|line| line.content.end <= at && line.content.start < at);
        return Ok(range.lines.get(index).unwrap_or(&range.end).index);
    }
    if range.start.domain == ExLineDomain::PhysicalSource
        || range.end.domain == ExLineDomain::PhysicalSource
    {
        let source = document
            .projection()
            .source_insertion_point(at, true)
            .ok_or(DocumentError::AmbiguousProjection)?;
        return Ok(document.physical_line_index_at_source(source)?);
    }
    document
        .hard_line_at_offset(at)
        .ok_or(ExExecuteError::AddressOverflow)
}

/// Print selected visible text with physical source-file labels. Numeric ranges
/// retain physical line boundaries; contextual ranges retain real formatted breaks.
pub fn addressed_text_lines(
    document: &Document,
    range: &ResolvedExRange,
) -> Result<Vec<(usize, Range<usize>, String)>, ExExecuteError> {
    if range.document != document.id() {
        return Err(ExExecuteError::WrongDocument);
    }
    if range.revision != document.revision() {
        return Err(ExExecuteError::StalePlan {
            expected: range.revision,
            actual: document.revision(),
        });
    }
    let snapshot = document.hard_line_snapshot();
    let source_bounds = addressed_source_bounds(document, range)?;
    let eligible_text = |content: Range<usize>,
                         source: Option<&Range<usize>>|
     -> Result<String, ExExecuteError> {
        if source.is_none()
            || document.formatted_range_within_source(content.clone(), source.unwrap().clone())?
        {
            return Ok(snapshot
                .slice_utf8(content)
                .map_err(DocumentError::FormattedTextStorage)?);
        }
        // Only a physical edge cutting a contributor requires local filtering.
        // Interior lines take the single-slice fast path above.
        let source = source.unwrap();
        let mut text = String::new();
        let mut at = content.start;
        while at < content.end {
            let next = snapshot
                .next_grapheme_boundary(at)
                .ok_or(ExExecuteError::AddressOverflow)?
                .min(content.end);
            if document.formatted_range_within_source(at..next, source.clone())? {
                text.push_str(
                    &snapshot
                        .slice_utf8(at..next)
                        .map_err(DocumentError::FormattedTextStorage)?,
                );
            }
            at = next;
        }
        Ok(text)
    };
    let mut result = Vec::new();
    if range.start.domain == ExLineDomain::PhysicalSource
        && range.end.domain == ExLineDomain::PhysicalSource
    {
        for index in range.start.index..=range.end.index {
            let (source, content) = document.physical_line_ranges(index)?;
            let start = document.visible_point_for_source(content.start, true)?;
            let end = document.visible_point_for_source(content.end, false)?;
            let content = start..end.max(start);
            let text = eligible_text(content.clone(), Some(&source))?;
            result.push((index, content, text));
        }
        return Ok(result);
    }
    // Contextual output follows real formatted breaks inside the selected
    // boundaries; cached wrapping never changes print grouping.
    let first = snapshot
        .line_at_offset(range.text.start)
        .map_err(|_| ExExecuteError::AddressOverflow)?
        .index();
    let last = snapshot
        .line_at_offset(range.end.content.end)
        .map_err(|_| ExExecuteError::AddressOverflow)?
        .index();
    for index in first..=last {
        let content = snapshot
            .line(index)
            .ok_or(ExExecuteError::AddressOverflow)?
            .content_range();
        let content = content.start.max(range.text.start)..content.end.min(range.end.content.end);
        if content.start > content.end {
            continue;
        }
        let text = eligible_text(content.clone(), source_bounds.as_ref())?;
        let source = document
            .projection()
            .source_insertion_point(content.start, true)
            .ok_or(DocumentError::AmbiguousProjection)?;
        result.push((
            document.physical_line_index_at_source(source)?,
            content,
            text,
        ));
    }
    Ok(result)
}

fn substitution_edits(
    document: &Document,
    lines: &ResolvedExRange,
    regex: &CompiledRegex,
    replacement: &ReplacementTemplate,
    substitute: &StoredSubstitute,
    limits: RegexLimits,
) -> Result<
    (
        Vec<TextEdit>,
        Vec<FormattedPayloadEdit>,
        Vec<crate::document::FragmentEdit>,
        usize,
    ),
    ExExecuteError,
> {
    use crate::document::{FragmentEdit, ReplacementFragment};
    let snapshot = document.hard_line_snapshot();
    let scope = addressed_match_scope(document, lines)?;
    let start = scope.start;
    let end = scope.end;
    let input = RegexInput::new(&snapshot);
    let mut work = RegexWork::new(limits);
    let matches = regex.find_all(&input, start..end, &mut work)?;
    let occurrence = substitute.flags.occurrence.unwrap_or(1);
    if occurrence == 0 {
        return Err(ExExecuteError::InvalidCount(0));
    }
    let mut per_line = std::collections::HashMap::<usize, u64>::new();
    let mut selected = Vec::new();
    for matched in matches {
        if !addressed_match_eligible(document, lines, matched.range())? {
            continue;
        }
        let line = addressed_match_line(document, lines, matched.range().start)?;
        let ordinal = per_line.entry(line).or_default();
        *ordinal += 1;
        if if substitute.flags.global {
            *ordinal >= occurrence
        } else {
            *ordinal == occurrence
        } {
            matched.validate_edit(&snapshot)?;
            selected.push(matched);
        }
    }
    // Every selected extent is validated before building any source transaction.
    let mut edits = Vec::new();
    let mut payload_edits = Vec::new();
    let mut fragment_edits = Vec::new();
    for matched in selected {
        let mut text = String::new();
        let mut breaks = Vec::new();
        let mut fragments = Vec::new();
        for fragment in replacement.expand(&matched, &input)? {
            match fragment {
                ExpandedFragment::Literal {
                    text: part,
                    break_offsets,
                } => {
                    if document.file_format() != crate::document::FileFormat::Mac
                        && part
                            .match_indices('\n')
                            .any(|(at, _)| break_offsets.binary_search(&at).is_err())
                    {
                        return Err(ExExecuteError::UnrepresentableReplacementLineFeed);
                    }
                    breaks.extend(break_offsets.iter().map(|at| text.len() + at));
                    text.push_str(&part);
                    fragments.push(ReplacementFragment::Literal(FormattedTextPayload::new(
                        &snapshot,
                        part,
                        break_offsets,
                    )?));
                }
                ExpandedFragment::Capture(range) => {
                    breaks.extend(
                        input
                            .hard_break_offsets(range.clone())
                            .map(|at| text.len() + at - range.start),
                    );
                    text.push_str(
                        &snapshot
                            .slice_utf8(range.clone())
                            .expect("validated capture boundaries"),
                    );
                    fragments.push(ReplacementFragment::Capture(range));
                }
            }
        }
        edits.push(TextEdit::new(matched.range(), text.clone()));
        payload_edits.push(FormattedPayloadEdit::new(
            matched.range(),
            FormattedTextPayload::new(&snapshot, text, breaks)?,
        ));
        fragment_edits.push(FragmentEdit {
            range: matched.range(),
            fragments,
        });
    }
    let total = edits.len();
    Ok((edits, payload_edits, fragment_edits, total))
}

fn prepare_set(
    document: &Document,
    context: &ExExecutionContext,
    scope: SetScope,
    operation: &SetOperation,
    plan: &mut ExPlan,
) -> Result<(), ExExecuteError> {
    let mut values = PendingOptions {
        wrap: context.wrap,
        number: context.number,
        file_format: document.file_format(),
        fileformats: context.fileformats.clone(),
        search_options: context.search_options,
        selection_options: context.selection_options.clone(),
        text_width: context.text_width,
        reflow_options: context.reflow_options.clone(),
        indentation: context.indentation,
        visible_whitespace: context.visible_whitespace.clone(),
        vim_options: context.vim_options.clone(),
    };
    values.vim_options.sync_document_policy(document);
    match operation {
        SetOperation::ShowChanged => {
            let mut shown = Vec::new();
            let defaults = super::SelectionOptions::default();
            if !values.selection_options.autoselect {
                shown.push(display(
                    ExOptionName::AutoSelect,
                    ExOptionValue::Boolean(false),
                ));
            }
            if !values.selection_options.shiftselect {
                shown.push(display(
                    ExOptionName::ShiftSelect,
                    ExOptionValue::Boolean(false),
                ));
            }
            if values.selection_options.keymodel != defaults.keymodel {
                shown.push(display(
                    ExOptionName::KeyModel,
                    ExOptionValue::String(values.selection_options.keymodel.clone()),
                ));
            }
            if values.selection_options.selectmode != defaults.selectmode {
                shown.push(display(
                    ExOptionName::SelectMode,
                    ExOptionValue::String(values.selection_options.selectmode.clone()),
                ));
            }
            if values.visible_whitespace.enabled.is_some() {
                shown.push(display(
                    ExOptionName::List,
                    ExOptionValue::Boolean(values.visible_whitespace.enabled()),
                ));
            }
            if values.visible_whitespace.listchars.is_some() {
                shown.push(display(
                    ExOptionName::ListChars,
                    ExOptionValue::String(values.visible_whitespace.listchars().into()),
                ));
            }
            if values.search_options.hlsearch {
                shown.push(display(
                    ExOptionName::HlSearch,
                    ExOptionValue::Boolean(true),
                ));
            }
            if !values.search_options.incsearch {
                shown.push(display(
                    ExOptionName::IncSearch,
                    ExOptionValue::Boolean(false),
                ));
            }
            if values.search_options.ignorecase {
                shown.push(display(
                    ExOptionName::IgnoreCase,
                    ExOptionValue::Boolean(true),
                ));
            }
            if values.search_options.smartcase {
                shown.push(display(
                    ExOptionName::SmartCase,
                    ExOptionValue::Boolean(true),
                ));
            }
            if !values.search_options.wrapscan {
                shown.push(display(
                    ExOptionName::WrapScan,
                    ExOptionValue::Boolean(false),
                ));
            }
            if values.number {
                shown.push(display(ExOptionName::Number, ExOptionValue::Boolean(true)));
            }
            if values.wrap {
                shown.push(display(ExOptionName::Wrap, ExOptionValue::Boolean(true)));
            }
            if values.text_width.local_override().is_some() {
                shown.push(display(
                    ExOptionName::TextWidth,
                    ExOptionValue::Number(values.text_width.effective()),
                ));
            }
            for (display, explicit) in reflow_option_values(&values.reflow_options)
                .into_iter()
                .zip([
                    values.reflow_options.format_options.is_some(),
                    values.reflow_options.comments.is_some(),
                    values.reflow_options.format_list_pattern.is_some(),
                ])
            {
                if explicit {
                    shown.push(display);
                }
            }
            let defaults = {
                let mut d = values.indentation;
                d.local = Default::default();
                indentation_options(d)
            };
            shown.extend(
                indentation_options(values.indentation)
                    .into_iter()
                    .zip(defaults)
                    .filter_map(|(value, default)| (value != default).then_some(value)),
            );
            if values.file_format != FileFormat::Unix {
                shown.push(display(
                    ExOptionName::FileFormat,
                    ExOptionValue::FileFormat(values.file_format),
                ));
            }
            if values.fileformats != [FileFormat::Unix, FileFormat::Dos] {
                shown.push(display(
                    ExOptionName::FileFormats,
                    ExOptionValue::FileFormats(values.fileformats.clone()),
                ));
            }
            plan.outcome
                .frontend_requests
                .push(ExFrontendRequest::Info(ExInfoRequest::Options(shown)));
            if let Some(changed) = values.vim_options.changed_listing() {
                plan.outcome
                    .frontend_requests
                    .push(ExFrontendRequest::Info(ExInfoRequest::Message(changed)));
            }
        }
        SetOperation::ShowAll => {
            plan.outcome
                .frontend_requests
                .push(ExFrontendRequest::Info(ExInfoRequest::Options(
                    all_option_values(&values),
                )));
        }
        SetOperation::Options(operations) => {
            let original_file_format = values.file_format;
            for operation in operations {
                apply_option_operation(scope, operation, &mut values, plan)?;
            }
            for effect in &plan.outcome.vim_option_effects {
                let request = match effect.name.as_str() {
                    "fileencoding" => {
                        let value = effect.new_value.text();
                        let target = match value.to_ascii_lowercase().as_str() {
                            "" | "utf8" | "utf-8" => crate::document::Encoding::Utf8,
                            "latin1" | "latin-1" | "iso-8859-1" => {
                                crate::document::Encoding::Latin1
                            }
                            "utf-16le" | "utf16le" | "ucs-2le" => {
                                crate::document::Encoding::Utf16Le
                            }
                            "utf-16" | "utf-16be" | "utf16" | "utf16be" | "ucs-2" => {
                                crate::document::Encoding::Utf16Be
                            }
                            _ => {
                                return Err(ExExecuteError::InvalidOptionValue {
                                    option: "fileencoding".into(),
                                    value,
                                })
                            }
                        };
                        Some(ModelRequest::SetEncoding {
                            document: document.id(),
                            revision: document.revision(),
                            target,
                        })
                    }
                    "bomb" => Some(ModelRequest::SetBomPolicy {
                        document: document.id(),
                        revision: document.revision(),
                        policy: if effect.new_value.number() != 0 {
                            crate::document::BomPolicy::Always
                        } else {
                            crate::document::BomPolicy::Never
                        },
                    }),
                    _ => None,
                };
                if let Some(request) = request {
                    if !matches!(plan.mutation, ExMutation::None) {
                        return Err(ExExecuteError::ConflictingOptionChanges(
                            effect.name.clone(),
                        ));
                    }
                    plan.mutation = ExMutation::Model(request);
                }
            }
            if values.file_format != original_file_format {
                if !matches!(plan.mutation, ExMutation::None) {
                    return Err(ExExecuteError::ConflictingOptionChanges(
                        "fileformat".to_owned(),
                    ));
                }
                plan.stage_file_format(document, values.file_format);
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct PendingOptions {
    wrap: bool,
    number: bool,
    file_format: FileFormat,
    fileformats: Vec<FileFormat>,
    search_options: super::search_regex::SearchOptions,
    selection_options: super::SelectionOptions,
    text_width: crate::document::TextWidthSetting,
    reflow_options: crate::document::ReflowOptions,
    indentation: crate::document::IndentationSetting,
    visible_whitespace: super::VisibleWhitespaceSetting,
    vim_options: super::options::VimOptions,
}

/// Current values of the options `:set all` lists, for script `&name` reads.
pub(crate) fn current_option_values(
    document: &Document,
    context: &ExExecutionContext,
) -> Vec<ExOptionDisplay> {
    all_option_values(&PendingOptions {
        wrap: context.wrap,
        number: context.number,
        file_format: document.file_format(),
        fileformats: context.fileformats.clone(),
        search_options: context.search_options,
        selection_options: context.selection_options.clone(),
        text_width: context.text_width,
        reflow_options: context.reflow_options.clone(),
        indentation: context.indentation,
        visible_whitespace: context.visible_whitespace.clone(),
        vim_options: Default::default(),
    })
}

fn all_option_values(values: &PendingOptions) -> Vec<ExOptionDisplay> {
    let mut result = vec![
        display(
            ExOptionName::AutoSelect,
            ExOptionValue::Boolean(values.selection_options.autoselect),
        ),
        display(
            ExOptionName::ShiftSelect,
            ExOptionValue::Boolean(values.selection_options.shiftselect),
        ),
        display(
            ExOptionName::KeyModel,
            ExOptionValue::String(values.selection_options.keymodel.clone()),
        ),
        display(
            ExOptionName::SelectMode,
            ExOptionValue::String(values.selection_options.selectmode.clone()),
        ),
        display(
            ExOptionName::HlSearch,
            ExOptionValue::Boolean(values.search_options.hlsearch),
        ),
        display(
            ExOptionName::IncSearch,
            ExOptionValue::Boolean(values.search_options.incsearch),
        ),
        display(
            ExOptionName::List,
            ExOptionValue::Boolean(values.visible_whitespace.enabled()),
        ),
        display(
            ExOptionName::ListChars,
            ExOptionValue::String(values.visible_whitespace.listchars().into()),
        ),
        display(
            ExOptionName::IgnoreCase,
            ExOptionValue::Boolean(values.search_options.ignorecase),
        ),
        display(
            ExOptionName::SmartCase,
            ExOptionValue::Boolean(values.search_options.smartcase),
        ),
        display(
            ExOptionName::WrapScan,
            ExOptionValue::Boolean(values.search_options.wrapscan),
        ),
        display(ExOptionName::Wrap, ExOptionValue::Boolean(values.wrap)),
        display(ExOptionName::Number, ExOptionValue::Boolean(values.number)),
        display(
            ExOptionName::TextWidth,
            ExOptionValue::Number(values.text_width.effective()),
        ),
        display(
            ExOptionName::FileFormat,
            ExOptionValue::FileFormat(values.file_format),
        ),
        display(
            ExOptionName::FileFormats,
            ExOptionValue::FileFormats(values.fileformats.clone()),
        ),
    ];
    result.extend(reflow_option_values(&values.reflow_options));
    result.extend(indentation_options(values.indentation));
    result
}

fn display(name: ExOptionName, value: ExOptionValue) -> ExOptionDisplay {
    ExOptionDisplay { name, value }
}

fn indentation_options(setting: crate::document::IndentationSetting) -> Vec<ExOptionDisplay> {
    let value = setting.effective();
    vec![
        display(
            ExOptionName::AutoIndent,
            ExOptionValue::Boolean(value.autoindent),
        ),
        display(ExOptionName::TabStop, ExOptionValue::Number(value.tabstop)),
        display(
            ExOptionName::ShiftWidth,
            ExOptionValue::Number(value.shiftwidth),
        ),
        display(
            ExOptionName::SoftTabStop,
            ExOptionValue::Integer(value.softtabstop),
        ),
        display(
            ExOptionName::ExpandTab,
            ExOptionValue::Boolean(value.expandtab),
        ),
        display(
            ExOptionName::SmartTab,
            ExOptionValue::Boolean(value.smarttab),
        ),
    ]
}
fn apply_indentation_option(
    scope: SetScope,
    operation: &OptionOperation,
    values: &mut crate::document::IndentationSetting,
    plan: &mut ExPlan,
) -> Result<bool, ExExecuteError> {
    let name = operation.name.to_ascii_lowercase();
    let key = match name.as_str() {
        "autoindent" | "ai" => ExOptionName::AutoIndent,
        "tabstop" | "ts" => ExOptionName::TabStop,
        "shiftwidth" | "sw" => ExOptionName::ShiftWidth,
        "softtabstop" | "sts" => ExOptionName::SoftTabStop,
        "expandtab" | "et" => ExOptionName::ExpandTab,
        "smarttab" | "sta" => ExOptionName::SmartTab,
        _ => return Ok(false),
    };
    if operation.action == OptionAction::Query {
        let display = indentation_options(*values)
            .into_iter()
            .find(|d| d.name == key)
            .unwrap();
        show_option(plan, key, display.value);
        return Ok(true);
    }
    let old = *values;
    let effective = values.effective();
    let boolean = match key {
        ExOptionName::AutoIndent => Some((&mut values.local.autoindent, effective.autoindent)),
        ExOptionName::ExpandTab => Some((&mut values.local.expandtab, effective.expandtab)),
        ExOptionName::SmartTab => Some((&mut values.local.smarttab, effective.smarttab)),
        _ => None,
    };
    if let Some((local, value)) = boolean {
        *local = match &operation.action {
            OptionAction::Enable => Some(true),
            OptionAction::Disable => Some(false),
            OptionAction::Toggle => Some(!value),
            OptionAction::Inherit | OptionAction::Reset => None,
            _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
        };
    } else {
        let number = match &operation.action {
            OptionAction::Assign(value) => {
                Some(
                    value
                        .parse::<i32>()
                        .map_err(|_| ExExecuteError::InvalidOptionValue {
                            option: name.clone(),
                            value: value.clone(),
                        })?,
                )
            }
            OptionAction::Inherit | OptionAction::Reset => None,
            _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
        };
        if number.is_some_and(|n| match key {
            ExOptionName::TabStop => !(1..=1024).contains(&n),
            ExOptionName::ShiftWidth => !(0..=1024).contains(&n),
            _ => !(-1..=1024).contains(&n),
        }) {
            return Err(ExExecuteError::InvalidOptionValue {
                option: name,
                value: number.unwrap().to_string(),
            });
        }
        match key {
            ExOptionName::TabStop => values.local.tabstop = number.map(|v| v as u32),
            ExOptionName::ShiftWidth => values.local.shiftwidth = number.map(|v| v as u32),
            ExOptionName::SoftTabStop => values.local.softtabstop = number,
            _ => unreachable!(),
        }
    }
    if old != *values {
        plan.outcome.option_effects.push(ExOptionEffect {
            scope,
            name: key,
            old_value: ExOptionValue::Indentation(old),
            new_value: ExOptionValue::Indentation(*values),
        });
    }
    Ok(true)
}

fn show_listchars(plan: &mut ExPlan, setting: &super::VisibleWhitespaceSetting) {
    show_option(
        plan,
        ExOptionName::ListChars,
        ExOptionValue::String(setting.listchars().into()),
    );
}

/// Vim's comma-option modifiers match one complete contiguous token sequence.
/// Category parsing happens after modification; repeated category names are
/// legal and are not independently removed or deduplicated here.
fn modify_listchars(current: &str, value: &str, action: &OptionAction) -> String {
    if value.is_empty() {
        return current.to_owned();
    }
    let found = current.match_indices(value).find_map(|(start, _)| {
        let end = start + value.len();
        ((start == 0 || current.as_bytes()[start - 1] == b',')
            && (end == current.len() || current.as_bytes()[end] == b','))
            .then_some(start..end)
    });
    match action {
        OptionAction::Remove(_) => {
            let Some(mut range) = found else {
                return current.to_owned();
            };
            if current.as_bytes().get(range.end) == Some(&b',') {
                range.end += 1;
            } else if range.start > 0 {
                range.start -= 1;
            }
            format!("{}{}", &current[..range.start], &current[range.end..])
        }
        OptionAction::Append(_) | OptionAction::Prepend(_) if found.is_some() => current.to_owned(),
        OptionAction::Append(_) => {
            let separator = if current.is_empty() || current.ends_with(',') {
                ""
            } else {
                ","
            };
            format!("{current}{separator}{value}")
        }
        OptionAction::Prepend(_) => {
            let separator = if current.is_empty() { "" } else { "," };
            format!("{value}{separator}{current}")
        }
        _ => unreachable!("listchars modifier helper accepts only +=, ^=, and -="),
    }
}

fn apply_whitespace_option(
    scope: SetScope,
    operation: &OptionOperation,
    setting: &mut super::VisibleWhitespaceSetting,
    plan: &mut ExPlan,
) -> Result<bool, ExExecuteError> {
    let name = operation.name.to_ascii_lowercase();
    let key = match name.as_str() {
        "list" => ExOptionName::List,
        "listchars" | "lcs" => ExOptionName::ListChars,
        _ => return Ok(false),
    };
    let old = setting.clone();
    if key == ExOptionName::List {
        match &operation.action {
            OptionAction::Query => {
                show_option(plan, key, ExOptionValue::Boolean(setting.enabled()));
                return Ok(true);
            }
            OptionAction::Enable => setting.enabled = Some(true),
            OptionAction::Disable => setting.enabled = Some(false),
            OptionAction::Toggle => setting.enabled = Some(!setting.enabled()),
            OptionAction::Reset | OptionAction::Inherit => setting.enabled = None,
            _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
        }
    } else {
        match &operation.action {
            OptionAction::Query => {
                show_listchars(plan, setting);
                return Ok(true);
            }
            OptionAction::Reset | OptionAction::Inherit => setting.listchars = None,
            OptionAction::Assign(value) => setting.listchars = Some(value.clone()),
            OptionAction::Append(value)
            | OptionAction::Prepend(value)
            | OptionAction::Remove(value) => {
                setting.listchars = Some(modify_listchars(
                    setting.listchars(),
                    value,
                    &operation.action,
                ));
            }
            _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
        }
        crate::layout::ListChars::parse(setting.listchars()).map_err(|_| {
            ExExecuteError::InvalidOptionValue {
                option: name,
                value: setting.listchars().into(),
            }
        })?;
    }
    if old != *setting {
        plan.outcome.option_effects.push(ExOptionEffect {
            scope,
            name: key,
            old_value: ExOptionValue::VisibleWhitespace(old),
            new_value: ExOptionValue::VisibleWhitespace(setting.clone()),
        });
    }
    Ok(true)
}

fn reflow_option_values(value: &crate::document::ReflowOptions) -> Vec<ExOptionDisplay> {
    vec![
        display(
            ExOptionName::FormatOptions,
            ExOptionValue::String(value.flags().into()),
        ),
        display(
            ExOptionName::Comments,
            ExOptionValue::String(value.comments().into()),
        ),
        display(
            ExOptionName::FormatListPat,
            ExOptionValue::String(value.list_pattern().into()),
        ),
        display(
            ExOptionName::ContinueCommentsOnEnter,
            ExOptionValue::Boolean(value.has('r')),
        ),
        display(
            ExOptionName::ContinueCommentsOnOpenLine,
            ExOptionValue::Boolean(value.has('o')),
        ),
    ]
}
fn apply_reflow_option(
    scope: SetScope,
    operation: &OptionOperation,
    values: &mut crate::document::ReflowOptions,
    plan: &mut ExPlan,
) -> Result<bool, ExExecuteError> {
    let name = operation.name.to_ascii_lowercase();
    let key = match name.as_str() {
        "formatoptions" | "fo" => ExOptionName::FormatOptions,
        "comments" | "com" => ExOptionName::Comments,
        "formatlistpat" | "flp" => ExOptionName::FormatListPat,
        "continuecommentsonenter" => ExOptionName::ContinueCommentsOnEnter,
        "continuecommentsonopenline" => ExOptionName::ContinueCommentsOnOpenLine,
        _ => return Ok(false),
    };
    let old = values.clone();
    if matches!(
        key,
        ExOptionName::ContinueCommentsOnEnter | ExOptionName::ContinueCommentsOnOpenLine
    ) {
        let flag = if key == ExOptionName::ContinueCommentsOnEnter {
            'r'
        } else {
            'o'
        };
        let enabled = match operation.action {
            OptionAction::Query => {
                show_option(plan, key, ExOptionValue::Boolean(values.has(flag)));
                return Ok(true);
            }
            OptionAction::Enable => true,
            OptionAction::Disable => false,
            OptionAction::Reset | OptionAction::Inherit => {
                let mut inherited = values.clone();
                inherited.format_options = None;
                inherited.has(flag)
            }
            OptionAction::Toggle => !values.has(flag),
            _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
        };
        values.set_flag(flag, enabled);
    } else {
        let current = match key {
            ExOptionName::FormatOptions => values.flags(),
            ExOptionName::Comments => values.comments(),
            _ => values.list_pattern(),
        }
        .to_owned();
        let new = match &operation.action {
            OptionAction::Query | OptionAction::Enable => {
                show_option(plan, key, ExOptionValue::String(current));
                return Ok(true);
            }
            OptionAction::Reset | OptionAction::Inherit => None,
            OptionAction::Assign(value) => Some(value.clone()),
            OptionAction::Append(value)
            | OptionAction::Prepend(value)
            | OptionAction::Remove(value) => Some(if key == ExOptionName::Comments {
                modify_listchars(&current, value, &operation.action)
            } else {
                match &operation.action {
                    OptionAction::Append(_) => format!("{current}{value}"),
                    OptionAction::Prepend(_) => format!("{value}{current}"),
                    OptionAction::Remove(_) if key == ExOptionName::FormatOptions => {
                        current.chars().filter(|c| !value.contains(*c)).collect()
                    }
                    OptionAction::Remove(_) => current.replacen(value, "", 1),
                    _ => unreachable!(),
                }
            }),
            _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
        };
        match key {
            ExOptionName::FormatOptions => {
                values.format_options = new
                    .map(|v| crate::document::normalize_format_options(&v))
                    .transpose()
                    .map_err(|_| ExExecuteError::InvalidOptionValue {
                        option: name.clone(),
                        value: current.clone(),
                    })?
            }
            ExOptionName::Comments => values.comments = new,
            _ => values.format_list_pattern = new,
        }
        values
            .validate()
            .map_err(|error| ExExecuteError::InvalidOptionValue {
                option: name,
                value: error,
            })?;
    }
    if old != *values {
        plan.outcome.option_effects.push(ExOptionEffect {
            scope,
            name: key,
            old_value: ExOptionValue::Reflow(old),
            new_value: ExOptionValue::Reflow(values.clone()),
        });
    }
    Ok(true)
}

fn apply_option_operation(
    scope: SetScope,
    operation: &OptionOperation,
    values: &mut PendingOptions,
    plan: &mut ExPlan,
) -> Result<(), ExExecuteError> {
    let name = operation.name.to_ascii_lowercase();
    if apply_reflow_option(scope, operation, &mut values.reflow_options, plan)? {
        return Ok(());
    }
    if apply_indentation_option(scope, operation, &mut values.indentation, plan)? {
        return Ok(());
    }
    if apply_whitespace_option(scope, operation, &mut values.visible_whitespace, plan)? {
        return Ok(());
    }
    if matches!(name.as_str(), "keymodel" | "km" | "selectmode" | "slm") {
        let keymodel = matches!(name.as_str(), "keymodel" | "km");
        let key = if keymodel {
            ExOptionName::KeyModel
        } else {
            ExOptionName::SelectMode
        };
        let current = if keymodel {
            &mut values.selection_options.keymodel
        } else {
            &mut values.selection_options.selectmode
        };
        if matches!(operation.action, OptionAction::Query | OptionAction::Enable) {
            show_option(plan, key, ExOptionValue::String(current.clone()));
            return Ok(());
        }
        let defaults = super::SelectionOptions::default();
        let allowed: &[&str] = if keymodel {
            &["startsel", "stopsel"]
        } else {
            &["mouse", "key", "cmd"]
        };
        let old = current.clone();
        let value = match &operation.action {
            OptionAction::Assign(value) => value.clone(),
            OptionAction::Reset => {
                if keymodel {
                    defaults.keymodel
                } else {
                    defaults.selectmode
                }
            }
            OptionAction::Append(value) => [current.as_str(), value.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(","),
            OptionAction::Prepend(value) => [value.as_str(), current.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(","),
            OptionAction::Remove(value) => current
                .split(',')
                .filter(|part| !value.split(',').any(|removed| removed == *part))
                .collect::<Vec<_>>()
                .join(","),
            _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
        };
        let mut parts = Vec::new();
        for part in value.split(',').filter(|_| !value.is_empty()) {
            if !allowed.contains(&part) {
                return Err(ExExecuteError::InvalidOptionValue {
                    option: name,
                    value,
                });
            }
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
        *current = parts.join(",");
        if old != *current {
            plan.outcome.option_effects.push(ExOptionEffect {
                scope,
                name: key,
                old_value: ExOptionValue::String(old),
                new_value: ExOptionValue::String(current.clone()),
            });
        }
        return Ok(());
    }
    let boolean = match name.as_str() {
        "autoselect" => Some((
            ExOptionName::AutoSelect,
            true,
            &mut values.selection_options.autoselect,
        )),
        "shiftselect" => Some((
            ExOptionName::ShiftSelect,
            true,
            &mut values.selection_options.shiftselect,
        )),
        "hlsearch" | "hls" => Some((
            ExOptionName::HlSearch,
            false,
            &mut values.search_options.hlsearch,
        )),
        "incsearch" | "is" => Some((
            ExOptionName::IncSearch,
            true,
            &mut values.search_options.incsearch,
        )),
        "ignorecase" | "ic" => Some((
            ExOptionName::IgnoreCase,
            false,
            &mut values.search_options.ignorecase,
        )),
        "smartcase" | "scs" => Some((
            ExOptionName::SmartCase,
            false,
            &mut values.search_options.smartcase,
        )),
        "wrapscan" | "ws" => Some((
            ExOptionName::WrapScan,
            true,
            &mut values.search_options.wrapscan,
        )),
        "number" | "nu" => Some((ExOptionName::Number, false, &mut values.number)),
        "wrap" => Some((ExOptionName::Wrap, false, &mut values.wrap)),
        _ => None,
    };
    if let Some((key, default, current)) = boolean {
        return apply_boolean_option(scope, key, default, &operation.action, current, plan);
    }
    match name.as_str() {
        "textwidth" | "tw" => {
            // Both `:set` and `:setlocal` forms set a buffer override; the
            // application default is owned by Settings, never by Ex.
            let old = values.text_width.local_override();
            match &operation.action {
                OptionAction::Query => {
                    show_option(
                        plan,
                        ExOptionName::TextWidth,
                        ExOptionValue::Number(values.text_width.effective()),
                    );
                    return Ok(());
                }
                OptionAction::Assign(value) => {
                    values
                        .text_width
                        .set_local(Some(parse_text_width(&name, value)?));
                }
                OptionAction::Inherit | OptionAction::Reset => values.text_width.set_local(None),
                _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
            }
            let new = values.text_width.local_override();
            if new != old {
                plan.outcome.option_effects.push(ExOptionEffect {
                    scope,
                    name: ExOptionName::TextWidth,
                    old_value: ExOptionValue::OptionalNumber(old),
                    new_value: ExOptionValue::OptionalNumber(new),
                });
            }
            Ok(())
        }
        "fileformat" | "ff" => {
            let old = values.file_format;
            match &operation.action {
                OptionAction::Query => show_option(
                    plan,
                    ExOptionName::FileFormat,
                    ExOptionValue::FileFormat(old),
                ),
                OptionAction::Assign(value) => {
                    values.file_format = parse_file_format(&name, value)?
                }
                OptionAction::Reset => values.file_format = FileFormat::Unix,
                _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
            }
            if values.file_format != old {
                plan.outcome.option_effects.push(ExOptionEffect {
                    scope,
                    name: ExOptionName::FileFormat,
                    old_value: ExOptionValue::FileFormat(old),
                    new_value: ExOptionValue::FileFormat(values.file_format),
                });
            }
            Ok(())
        }
        "fileformats" | "ffs" => {
            if scope == SetScope::Local {
                return Err(ExExecuteError::UnsupportedOptionOperation(name));
            }
            let old = values.fileformats.clone();
            match &operation.action {
                OptionAction::Query => show_option(
                    plan,
                    ExOptionName::FileFormats,
                    ExOptionValue::FileFormats(old.clone()),
                ),
                OptionAction::Assign(value) => {
                    values.fileformats = parse_file_formats(&name, value)?
                }
                OptionAction::Append(value) => {
                    for format in parse_file_formats(&name, value)? {
                        if !values.fileformats.contains(&format) {
                            values.fileformats.push(format);
                        }
                    }
                }
                OptionAction::Prepend(value) => {
                    let additions = parse_file_formats(&name, value)?;
                    values
                        .fileformats
                        .retain(|format| !additions.contains(format));
                    let mut next = additions;
                    next.append(&mut values.fileformats);
                    values.fileformats = next;
                }
                OptionAction::Remove(value) => {
                    let removals = parse_file_formats(&name, value)?;
                    values
                        .fileformats
                        .retain(|format| !removals.contains(format));
                }
                OptionAction::Reset => values.fileformats = vec![FileFormat::Unix, FileFormat::Dos],
                _ => return Err(ExExecuteError::UnsupportedOptionOperation(name)),
            }
            if values.fileformats != old {
                plan.outcome.option_effects.push(ExOptionEffect {
                    scope,
                    name: ExOptionName::FileFormats,
                    old_value: ExOptionValue::FileFormats(old),
                    new_value: ExOptionValue::FileFormats(values.fileformats.clone()),
                });
            }
            Ok(())
        }
        _ => super::options::apply_operation(
            scope,
            operation,
            &mut values.vim_options,
            &mut plan.outcome,
        ),
    }
}

fn apply_boolean_option(
    scope: SetScope,
    name: ExOptionName,
    default: bool,
    action: &OptionAction,
    current: &mut bool,
    plan: &mut ExPlan,
) -> Result<(), ExExecuteError> {
    let old = *current;
    match action {
        OptionAction::Enable => *current = true,
        OptionAction::Disable => *current = false,
        OptionAction::Toggle => *current = !*current,
        OptionAction::Reset => *current = default,
        OptionAction::Query => {
            show_option(plan, name, ExOptionValue::Boolean(*current));
            return Ok(());
        }
        _ => {
            return Err(ExExecuteError::UnsupportedOptionOperation(format!(
                "{name:?}"
            )))
        }
    }
    if *current != old || (name == ExOptionName::HlSearch && *current) {
        plan.outcome.option_effects.push(ExOptionEffect {
            scope,
            name,
            old_value: ExOptionValue::Boolean(old),
            new_value: ExOptionValue::Boolean(*current),
        });
    }
    Ok(())
}

fn show_option(plan: &mut ExPlan, name: ExOptionName, value: ExOptionValue) {
    plan.outcome
        .frontend_requests
        .push(ExFrontendRequest::Info(ExInfoRequest::Options(vec![
            display(name, value),
        ])));
}

/// A positive unsigned 32-bit integer. Zero, signs, fractions, malformed
/// text, and overflow are rejected without changing the prior value.
fn parse_text_width(option: &str, value: &str) -> Result<u32, ExExecuteError> {
    let invalid = || ExExecuteError::InvalidOptionValue {
        option: option.to_owned(),
        value: value.to_owned(),
    };
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    match value.parse::<u32>() {
        Ok(width) if width > 0 => Ok(width),
        _ => Err(invalid()),
    }
}

fn parse_file_format(option: &str, value: &str) -> Result<FileFormat, ExExecuteError> {
    match value.to_ascii_lowercase().as_str() {
        "unix" => Ok(FileFormat::Unix),
        "dos" => Ok(FileFormat::Dos),
        "mac" => Ok(FileFormat::Mac),
        _ => Err(ExExecuteError::InvalidOptionValue {
            option: option.to_owned(),
            value: value.to_owned(),
        }),
    }
}

fn parse_file_formats(option: &str, value: &str) -> Result<Vec<FileFormat>, ExExecuteError> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let mut formats = Vec::new();
    for item in value.split(',') {
        let format = parse_file_format(option, item)?;
        if formats.contains(&format) {
            return Err(ExExecuteError::InvalidOptionValue {
                option: option.to_owned(),
                value: value.to_owned(),
            });
        }
        formats.push(format);
    }
    Ok(formats)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::command::ex::parse_ex;
    use crate::document::{Encoding, Format, MappingOutcome, TextRange};

    #[derive(Default)]
    struct TestRegisters(BTreeMap<char, ExRegisterValue>);

    impl ExRegisterReader for TestRegisters {
        fn read(&self, requested: Option<char>) -> Option<ExRegisterValue> {
            self.0.get(&requested.unwrap_or('"')).cloned()
        }
    }

    fn context(current_line: usize) -> ExExecutionContext {
        ExExecutionContext {
            current_line,
            ..ExExecutionContext::default()
        }
    }

    fn execute(
        document: &mut Document,
        state: &mut ExExecutionState,
        current_line: usize,
        command: &str,
    ) -> Result<ExOutcome, ExExecuteError> {
        execute_ex(
            document,
            state,
            &context(current_line),
            &parse_ex(command).unwrap(),
            &(),
        )
    }

    #[test]
    fn address_ranges_are_one_based_and_semicolon_rebinds_dot() {
        let document = Document::new("a\nb\nc\nd");
        let plan = prepare_ex(
            &document,
            &ExExecutionState::default(),
            &context(3),
            &parse_ex(":1;.+2p").unwrap(),
            &(),
        )
        .unwrap();
        assert!(matches!(&plan.outcome.frontend_requests[0],
            ExFrontendRequest::Info(ExInfoRequest::PrintLines { range, .. })
                if range.start.index == 0 && range.end.index == 2));
        assert!(matches!(
            prepare_ex(
                &document,
                &ExExecutionState::default(),
                &context(0),
                &parse_ex(":0p").unwrap(),
                &()
            ),
            Err(ExExecuteError::AddressOutOfBounds { .. })
        ));
    }

    #[test]
    fn counted_line_commands_start_at_the_last_addressed_line() {
        let mut deleted = Document::new("one\ntwo\nthree\nfour\nfive\nsix");
        execute(
            &mut deleted,
            &mut ExExecutionState::default(),
            5,
            ":1+1,2+1delete 2",
        )
        .unwrap();
        assert_eq!(deleted.owned_text(), "one\ntwo\nfive\nsix");

        let mut yanked = Document::new("one\ntwo\nthree\nfour\nfive\nsix");
        let yank = execute(
            &mut yanked,
            &mut ExExecutionState::default(),
            5,
            ":2;.+1yank a 2",
        )
        .unwrap();
        assert_eq!(yanked.owned_text(), "one\ntwo\nthree\nfour\nfive\nsix");
        assert_eq!(yank.register_effects[0].requested, Some('a'));
        assert_eq!(yank.register_effects[0].value.text, "three\nfour\n");

        let mut substituted = Document::new("x\nx\nx\nx\nx\nx");
        execute(
            &mut substituted,
            &mut ExExecutionState::default(),
            5,
            ":1+1,2+1substitute/x/y/g 2",
        )
        .unwrap();
        assert_eq!(substituted.owned_text(), "x\nx\ny\ny\nx\nx");

        let mut joined = Document::new("one\ntwo\nthree\nfour");
        execute(
            &mut joined,
            &mut ExExecutionState::default(),
            3,
            ":1;.+1join 2",
        )
        .unwrap();
        assert_eq!(joined.owned_text(), "one\ntwo three\nfour");
    }

    #[test]
    fn finite_counted_line_commands_clamp_their_endpoint_to_eof() {
        let mut deleted = Document::new("one\ntwo\nthree\nfour\nfive");
        execute(
            &mut deleted,
            &mut ExExecutionState::default(),
            0,
            ":4delete 3",
        )
        .unwrap();
        assert_eq!(deleted.owned_text(), "one\ntwo\nthree");

        let mut yanked = Document::new("one\ntwo\nthree\nfour\nfive");
        let yank = execute(
            &mut yanked,
            &mut ExExecutionState::default(),
            0,
            ":2,4yank a 3",
        )
        .unwrap();
        assert_eq!(yank.register_effects[0].requested, Some('a'));
        assert_eq!(yank.register_effects[0].value.text, "four\nfive\n");

        let mut substituted = Document::from_bytes(
            b"**x**\n\n__x__\n\n*x*\n\n_x_\n\n_x_".to_vec(),
            Encoding::Latin1,
            Format::Markdown,
        )
        .unwrap();
        execute(
            &mut substituted,
            &mut ExExecutionState::default(),
            0,
            ":7substitute/x/y/g 30",
        )
        .unwrap();
        assert_eq!(
            substituted.source_bytes(),
            b"**x**\n\n__x__\n\n*x*\n\n_y_\n\n_y_"
        );

        let mut joined = Document::new("one\ntwo\nthree\nfour\nfive");
        execute(&mut joined, &mut ExExecutionState::default(), 0, ":4join 3").unwrap();
        assert_eq!(joined.owned_text(), "one\ntwo\nthree\nfour five");
    }

    #[test]
    fn counted_range_endpoint_arithmetic_is_checked() {
        let mut document = Document::new("one\ntwo\nthree\nfour");
        let result = execute(
            &mut document,
            &mut ExExecutionState::default(),
            0,
            ":2,3delete 18446744073709551615",
        );
        assert!(matches!(result, Err(ExExecuteError::AddressOverflow)));
        assert_eq!(document.owned_text(), "one\ntwo\nthree\nfour");
    }

    #[test]
    fn deleting_the_unterminated_last_line_removes_the_preceding_break() {
        let mut document = Document::new("one\ntwo");
        execute(
            &mut document,
            &mut ExExecutionState::default(),
            1,
            ":delete",
        )
        .unwrap();
        assert_eq!(document.owned_text(), "one");
    }

    #[test]
    fn put_before_and_after_are_single_undoable_edits() {
        let mut registers = TestRegisters::default();
        registers
            .0
            .insert('"', ExRegisterValue::linewise("middle\n"));
        let mut state = ExExecutionState::default();
        let mut document = Document::new("first\nlast");
        let command = parse_ex(":1put").unwrap();
        execute_ex(&mut document, &mut state, &context(0), &command, &registers).unwrap();
        assert_eq!(document.owned_text(), "first\nmiddle\nlast");
        assert!(document.undo());
        assert_eq!(document.owned_text(), "first\nlast");

        let command = parse_ex(":1put!").unwrap();
        execute_ex(&mut document, &mut state, &context(0), &command, &registers).unwrap();
        assert_eq!(document.owned_text(), "middle\nfirst\nlast");
    }

    #[test]
    fn multiline_put_targets_the_last_inserted_lines_first_nonblank() {
        let mut registers = TestRegisters::default();
        registers
            .0
            .insert('"', ExRegisterValue::linewise("  alpha\n   beta\n"));
        let mut document = Document::from_bytes_with_file_format(
            b"start\rend".to_vec(),
            Encoding::Latin1,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap();
        let outcome = execute_ex(
            &mut document,
            &mut ExExecutionState::default(),
            &context(0),
            &parse_ex(":1put").unwrap(),
            &registers,
        )
        .unwrap();

        assert_eq!(document.owned_text(), "start\n  alpha\n   beta\nend");
        assert_eq!(document.source_bytes(), b"start\r  alpha\r   beta\rend");
        assert_eq!(
            outcome.navigation,
            Some(ExNavigation::PhysicalSourceOffset(
                document.owned_text().find("beta").unwrap()
            ))
        );
    }

    #[test]
    fn put_bang_uses_the_last_range_address_and_zero_is_put_specific() {
        let mut registers = TestRegisters::default();
        registers
            .0
            .insert('"', ExRegisterValue::linewise("inserted\n"));

        for command in [":1+1,2+1put!", ":1;.+2put!"] {
            let mut document = Document::new("one\ntwo\nthree\nfour");
            execute_ex(
                &mut document,
                &mut ExExecutionState::default(),
                &context(3),
                &parse_ex(command).unwrap(),
                &registers,
            )
            .unwrap();
            assert_eq!(
                document.owned_text(),
                "one\ntwo\ninserted\nthree\nfour",
                "{command}"
            );
        }

        let mut at_start = Document::new("one\ntwo");
        execute_ex(
            &mut at_start,
            &mut ExExecutionState::default(),
            &context(1),
            &parse_ex(":0put").unwrap(),
            &registers,
        )
        .unwrap();
        assert_eq!(at_start.owned_text(), "inserted\none\ntwo");

        let mut ordinary_range = Document::new("one\ntwo");
        let error = execute(
            &mut ordinary_range,
            &mut ExExecutionState::default(),
            1,
            ":0delete",
        )
        .unwrap_err();
        assert!(matches!(
            error,
            ExExecuteError::AddressOutOfBounds {
                zero_allowed: false,
                ..
            }
        ));
        assert_eq!(ordinary_range.owned_text(), "one\ntwo");
    }

    #[test]
    fn join_and_join_bang_have_distinct_whitespace_rules() {
        let mut normal = Document::new("one\n   two\nthree");
        execute(&mut normal, &mut ExExecutionState::default(), 0, ":1,2join").unwrap();
        assert_eq!(normal.owned_text(), "one two\nthree");

        let mut bang = Document::new("one\n   two");
        execute(&mut bang, &mut ExExecutionState::default(), 0, ":1,2join!").unwrap();
        assert_eq!(bang.owned_text(), "one   two");
    }

    #[test]
    fn single_address_join_uses_the_implicit_following_line_and_first_nonblank_cursor() {
        let mut document = Document::new("one\ntwo\n  three\n   four\nfive");
        let outcome =
            execute(&mut document, &mut ExExecutionState::default(), 0, ":3join").unwrap();
        assert_eq!(document.owned_text(), "one\ntwo\n  three four\nfive");
        assert_eq!(
            outcome.navigation,
            Some(ExNavigation::PhysicalSourceOffset(
                document.owned_text().find("three").unwrap()
            ))
        );

        let mut explicit_single_line = Document::new("one\ntwo\nthree\nfour");
        let outcome = execute(
            &mut explicit_single_line,
            &mut ExExecutionState::default(),
            0,
            ":3,3join",
        )
        .unwrap();
        assert_eq!(explicit_single_line.owned_text(), "one\ntwo\nthree\nfour");
        assert!(!outcome.document_changed);
    }

    #[test]
    fn delete_targets_the_first_nonblank_of_the_surviving_line() {
        let mut middle = Document::new("  one\n  two\n   three");
        let outcome =
            execute(&mut middle, &mut ExExecutionState::default(), 0, ":2delete").unwrap();
        assert_eq!(middle.owned_text(), "  one\n   three");
        assert_eq!(
            outcome.navigation,
            Some(ExNavigation::PhysicalSourceOffset(
                middle.owned_text().find("three").unwrap()
            ))
        );

        let mut last = Document::new("  one\n  two\n   three");
        let outcome = execute(&mut last, &mut ExExecutionState::default(), 0, ":$delete").unwrap();
        assert_eq!(last.owned_text(), "  one\n  two");
        assert_eq!(
            outcome.navigation,
            Some(ExNavigation::TextOffset(last.owned_text().find("two").unwrap()))
        );
    }

    #[test]
    fn formatted_line_commands_locate_the_cursor_without_copying_unrelated_rows() {
        use crate::document::measure_document_work;

        // Literal LF is part of the third line. The space plus combining
        // mark on that line is a nonblank grapheme.
        let document = Document::from_bytes_with_file_format(
            "α\rb\r\t \u{301}\nc\rδ".as_bytes().to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap();
        let (_, work) = measure_document_work(|| {
            for (operation, gap, prefix) in [
                (HardLineTransfer::Copy, 0, ""),
                (HardLineTransfer::Copy, 2, "α\nb\n"),
                (HardLineTransfer::Move, 0, ""),
                (HardLineTransfer::Move, 1, "α\n"),
                (HardLineTransfer::Move, 3, "α\n"),
                (HardLineTransfer::Move, 4, "α\nδ\n"),
            ] {
                assert_eq!(
                    transfer_cursor_offset(&document, operation, 1..3, gap).unwrap(),
                    prefix.len() + "b\n\t".len(),
                    "{operation:?} to {gap}"
                );
            }
            let register = ExRegisterValue::linewise("one\n  two\n");
            let (_, at) = plan_put(&document, 1, &register).unwrap();
            assert_eq!(at, "α\none\n  ".len());
        });
        assert_eq!(work.formatted_compatibility_materialized_bytes, 0);
    }

    #[test]
    fn copy_and_move_are_atomic_for_plain_text() {
        let mut state = ExExecutionState::default();
        let mut copied = Document::new("a\nb\nc");
        execute(&mut copied, &mut state, 0, ":2copy 3").unwrap();
        assert_eq!(copied.owned_text(), "a\nb\nc\nb");
        assert!(copied.undo());
        assert_eq!(copied.owned_text(), "a\nb\nc");

        let mut moved = Document::new("a\nb\nc\nd");
        execute(&mut moved, &mut state, 0, ":2,3move 0").unwrap();
        assert_eq!(moved.owned_text(), "b\nc\na\nd");
        assert!(moved.undo());
        assert_eq!(moved.owned_text(), "a\nb\nc\nd");
    }

    #[test]
    fn ex_ranges_use_semantic_hard_breaks_not_literal_lf() {
        let mut document = Document::from_bytes_with_file_format(
            b"a\rb\nc".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap();
        assert_eq!(document.owned_text(), "a\nb\nc");
        assert_eq!(document.line_count(), 2);
        assert_eq!(
            hard_line_text_range(&document, HardLineRange { start: 1, end: 1 }).unwrap(),
            2..5
        );

        let yank = execute(&mut document, &mut ExExecutionState::default(), 1, ":yank").unwrap();
        assert_eq!(yank.register_effects[0].value.text, "b\nc\n");
        assert_eq!(
            yank.register_effects[0].value.hard_break_offsets(),
            &[3],
            "the literal LF stays unmarked and the linewise terminator is semantic"
        );

        execute(
            &mut document,
            &mut ExExecutionState::default(),
            1,
            ":substitute/c/C/",
        )
        .unwrap();
        assert_eq!(document.owned_text(), "a\nb\nC");
        assert_eq!(document.line_count(), 2);
        assert_eq!(document.source_bytes(), b"a\rb\nC");

        execute(
            &mut document,
            &mut ExExecutionState::default(),
            0,
            ":1,2join!",
        )
        .unwrap();
        assert_eq!(document.owned_text(), "ab\nC");
        assert_eq!(document.line_count(), 1);
        assert_eq!(document.source_bytes(), b"ab\nC");
    }

    #[test]
    fn copy_and_move_preserve_literal_lf_with_mac_line_endings() {
        let new_document = || {
            Document::from_bytes_with_file_format(
                b"a\rb\nc".to_vec(),
                Encoding::Utf8,
                Format::PlainText,
                FileFormat::Mac,
            )
            .unwrap()
        };

        let mut copied = new_document();
        execute(&mut copied, &mut ExExecutionState::default(), 1, ":2copy 1").unwrap();
        assert_eq!(copied.owned_text(), "a\nb\nc\nb\nc");
        assert_eq!(copied.line_count(), 3);
        assert_eq!(copied.source_bytes(), b"a\rb\nc\rb\nc");
        assert!(copied.undo());
        assert_eq!(copied.source_bytes(), b"a\rb\nc");

        let mut moved = new_document();
        execute(&mut moved, &mut ExExecutionState::default(), 1, ":2move 0").unwrap();
        assert_eq!(moved.owned_text(), "b\nc\na");
        assert_eq!(moved.line_count(), 2);
        assert_eq!(moved.source_bytes(), b"b\nc\ra");
        assert!(moved.undo());
        assert_eq!(moved.source_bytes(), b"a\rb\nc");
    }

    #[test]
    fn put_spells_semantic_breaks_with_the_document_file_format() {
        let mut registers = TestRegisters::default();
        registers
            .0
            .insert('"', ExRegisterValue::linewise("middle\n"));
        let mut document = Document::from_bytes_with_file_format(
            b"first\rlast".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap();
        execute_ex(
            &mut document,
            &mut ExExecutionState::default(),
            &context(0),
            &parse_ex(":1put").unwrap(),
            &registers,
        )
        .unwrap();
        assert_eq!(document.owned_text(), "first\nmiddle\nlast");
        assert_eq!(document.line_count(), 3);
        assert_eq!(document.source_bytes(), b"first\rmiddle\rlast");
    }

    #[test]
    fn put_splits_only_marked_register_breaks_and_preserves_literal_lf() {
        let mut registers = TestRegisters::default();
        registers.0.insert(
            '"',
            ExRegisterValue::try_new(
                "left\nliteral\nright\n",
                ExRegisterKind::Linewise,
                vec![12, 18],
            )
            .unwrap(),
        );
        let mut document = Document::from_bytes_with_file_format(
            b"first\rlast".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap();
        execute_ex(
            &mut document,
            &mut ExExecutionState::default(),
            &context(0),
            &parse_ex(":1put").unwrap(),
            &registers,
        )
        .unwrap();
        assert_eq!(document.owned_text(), "first\nleft\nliteral\nright\nlast");
        assert_eq!(document.line_count(), 4);
        assert_eq!(
            document.source_bytes(),
            b"first\rleft\nliteral\rright\rlast"
        );
        assert!(document.undo());
        assert_eq!(document.source_bytes(), b"first\rlast");
    }

    #[test]
    fn markdown_copy_and_move_preserve_source_syntax_and_target_the_last_line() {
        let source = b"# H\n##   **one**\n### _two_\n# tail";
        let mut copied = Document::from_bytes(
            source.to_vec(),
            crate::document::Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        let copied_outcome = execute(
            &mut copied,
            &mut ExExecutionState::default(),
            0,
            ":1,2copy 4",
        )
        .unwrap();
        assert_eq!(
            copied.source_bytes(),
            b"# H\n##   **one**\n### _two_\n# tail\n# H\n##   **one**"
        );
        assert_eq!(copied.owned_text(), "H\none\ntwo\ntail\nH\none");
        assert_eq!(
            copied_outcome.navigation,
            Some(ExNavigation::PhysicalSourceOffset(
                copied.physical_line_ranges(5).unwrap().1.start
            ))
        );
        assert_eq!(
            copied_outcome
                .model_transaction()
                .unwrap()
                .summary()
                .source_patches()
                .len(),
            1
        );
        assert!(copied.undo());
        assert_eq!(copied.source_bytes(), source);

        let mut moved = Document::from_bytes(
            source.to_vec(),
            crate::document::Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        let moved_outcome = execute(
            &mut moved,
            &mut ExExecutionState::default(),
            0,
            ":1,2move 4",
        )
        .unwrap();
        assert_eq!(
            moved.source_bytes(),
            b"### _two_\n# tail\n# H\n##   **one**"
        );
        assert_eq!(moved.owned_text(), "two\ntail\nH\none");
        assert_eq!(
            moved_outcome.navigation,
            Some(ExNavigation::PhysicalSourceOffset(
                moved.physical_line_ranges(3).unwrap().1.start
            ))
        );
        assert_eq!(
            moved_outcome
                .model_transaction()
                .unwrap()
                .summary()
                .source_patches()
                .len(),
            2
        );
        assert!(moved.undo());
        assert_eq!(moved.source_bytes(), source);
    }

    #[test]
    fn move_at_either_source_boundary_is_a_history_free_no_op() {
        for command in [":1,2move 0", ":1,2move 2"] {
            let mut document = Document::new("a\n  b\nc");
            let revision = document.revision();
            let history = document.history_status();
            let outcome =
                execute(&mut document, &mut ExExecutionState::default(), 0, command).unwrap();
            assert_eq!(document.owned_text(), "a\n  b\nc", "{command}");
            assert_eq!(document.revision(), revision, "{command}");
            assert_eq!(document.history_status(), history, "{command}");
            assert_eq!(
                outcome.navigation,
                Some(ExNavigation::PhysicalSourceOffset("a\n  ".len())),
                "{command}"
            );
            assert!(!outcome.document_changed, "{command}");
        }
    }

    #[test]
    fn substitute_uses_unicode_regexes_ranges_and_is_one_undo_step() {
        let mut document = Document::new("Café 12\nCAFÉ 34\ncafé 56");
        let mut state = ExExecutionState::default();
        let outcome = execute(&mut document, &mut state, 0, ":%s/café ([0-9]+)/&-\\1/gi").unwrap();
        assert_eq!(outcome.substitutions, 3);
        assert_eq!(document.owned_text(), "Café 12-12\nCAFÉ 34-34\ncafé 56-56");
        assert!(document.undo());
        assert_eq!(document.owned_text(), "Café 12\nCAFÉ 34\ncafé 56");
    }

    #[test]
    fn substitute_exposes_exact_discontiguous_model_map() {
        let mut document = Document::new("a\nmiddle\na");
        let middle = TextRange::new(
            document.text_point(2).unwrap(),
            document.text_point(8).unwrap(),
        )
        .unwrap();
        let outcome = execute(
            &mut document,
            &mut ExExecutionState::default(),
            0,
            ":%s/a/alpha/g",
        )
        .unwrap();

        assert_eq!(document.owned_text(), "alpha\nmiddle\nalpha");
        let transaction = outcome
            .model_transaction()
            .expect("a source-changing substitute publishes a model transaction");
        assert_eq!(transaction.summary().formatted_splices().len(), 2);
        assert_eq!(
            transaction.summary().formatted_splices()[0].old_range(),
            0..1
        );
        assert_eq!(
            transaction.summary().formatted_splices()[1].old_range(),
            9..10
        );
        let MappingOutcome::Moved(mapped_middle) = transaction
            .text_position_map()
            .map_text_range(middle)
            .unwrap()
        else {
            panic!("unchanged content between substitutions must retain its identity");
        };
        assert_eq!(mapped_middle.segments().len(), 1);
        assert_eq!(mapped_middle.segments()[0].start().offset(), 6);
        assert_eq!(mapped_middle.segments()[0].end().offset(), 12);
    }

    #[test]
    fn substitute_repeat_and_suppressed_no_match_are_stateful_but_undo_is_not() {
        let mut document = Document::new("cat\ncat");
        let mut state = ExExecutionState::default();
        execute(&mut document, &mut state, 0, ":s/cat/dog/").unwrap();
        assert!(state.has_previous_substitute());
        execute(&mut document, &mut state, 1, ":&").unwrap();
        assert_eq!(document.owned_text(), "dog\ndog");
        execute(&mut document, &mut state, 0, ":s/missing/x/e").unwrap();
        assert!(document.undo());
        assert_eq!(document.owned_text(), "dog\ncat");
        assert_eq!(state.previous_substitute_pattern(), Some("missing"));
    }

    #[test]
    fn confirm_substitute_returns_a_policy_request_without_mutation() {
        let document = Document::new("one one");
        let error = prepare_ex(
            &document,
            &ExExecutionState::default(),
            &context(0),
            &parse_ex(":s/one/two/gc").unwrap(),
            &(),
        )
        .unwrap_err();
        match error {
            ExExecuteError::NeedsPolicy(ExPolicyRequest::ConfirmSubstitution(preview)) => {
                assert_eq!(preview.matches, 2);
                assert_eq!(preview.edits.len(), 2);
                assert_eq!(preview.fragment_edits.len(), 2);
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(document.owned_text(), "one one");
    }

    #[test]
    fn incompatible_vim_regex_atoms_are_not_silently_reinterpreted() {
        let document = Document::new("word");
        let error = prepare_ex(
            &document,
            &ExExecutionState::default(),
            &context(0),
            &parse_ex(r#":s/\(word\)/x/"#).unwrap(),
            &(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            ExExecuteError::UnsupportedRegexAtom(r#"\("#.to_owned())
        );

        let error = prepare_ex(
            &document,
            &ExExecutionState::default(),
            &context(0),
            &parse_ex(r#":s/word/\U&/"#).unwrap(),
            &(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            ExExecuteError::UnsupportedReplacementAtom(r#"\U"#.to_owned())
        );
    }

    #[test]
    fn unrepresentable_substitution_is_atomic_for_latin1() {
        let mut document = Document::from_bytes(
            vec![b'c', b'a', b'f', 0xe9],
            crate::document::Encoding::Latin1,
            Format::PlainText,
        )
        .unwrap();
        let revision = document.revision();
        let mut state = ExExecutionState::default();
        let error = execute(&mut document, &mut state, 0, ":s/café/😀/").unwrap_err();
        assert!(matches!(
            error,
            ExExecuteError::Document(DocumentError::UnrepresentableCharacter { .. })
        ));
        assert_eq!(document.owned_text(), "café");
        assert_eq!(document.revision(), revision);
        assert!(!state.has_previous_substitute());
    }

    #[test]
    fn stale_plan_is_rejected_before_any_effect() {
        let mut document = Document::new("one\ntwo");
        let command = parse_ex(":delete").unwrap();
        let plan = prepare_ex(
            &document,
            &ExExecutionState::default(),
            &context(0),
            &command,
            &(),
        )
        .unwrap();
        document.insert(0, "x").unwrap();
        let before = document.owned_text();
        assert!(matches!(
            commit_ex(&mut document, &mut ExExecutionState::default(), plan),
            Err(ExExecuteError::StalePlan { .. })
        ));
        assert_eq!(document.owned_text(), before);
    }

    #[test]
    fn stale_substitute_plan_does_not_publish_ex_state() {
        let mut document = Document::new("cat\nmiddle\ncat");
        let mut state = ExExecutionState::default();
        let plan = prepare_ex(
            &document,
            &state,
            &context(0),
            &parse_ex(":%s/cat/dog/g").unwrap(),
            &(),
        )
        .unwrap();
        assert!(!state.has_previous_substitute());

        document.insert(0, "live ").unwrap();
        let source_after_live_edit = document.source_bytes();
        assert!(matches!(
            commit_ex(&mut document, &mut state, plan),
            Err(ExExecuteError::StalePlan { .. })
        ));
        assert_eq!(document.source_bytes(), source_after_live_edit);
        assert!(!state.has_previous_substitute());
    }

    #[test]
    fn undo_redo_and_line_navigation_execute_in_core() {
        let mut document = Document::new("a\nb");
        document.insert(1, "x").unwrap();
        let mut state = ExExecutionState::default();
        execute(&mut document, &mut state, 0, ":undo").unwrap();
        assert_eq!(document.owned_text(), "a\nb");
        execute(&mut document, &mut state, 0, ":redo").unwrap();
        assert_eq!(document.owned_text(), "ax\nb");
        let outcome = execute(&mut document, &mut state, 0, ":2").unwrap();
        assert_eq!(
            outcome.navigation,
            Some(ExNavigation::PhysicalSourceOffset(3))
        );
    }

    #[test]
    fn undo_selects_an_exact_change_number_without_replaying_edits() {
        let mut document = Document::new("a");
        document.insert(1, "b").unwrap();
        let first = document.history_status().current.change;
        document.insert(2, "c").unwrap();
        document.insert(3, "d").unwrap();

        let outcome = execute(
            &mut document,
            &mut ExExecutionState::default(),
            0,
            &format!(":undo {}", first.as_u64()),
        )
        .unwrap();
        assert_eq!(document.owned_text(), "ab");
        assert_eq!(document.history_status().current.change, first);
        assert_eq!(outcome.navigation, Some(ExNavigation::HistoryRestoration));

        let revision = document.revision();
        let history = document.history_status();
        assert!(matches!(
            execute(
                &mut document,
                &mut ExExecutionState::default(),
                0,
                ":undo 999999",
            ),
            Err(ExExecuteError::Model(ModelTransactionError::History(
                crate::document::HistoryError::ChangeNotFound(_)
            )))
        ));
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_status(), history);
    }

    #[test]
    fn removed_word_boundary_options_are_not_configurable_or_listed() {
        let document = Document::new("one two");
        let state = ExExecutionState::default();
        // Viem always wraps at word boundaries: `linebreak` is Vim's option
        // with a fixed value, accepted without a core effect, and turning it
        // off reports that it cannot change.
        for (option, notice) in [
            ("linebreak", false),
            ("lbr", false),
            ("nolinebreak", true),
            ("nolbr", true),
        ] {
            let plan = prepare_ex(
                &document,
                &state,
                &context(0),
                &parse_ex(&format!(":set {option}")).unwrap(),
                &(),
            )
            .unwrap();
            assert!(plan.outcome.option_effects.is_empty());
            assert_eq!(
                !plan.outcome.frontend_requests.is_empty(),
                notice,
                "{option}"
            );
        }
        assert!(matches!(
            prepare_ex(
                &document,
                &state,
                &context(0),
                &parse_ex(":set wordbreak").unwrap(),
                &()
            ),
            Err(ExExecuteError::UnsupportedOption(_))
        ));
        let plan = prepare_ex(
            &document,
            &state,
            &context(0),
            &parse_ex(":set all").unwrap(),
            &(),
        )
        .unwrap();
        let ExFrontendRequest::Info(ExInfoRequest::Options(options)) =
            &plan.outcome.frontend_requests[0]
        else {
            panic!("expected options")
        };
        for name in [
            ExOptionName::FormatOptions,
            ExOptionName::Comments,
            ExOptionName::FormatListPat,
        ] {
            assert!(options.iter().any(|option| option.name == name));
        }
        assert!(options
            .iter()
            .any(|option| option.name == ExOptionName::Number
                && option.value == ExOptionValue::Boolean(false)));
        assert!(options
            .iter()
            .any(|option| option.name == ExOptionName::AutoSelect
                && option.value == ExOptionValue::Boolean(true)));
        assert!(options
            .iter()
            .any(|option| option.name == ExOptionName::TextWidth));
    }

    #[test]
    fn set_stages_view_options_and_commits_fileformat() {
        let mut document = Document::new("a\nb");
        let mut state = ExExecutionState::default();
        let command = parse_ex(":set wrap ff=dos").unwrap();
        let plan = prepare_ex(&document, &state, &context(0), &command, &()).unwrap();
        assert_eq!(document.file_format(), FileFormat::Unix);
        assert_eq!(plan.outcome.option_effects.len(), 2);
        let outcome = commit_ex(&mut document, &mut state, plan).unwrap();
        assert!(outcome.document_changed);
        assert_eq!(document.file_format(), FileFormat::Dos);
        assert_eq!(document.source_bytes(), b"a\r\nb");
    }

    #[test]
    fn cquit_stages_a_host_exit_without_editing_or_writing() {
        for (command, code) in [(":cq", 1), (":7cquit", 7), (":0cq", 0)] {
            let mut document = Document::new("unsaved text");
            let mut state = ExExecutionState::default();
            let revision = document.revision();
            let plan = prepare_ex(
                &document,
                &state,
                &context(0),
                &parse_ex(command).unwrap(),
                &(),
            )
            .unwrap();
            let outcome = commit_ex(&mut document, &mut state, plan).unwrap();
            assert_eq!(
                outcome.frontend_requests,
                vec![ExFrontendRequest::File(ExFileRequest::Cquit {
                    exit_code: code
                })]
            );
            assert!(!outcome.document_changed);
            assert_eq!(document.revision(), revision);
            assert_eq!(document.owned_text(), "unsaved text");
        }
    }

    #[test]
    fn file_info_and_internal_normal_continuations_are_typed() {
        let document = Document::new("a\nb");
        let state = ExExecutionState::default();
        let write = prepare_ex(
            &document,
            &state,
            &context(0),
            &parse_ex(":1,2write! copy.txt").unwrap(),
            &(),
        )
        .unwrap();
        assert!(matches!(
            &write.outcome.frontend_requests[0],
            ExFrontendRequest::File(ExFileRequest::Write {
                force: true,
                range: Some(ResolvedExRange {
                    start: ResolvedExLine { index: 0, .. },
                    end: ResolvedExLine { index: 1, .. },
                    ..
                }),
                ..
            })
        ));

        let normal = prepare_ex(
            &document,
            &state,
            &context(0),
            &parse_ex(":%normal! A!").unwrap(),
            &(),
        )
        .unwrap();
        assert!(matches!(&normal.outcome.frontend_requests[0],
            ExFrontendRequest::Normal(ExNormalRequest { range, commands, literal: true, .. })
                if range.start.index == 0 && range.end.index == 1 && commands == "A!"));

        let goto = prepare_ex(
            &document,
            &state,
            &context(0),
            &parse_ex(":goto 2").unwrap(),
            &(),
        )
        .unwrap();
        assert_eq!(goto.outcome.navigation, Some(ExNavigation::TextOffset(1)));
    }

    #[test]
    fn argument_navigation_is_a_host_effect_without_edits_or_history_changes() {
        use crate::command::argument_list::ExArgumentTarget;
        let mut document = Document::new("one line");
        document.replace(0..3, "changed").unwrap();
        let mut state = ExExecutionState::default();
        let before = document.history_status().current;
        for (command, target, write_first, force) in [
            (":3n", ExArgumentTarget::Next(3), false, false),
            (":2N!", ExArgumentTarget::Previous(2), false, true),
            (":wn!", ExArgumentTarget::Next(1), true, true),
        ] {
            let outcome = execute(&mut document, &mut state, 0, command).unwrap();
            assert!(!outcome.document_changed);
            assert!(outcome.register_effects.is_empty());
            assert_eq!(document.history_status().current, before);
            assert_eq!(
                outcome.frontend_requests,
                [ExFrontendRequest::File(ExFileRequest::NavigateArgument {
                    target,
                    force,
                    write_first,
                    path: None,
                    line: None,
                })]
            );
        }
    }

    #[test]
    fn write_next_obeys_read_only_policy_before_emitting_host_work() {
        let mut document = Document::new("body");
        document.set_read_only(true);
        let state = ExExecutionState::default();
        for command in [":wn", ":wN", ":2wprevious copy"] {
            assert!(matches!(
                prepare_ex(
                    &document,
                    &state,
                    &context(0),
                    &parse_ex(command).unwrap(),
                    &()
                ),
                Err(ExExecuteError::ReadOnly)
            ));
        }
        for command in [":next", ":wn!", ":wprevious!"] {
            assert!(prepare_ex(
                &document,
                &state,
                &context(0),
                &parse_ex(command).unwrap(),
                &()
            )
            .is_ok());
        }
    }

    #[test]
    fn goto_uses_one_based_source_bytes_ranges_and_vim_eof_policy() {
        let document = Document::new("abcdef");
        let state = ExExecutionState::default();
        let revision = document.revision();
        let source = document.source_bytes();
        let cases = [
            (":goto", 0),
            (":goto 1", 0),
            (":goto 2", 1),
            (":5goto", 4),
            (":1,5goto", 4),
            (":1,5goto 3", 2),
            (":999goto", 6),
            (":goto 0", 6),
            (":goto 999999999999", 6),
        ];
        for (input, expected) in cases {
            let plan = prepare_ex(
                &document,
                &state,
                &context(0),
                &parse_ex(input).unwrap(),
                &(),
            )
            .unwrap();
            assert_eq!(
                plan.outcome.navigation,
                Some(ExNavigation::TextOffset(expected)),
                "{input}"
            );
        }
        assert_eq!(document.revision(), revision);
        assert_eq!(document.source_bytes(), source);
    }

    #[test]
    fn goto_maps_encoded_and_hidden_source_without_guessing_interiors() {
        let state = ExExecutionState::default();
        let latin1 = Document::from_bytes(
            vec![0xe9, b'x'],
            crate::document::Encoding::Latin1,
            Format::PlainText,
        )
        .unwrap();
        let plan = prepare_ex(
            &latin1,
            &state,
            &context(0),
            &parse_ex(":goto 2").unwrap(),
            &(),
        )
        .unwrap();
        assert_eq!(
            plan.outcome.navigation,
            Some(ExNavigation::TextOffset("é".len()))
        );

        let utf16 = Document::from_bytes(
            vec![0xff, 0xfe, b'A', 0, b'B', 0],
            crate::document::Encoding::Utf16Le,
            Format::PlainText,
        )
        .unwrap();
        assert!(matches!(
            prepare_ex(
                &utf16,
                &state,
                &context(0),
                &parse_ex(":goto 2").unwrap(),
                &(),
            ),
            Err(ExExecuteError::SourceMapping(
                SourceToTextError::InteriorBom { .. }
            ))
        ));
        let plan = prepare_ex(
            &utf16,
            &state,
            &context(0),
            &parse_ex(":goto 5").unwrap(),
            &(),
        )
        .unwrap();
        assert_eq!(plan.outcome.navigation, Some(ExNavigation::TextOffset(1)));

        let markdown = Document::from_bytes(
            b"**x**".to_vec(),
            crate::document::Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        assert!(matches!(
            prepare_ex(
                &markdown,
                &state,
                &context(0),
                &parse_ex(":goto 2").unwrap(),
                &(),
            ),
            Err(ExExecuteError::SourceMapping(
                SourceToTextError::InteriorHiddenSyntax { .. }
            ))
        ));
        let plan = prepare_ex(
            &markdown,
            &state,
            &context(0),
            &parse_ex(":goto 3").unwrap(),
            &(),
        )
        .unwrap();
        assert_eq!(plan.outcome.navigation, Some(ExNavigation::TextOffset(0)));
    }
}
