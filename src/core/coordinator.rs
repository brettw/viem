use crate::command::clipboard::ClipboardCommandContext;
use crate::command::composition::{
    CompositionCommit, CompositionError, CompositionEvent, CompositionOverlay,
    CompositionRestoration, CompositionSession, CompositionTarget,
};
use crate::command::ex_execute::{
    CompletedExArtifactWrite, ExFileRequest, ExFrontendRequest, ExOptionName, ExOptionValue,
    ExOutcome, ExPostWriteDisposition, ExRequestTag, PreparedExArtifactWrite,
    PreparedExFileRequest, TaggedExFileRequest,
};
use crate::command::layout_motion::{LayoutDemand, LayoutMotionError, Viewport};
use crate::command::{
    command_status_stops_compound, ex_normal_target_position, rebase_ex_normal_targets,
    BufferCommandState, CommandInterpreter, CommandOutput, CommandStatus, CommandStep, CountError,
    ExNormalReplayPlan, ExNormalTarget, InputEvent, Key, LayoutCommandContext, MacroReplayPlan,
    Mode, ReplayPlan, COMPOUND_REPLAY_LIMIT, MACRO_REPLAY_EVENT_LIMIT,
};
use crate::document::StyleProperty;
use crate::document::{
    ArtifactOverwrite, ArtifactPath, ArtifactWriteCompletion, ArtifactWriteCompletionStatus,
    ArtifactWriteIntent, ArtifactWriteScope, ArtifactWriteToken, Association, BoundaryAffinity,
    CommittedModelTransaction, ConfigurationStyleIntent, DeletionRecovery, Document, DocumentError,
    DocumentId, Encoding, FileFormat, Format, HardLineSourceRangeError, HistoryError,
    HistoryLocation, HistoryNavigationRequest, HistoryRestoration, HistoryRestorationSnapshot,
    MappingOutcome, ModelRequest, ModelTransactionError, PersistenceError, PositionError,
    PositionMap, PreparedArtifactWrite, PreparedModelTransaction, Revision, SemanticInlineStyle,
    StyleApplication, StyleDefinitionFieldEdit, StyleId, StyleModelIntent, StyleModelRequest,
    StyleNamespace, StyleSheetRevision, TextAnchor,
};
use crate::layout::{
    compute_layout_job, hard_line_ranges, inspect_layout_provider, install_layout_job,
    prepare_layout_job, DocumentLayoutChange, DocumentLayoutStyles, InstalledLayoutJob,
    LayoutCancellationToken, LayoutComputationError, LayoutCoverage, LayoutEngine, LayoutError,
    LayoutExecutionContext, LayoutInstallTarget, LayoutJobCandidate, LayoutJobError, LayoutJobId,
    LayoutJobInstallRejection, LayoutJobPriority, LayoutJobRegion, LayoutProviderRequirements,
    LayoutRevision, LongLineCheckpointCache, LongLineLayoutCheckpoint, MeasurementEnvironmentId,
    MetricsGeneration, PaintStyleRun, ParagraphLayoutStyle, ShapeStyleRun, TextMeasurementProvider,
    ViewConfigurationGeneration, ViewLayout, ViewportLayoutRegion,
    MAX_LONG_LINE_LAYOUT_SLICE_BYTES,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

mod registers;
pub(crate) use registers::FileMarkTarget;
mod formatting;
mod formatting_actions;
mod input_layout;
mod prelayout;
pub use formatting_actions::{FormattingAction, FormattingActionSet, FormattingActions};
mod tables;
pub use tables::TableSelectionAction;
mod links;
pub use links::LinkContext;
mod images;
pub use images::ImageContext;
mod autocmds;
mod completion;
mod completion_layout;
mod ex_files;
mod scripting;
mod search;
mod startup;
pub use completion_layout::CompletionPopupAnchor;
mod diff;
mod line_numbers;
mod viewport;
pub use diff::{
    ChangeDirection, ChangeNavigation, DiffSession, DiffSync, DocumentLines, ScrollbarMark,
};
mod pointer_rows;
pub use line_numbers::LineNumberRegion;
mod restoration;
pub use restoration::ViewRestoration;
use viewport::capture_caret_baseline_anchor;

static NEXT_STYLE_EDIT_GROUP_ID: AtomicU64 = AtomicU64::new(1);

fn boolean_style_state(values: impl Iterator<Item = bool>) -> SemanticStyleState {
    let mut any = false;
    let mut all = true;
    for value in values {
        any |= value;
        all &= value;
    }
    if !any {
        SemanticStyleState::Off
    } else if all {
        SemanticStyleState::On
    } else {
        SemanticStyleState::Mixed
    }
}

/// Layout exports only runs that differ from its document default. Uncovered
/// selected text still participates in a mixed-state query with that default.
fn ranged_boolean_style_state(
    text: &crate::document::FormattedTextTree,
    selected: std::ops::Range<usize>,
    default: bool,
    runs: impl Iterator<Item = (std::ops::Range<usize>, bool)>,
) -> SemanticStyleState {
    let mut cursor = selected.start;
    let mut values = Vec::new();
    let has_text = |start, end| {
        text.slice(start..end)
            .ok()
            .is_some_and(|value| value.chars().any(|character| character != '\n'))
    };
    for (range, value) in runs {
        let start = range.start.max(selected.start);
        let end = range.end.min(selected.end);
        if start >= end {
            continue;
        }
        if cursor < start && has_text(cursor, start) {
            values.push(default);
        }
        if has_text(start, end) {
            values.push(value);
        }
        cursor = cursor.max(end);
    }
    if cursor < selected.end && has_text(cursor, selected.end) {
        values.push(default);
    }
    boolean_style_state(values.into_iter())
}

/// Stable identity for a view attached to the core buffer.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub struct ViewId(pub u64);

/// Logical selection shape reported without consulting layout geometry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogicalSelectionKind {
    None,
    Character,
    Line,
    Block,
    Cells,
}

/// Exact snapshot-local identity of one active linear Visual selection.
/// The normalized range is retained with the directed endpoints so a stale
/// native menu action cannot silently target a different selection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogicalSelectionIdentity {
    view: ViewId,
    document: DocumentId,
    revision: Revision,
    kind: LogicalSelectionKind,
    anchor: usize,
    active: usize,
    active_affinity: BoundaryAffinity,
    range: std::ops::Range<usize>,
}

impl LogicalSelectionIdentity {
    pub fn view(&self) -> ViewId {
        self.view
    }

    pub fn document(&self) -> DocumentId {
        self.document
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn kind(&self) -> LogicalSelectionKind {
        self.kind
    }

    pub fn anchor(&self) -> usize {
        self.anchor
    }

    pub fn active(&self) -> usize {
        self.active
    }

    pub fn active_affinity(&self) -> BoundaryAffinity {
        self.active_affinity
    }

    pub fn range(&self) -> std::ops::Range<usize> {
        self.range.clone()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SemanticStyleState {
    Off,
    On,
    Mixed,
}

/// Query-only native formatting presentation for one semantic inline style.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SemanticStylePresentation {
    selection_kind: LogicalSelectionKind,
    selection: Option<LogicalSelectionIdentity>,
    state: SemanticStyleState,
    can_set: bool,
    can_clear: bool,
}

impl SemanticStylePresentation {
    pub fn selection_kind(&self) -> LogicalSelectionKind {
        self.selection_kind
    }

    pub fn selection(&self) -> Option<&LogicalSelectionIdentity> {
        self.selection.as_ref()
    }

    pub fn state(&self) -> SemanticStyleState {
        self.state
    }

    pub fn can_set(&self) -> bool {
        self.can_set
    }

    pub fn can_clear(&self) -> bool {
        self.can_clear
    }
}

/// Process-wide, non-reused identity for one explicitly owned live style-edit
/// group. The complete [`StyleEditGroup`] value remains scoped to its core,
/// document, and owning view; the numeric ID alone is never sufficient
/// authority to mutate a group.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub struct StyleEditGroupId(pub u64);

/// Immutable capability returned when a frontend begins a live style-edit
/// gesture. The begin identities deliberately remain fixed while successful
/// edits advance the document and style-sheet revisions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StyleEditGroup {
    id: StyleEditGroupId,
    view: ViewId,
    document: DocumentId,
    begin_document_revision: Revision,
    begin_style_sheet_revision: StyleSheetRevision,
}

impl StyleEditGroup {
    pub fn id(self) -> StyleEditGroupId {
        self.id
    }

    pub fn view(self) -> ViewId {
        self.view
    }

    pub fn document(self) -> DocumentId {
        self.document
    }

    pub fn begin_document_revision(self) -> Revision {
        self.begin_document_revision
    }

    pub fn begin_style_sheet_revision(self) -> StyleSheetRevision {
        self.begin_style_sheet_revision
    }

    pub fn from_parts(
        id: StyleEditGroupId,
        view: ViewId,
        document: DocumentId,
        begin_document_revision: Revision,
        begin_style_sheet_revision: StyleSheetRevision,
    ) -> Self {
        Self {
            id,
            view,
            document,
            begin_document_revision,
            begin_style_sheet_revision,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoreIdentifierKind {
    View,
    LayoutJob,
    StyleEditGroup,
}

/// Typed ownership and lifecycle failures for a live style-edit group.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StyleEditGroupError {
    AlreadyActive(StyleEditGroupId),
    NoActiveGroup,
    WrongGroup {
        expected: StyleEditGroupId,
        actual: StyleEditGroupId,
    },
    WrongOwner {
        expected: ViewId,
        actual: ViewId,
    },
    WrongDocument {
        expected: DocumentId,
        actual: DocumentId,
    },
    IdentityMismatch,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CoreEvent {
    ReadFile {
        document: DocumentId,
        revision: Revision,
        after: crate::command::ex_execute::ExInsertionPoint,
        bytes: Vec<u8>,
    },
    FlushMappingPrefix,
    FlushMappingPrefixWithClipboard(ClipboardCommandContext),
    EditCommandLine(crate::command::CommandLineEditRequest),
    SetInlineProperty {
        expected: LogicalSelectionIdentity,
        property: StyleProperty,
        enabled: bool,
    },
    SetStrikethrough {
        expected: LogicalSelectionIdentity,
        enabled: bool,
    },
    /// Ordinary input cancels active marked text before dispatch. Undo/redo
    /// continue in the same coordinator turn after cancellation; other input
    /// is consumed by the cancellation.
    Input(InputEvent),
    /// Ordinary input with immutable clipboard reads and write capabilities
    /// captured by the host before this coordinator turn. Provider I/O is not
    /// performed while core owns mutable document/view state.
    InputWithClipboard {
        input: InputEvent,
        clipboard: ClipboardCommandContext,
    },
    PasteAtPointer {
        document: DocumentId,
        revision: Revision,
        offset: usize,
        affinity: BoundaryAffinity,
        clipboard: ClipboardCommandContext,
    },
    /// Begin, update, commit, or explicitly cancel per-view marked text.
    Composition(CompositionEvent),
    Resize {
        width: f32,
        height: f32,
    },
    /// Change only this view's magnification. Scale participates in shaping,
    /// wrapping, and layout identity but never changes source or semantic
    /// projection state.
    SetScale(f32),
    /// Update the shared last-search target without moving any view. The FFI
    /// entry point derives this literal from an exact core selection before
    /// dispatching the event.
    SetFindPattern(String),
    /// Materialize and reveal the active endpoint of the current core-owned
    /// Visual selection. The menu-specific FFI entry point rejects non-Visual
    /// modes before dispatch.
    RevealSelection,
    /// Set or clear one source-backed semantic inline style on an exact,
    /// core-owned linear Visual selection. The identity contains no layout
    /// generation and remains valid when the selection is offscreen.
    SetSelectionSemanticStyle {
        expected: LogicalSelectionIdentity,
        style: SemanticInlineStyle,
        enabled: bool,
    },
    SetWrap(bool),
    /// Change the view-local domain used by unprefixed line commands.
    SetLineMode(crate::command::LineMode),
    SetSmartQuotes(bool),
    SetMarkdownAutodetect(bool),
    SetSmartHome(bool),
    /// Change the shared source line-ending spelling through one exact,
    /// revision-bound model transaction. This is intentionally typed rather
    /// than routed through Ex parsing so native UI can preserve model policy
    /// and structured failures.
    SetFileFormat {
        document: DocumentId,
        revision: Revision,
        target: FileFormat,
    },
    SetDocumentMode {
        document: DocumentId,
        revision: Revision,
        mode: DocumentMode,
    },
    SetEncoding {
        document: DocumentId,
        revision: Revision,
        target: Encoding,
    },
    SetListStyle {
        expected: LogicalSelectionIdentity,
        style: Option<crate::document::ListStyle>,
    },
    SetBlockQuote {
        expected: LogicalSelectionIdentity,
        enabled: bool,
    },
    SetAlert {
        expected: LogicalSelectionIdentity,
        kind: Option<crate::document::AlertKind>,
    },
    TableEdit {
        document: DocumentId,
        revision: Revision,
        intent: crate::document::TableEditIntent,
    },
    /// Inserts beside or deletes the selected complete table rows or columns.
    TableSelectionEdit {
        expected: LogicalSelectionIdentity,
        action: TableSelectionAction,
    },
    InsertListParagraph {
        expected: LogicalSelectionIdentity,
    },
    ToggleCheckbox {
        document: DocumentId,
        revision: Revision,
        at: usize,
        block_id: u64,
    },
    IndentList {
        expected: LogicalSelectionIdentity,
        unindent: bool,
    },
    SetParagraphStyle {
        expected: LogicalSelectionIdentity,
        style: StyleId,
    },
    AssignNamedStyle {
        expected: LogicalSelectionIdentity,
        style_sheet_revision: StyleSheetRevision,
        namespace: StyleNamespace,
        style: StyleId,
    },
    /// Atomically edit one field through its core-owned source or configuration
    /// authority. Callers cannot promote synthetic definitions to editable.
    EditGeneratedStyle {
        document: DocumentId,
        revision: Revision,
        style_sheet_revision: StyleSheetRevision,
        namespace: StyleNamespace,
        style: StyleId,
        edit: StyleDefinitionFieldEdit,
    },
    /// Set an absolute presentation origin. `left` is always requested;
    /// `top: None` is a horizontal-only event. A vertical request maps through
    /// the compact height index, refines only its local neighborhood, and then
    /// installs one exact immutable viewport while retaining an anchor to the
    /// newly visible text. Estimated prefixes remain explicitly inexact.
    SetViewportOrigin {
        left: f32,
        top: Option<f32>,
    },
    /// Place or extend the authoritative view cursor from a frontend hit-test.
    /// The offset is bound to the supplied formatted snapshot revision; stale
    /// numeric offsets are rejected rather than reinterpreted.
    PlaceCursor {
        document_revision: Revision,
        text_offset: usize,
        affinity: BoundaryAffinity,
        extend_selection: bool,
    },
    /// Place a pointer-down target and retain its complete character for a
    /// later native drag. Programmatic boundary placements do not seed it.
    BeginPointerGesture {
        document_revision: Revision,
        text_offset: usize,
        affinity: BoundaryAffinity,
    },
    /// Begin or extend a pointer gesture in whole words, retaining its initial
    /// word as the anchor when the drag changes direction.
    SelectPointerWord {
        document_revision: Revision,
        text_offset: usize,
        affinity: BoundaryAffinity,
        extend_selection: bool,
    },
    /// Select the hit row with Visual Line's line meaning and command policy,
    /// retaining its original extent while a gutter drag changes direction.
    SelectPointerRow {
        document_revision: Revision,
        layout_revision: LayoutRevision,
        y: f32,
        extend_selection: bool,
    },
    /// Select every logical content item in the exact document snapshot.
    /// Line policy and partial viewport layout do not limit this selection.
    SelectAll {
        document: DocumentId,
        revision: Revision,
    },
    /// Enter Normal mode and reveal the first nonblank grapheme of a physical
    /// source-file line in the exact snapshot, without interpreting pending input.
    /// Lines are one-based; zero selects the first and excess selects the last.
    GoToLine {
        document: DocumentId,
        revision: Revision,
        line: u64,
    },
    /// Navigate one retained history edge independently of the current Vim
    /// mode. Native Edit menu actions use this instead of synthesizing `u` or
    /// Ctrl-R key input.
    NavigateHistory(HistoryNavigationRequest),
}

/// The default is an event that changed nothing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CoreOutcome {
    pub command: Option<CommandOutput>,
    pub document_changed: bool,
    /// Exact formatted-text transition for this committed event. Frontends and
    /// caches can advance their own revision-bound anchors without diffing two
    /// flattened snapshots. Non-mutating events carry no map.
    pub position_map: Option<PositionMap>,
    pub layout_changed: bool,
    /// Composition changes may target an inactive view when an edit from
    /// another view invalidates its revision-bound marked-text overlay.
    pub composition_changes: Vec<ViewCompositionChange>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompositionCancelReason {
    Explicit,
    OrdinaryInput,
    Undo,
    Redo,
    ExternalDocumentChange,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ViewCompositionOutcome {
    Began(CompositionOverlay),
    Updated(CompositionOverlay),
    Cancelled {
        reason: CompositionCancelReason,
        restoration: CompositionRestoration,
    },
    Committed(CompositionCommit),
    /// The base revision cannot be restored for display after another view
    /// commits. The frontend discards the overlay and displays the new exact
    /// document/layout revision instead.
    Invalidated {
        reason: CompositionCancelReason,
        base_revision: Revision,
        current_revision: Revision,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ViewCompositionChange {
    pub view: ViewId,
    pub outcome: ViewCompositionOutcome,
}

/// Cleanup performed while detaching a view. Marked text is a presentation
/// overlay and is discarded rather than committed; a view-owned Insert,
/// Replace, or explicit style edit group is closed so its already committed
/// edits remain one complete undo unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewRemovalOutcome {
    pub edit_group_closed: bool,
    pub composition_discarded: bool,
    pub layout_work_cancelled: bool,
}

/// Query-only presentation state for one view. Optional bounds are absent
/// when current partial or stale layout cannot prove them exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewportState {
    document_id: DocumentId,
    document_revision: Revision,
    layout_revision: Option<LayoutRevision>,
    configuration_generation: ViewConfigurationGeneration,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
    left: f32,
    top: f32,
    maximum_left: Option<f32>,
    estimated_maximum_left: f32,
    maximum_top: Option<f32>,
    estimated_maximum_top: f32,
    scale: f32,
    wrap: bool,
    top_is_exact: bool,
}

impl ViewportState {
    pub fn document_id(self) -> DocumentId {
        self.document_id
    }

    pub fn document_revision(self) -> Revision {
        self.document_revision
    }

    pub fn layout_revision(self) -> Option<LayoutRevision> {
        self.layout_revision
    }

    pub fn configuration_generation(self) -> ViewConfigurationGeneration {
        self.configuration_generation
    }

    pub fn measurement_environment_id(self) -> MeasurementEnvironmentId {
        self.measurement_environment_id
    }

    pub fn metrics_generation(self) -> MetricsGeneration {
        self.metrics_generation
    }

    pub fn left(self) -> f32 {
        self.left
    }

    pub fn top(self) -> f32 {
        self.top
    }

    pub fn maximum_left(self) -> Option<f32> {
        self.maximum_left
    }

    pub fn estimated_maximum_left(self) -> f32 {
        self.estimated_maximum_left
    }

    /// Exact document-end clamp in the current layout coordinate system.
    /// The prefix may remain estimated, as reported separately by `top_is_exact`.
    pub fn maximum_top(self) -> Option<f32> {
        self.maximum_top
    }

    pub fn estimated_maximum_top(self) -> f32 {
        self.estimated_maximum_top
    }

    pub fn scale(self) -> f32 {
        self.scale
    }

    pub fn wrap(self) -> bool {
        self.wrap
    }

    pub fn top_is_exact(self) -> bool {
        self.top_is_exact
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    /// An unwound input was rolled back through its publication checkpoint.
    InputPanic,
    Completion(crate::command::completion::CompletionError),
    UnknownView(ViewId),
    IdentifierExhausted(CoreIdentifierKind),
    StaleLayoutDemand {
        demand: LayoutRevision,
        current: Option<LayoutRevision>,
    },
    Document(DocumentError),
    History(HistoryError),
    Position(PositionError),
    /// Typed model preparation/commit failures which do not reduce to the
    /// older document, position, or history facade errors (for example style
    /// policy decisions).
    ModelTransaction(ModelTransactionError),
    StaleStyleSheet {
        expected: StyleSheetRevision,
        actual: StyleSheetRevision,
    },
    StyleEditGroup(StyleEditGroupError),
    Layout(LayoutError),
    LayoutMotion(LayoutMotionError),
    LayoutJob(LayoutJobError),
    LayoutInstall(LayoutJobInstallRejection),
    Composition(CompositionError),
    Persistence(PersistenceError),
    HardLineSourceRange(HardLineSourceRangeError),
    /// A menu action requiring a live Visual selection was dispatched after
    /// that selection disappeared or resolved to no text.
    NoVisualSelection,
    /// A revision-bound native action named a Visual selection which is no
    /// longer the invoking view's exact current logical selection.
    StaleLogicalSelection,
    /// An acknowledgement belongs to an abandoned or already consumed script.
    StaleScriptContinuation,
    /// Vim refuses to replace the current artifact with only a line range
    /// unless the command used `:write!` (E140). This policy is distinct from
    /// the storage provider's ordinary existing-destination check.
    PartialCurrentWriteRequiresForce {
        range: crate::command::ex_execute::HardLineRange,
    },
    ExWriteCompletionMismatch {
        expected_document: DocumentId,
        actual_document: DocumentId,
        expected_token: ArtifactWriteToken,
        actual_token: ArtifactWriteToken,
    },
}

impl From<DocumentError> for CoreError {
    /// Typed transaction failures carried through the command interpreter's
    /// `DocumentError` surface again as their own core errors.
    fn from(value: DocumentError) -> Self {
        match value {
            DocumentError::Position(error) => Self::Position(error),
            DocumentError::History(error) => Self::History(error),
            value => Self::Document(value),
        }
    }
}

impl From<HistoryError> for CoreError {
    fn from(value: HistoryError) -> Self {
        Self::History(value)
    }
}

impl From<PositionError> for CoreError {
    fn from(value: PositionError) -> Self {
        Self::Position(value)
    }
}

impl From<LayoutError> for CoreError {
    fn from(value: LayoutError) -> Self {
        Self::Layout(value)
    }
}

impl From<LayoutMotionError> for CoreError {
    fn from(value: LayoutMotionError) -> Self {
        Self::LayoutMotion(value)
    }
}

impl From<LayoutJobError> for CoreError {
    fn from(value: LayoutJobError) -> Self {
        Self::LayoutJob(value)
    }
}

impl From<LayoutJobInstallRejection> for CoreError {
    fn from(value: LayoutJobInstallRejection) -> Self {
        Self::LayoutInstall(value)
    }
}

impl From<CompositionError> for CoreError {
    fn from(value: CompositionError) -> Self {
        Self::Composition(value)
    }
}

impl From<PersistenceError> for CoreError {
    fn from(value: PersistenceError) -> Self {
        Self::Persistence(value)
    }
}

impl From<HardLineSourceRangeError> for CoreError {
    fn from(value: HardLineSourceRangeError) -> Self {
        Self::HardLineSourceRange(value)
    }
}

fn command_model_transaction_error(error: ModelTransactionError) -> CoreError {
    match error {
        ModelTransactionError::Document(error) => CoreError::Document(error),
        ModelTransactionError::Position(error) => CoreError::Position(error),
        ModelTransactionError::History(error) => CoreError::History(error),
        ModelTransactionError::WrongDocument { .. } => {
            CoreError::Document(DocumentError::WrongDocument)
        }
        ModelTransactionError::StaleRevision { expected, actual } => {
            CoreError::Document(DocumentError::WrongSnapshot {
                expected: actual,
                actual: expected,
            })
        }
        ModelTransactionError::StaleDocumentState | ModelTransactionError::RevisionExhausted => {
            CoreError::Document(DocumentError::VerificationFailed)
        }
        error => CoreError::ModelTransaction(error),
    }
}

/// Translate one committed transaction's exact formatted change into the
/// presentation-line terms a view's layout state rebases with. Lines of the
/// blocks the change touched, plus one neighbour on each side (paragraph
/// spacing depends on the following paragraph), may have new style inputs.
fn document_layout_change(
    document: &Document,
    layout: &ViewLayout,
    map: &PositionMap,
    local: Option<&crate::document::LocalFormattedChange>,
) -> DocumentLayoutChange {
    let Some(local) = local else {
        return DocumentLayoutChange::Full;
    };
    let projection = document.projection();
    let text_len = projection.text_tree().byte_len();
    if local.new.end > text_len
        || map.target_len() != text_len
        || layout.height_index_hard_line_count() != local.old_line_count
    {
        return DocumentLayoutChange::Full;
    }
    let blocks = projection.blocks_for_region(&local.new);
    let (start, end) = match (blocks.first(), blocks.last()) {
        (Some(first), Some(last)) => (
            first.range.start.min(local.new.start),
            last.range.end.max(local.new.end),
        ),
        _ => (local.new.start, local.new.end),
    };
    let (Some(first_line), Some(last_line)) = (
        projection.presentation_line_at_offset(start),
        projection.presentation_line_at_offset(end),
    ) else {
        return DocumentLayoutChange::Full;
    };
    let new_line_count = projection.presentation_line_count();
    if new_line_count != local.new_line_count || last_line >= new_line_count {
        return DocumentLayoutChange::Full;
    }
    DocumentLayoutChange::Local {
        old_revision: map.source_revision(),
        new_revision: map.target_revision(),
        old_hull: local.old.clone(),
        new_hull: local.new.clone(),
        old_line_count: local.old_line_count,
        new_line_count,
        invalidated_lines: first_line.saturating_sub(1)..(last_line + 2).min(new_line_count),
    }
}

struct View<P: TextMeasurementProvider> {
    align_indents_override: Option<bool>,
    commands: CommandInterpreter,
    search: search::SearchViewState,
    syntax_wait: crate::document::syntax::service::SyntaxWaitState,
    layout: ViewLayout,
    diff_typing_line: Option<diff::DiffTypingLine>,
    engine: LayoutEngine<P>,
    composition: Option<CompositionSession>,
    completion: Option<crate::command::completion::CompletionSession>,
    /// Disposable, source-nonmutating layout of `composition`. The ordinary
    /// view layout remains intact so cancellation is an O(1) restoration.
    composition_layout: Option<ViewLayout>,
    viewport_anchor: Option<ViewportTextAnchor>,
    diff_edit_viewport: Option<diff::DiffEditViewport>,
    /// The next immediate layout follows a Preview/Code projection switch:
    /// nothing is cached, so it lays out only visible rows.
    fresh_projection: bool,
    /// What this view shows of the buffer; the document answers for it while
    /// the coordinator acts for this view.
    presentation: crate::document::ViewPresentation,
    immediate_layout_context: LayoutExecutionContext,
    observed_metrics_generation: MetricsGeneration,
    active_layout_work: Option<ActiveLayoutWork>,
    /// One cache-only worker, independent of synchronous viewport publication.
    active_prelayout_work: Option<ActiveLayoutWork>,
    /// Exact wrap checkpoints, keyed by their snapshot-local text boundary.
    /// Each value carries every dependency identity; obsolete values are
    /// discarded before lookup and this cache has a fixed entry limit.
    long_line_checkpoints: LongLineCheckpointCache,
}

/// The displayed layout and the snapshot, if any, valid for this provider sample.
pub(crate) struct PresentationLayout<'a> {
    pub layout: &'a ViewLayout,
    pub requirements: LayoutProviderRequirements,
    pub current_snapshot: Option<&'a crate::layout::LayoutSnapshot>,
}

impl<P: TextMeasurementProvider> View<P> {
    fn presentation_layout(&self) -> &ViewLayout {
        self.composition_layout.as_ref().unwrap_or(&self.layout)
    }

    fn inspect_presentation_layout(&self, document: &Document) -> PresentationLayout<'_> {
        let layout = self.presentation_layout();
        let requirements = inspect_layout_provider(&self.engine);
        PresentationLayout {
            layout,
            requirements,
            current_snapshot: current_snapshot_for_layout(document, layout, requirements),
        }
    }
}

trait IntoOwnedIfTranslated<T> {
    fn into_owned_if_translated(self) -> Option<T>;
}

impl<T: Clone> IntoOwnedIfTranslated<T> for std::borrow::Cow<'_, T> {
    fn into_owned_if_translated(self) -> Option<T> {
        match self {
            std::borrow::Cow::Borrowed(_) => None,
            std::borrow::Cow::Owned(value) => Some(value),
        }
    }
}

/// One view as it was before a presentation change.
pub(crate) struct PresentationBefore {
    id: ViewId,
    kind: crate::document::ProjectionKind,
    format: Format,
    anchors: crate::command::CommandPositionAnchors,
}

#[derive(Clone, Debug)]
struct ActiveLayoutWork {
    job_id: LayoutJobId,
    cancellation: LayoutCancellationToken,
    document_revision: Revision,
    configuration_generation: ViewConfigurationGeneration,
    /// Set for cache-only speculation over these hard lines, which survives
    /// paint-only configuration changes and geometry changes to other lines.
    geometry: Option<(u64, std::ops::Range<usize>)>,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
}

impl ActiveLayoutWork {
    fn is_obsolete(
        &self,
        document_revision: Revision,
        layout: &ViewLayout,
        measurement_environment_id: MeasurementEnvironmentId,
        metrics_generation: MetricsGeneration,
    ) -> bool {
        let configuration_obsolete = match &self.geometry {
            Some((generation, lines)) => !layout.geometry_unchanged_since(*generation, lines),
            None => self.configuration_generation != layout.configuration_generation(),
        };
        self.document_revision != document_revision
            || configuration_obsolete
            || self.measurement_environment_id != measurement_environment_id
            || self.metrics_generation != metrics_generation
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ViewportTextAnchor {
    anchor: TextAnchor,
    offset_from_reference: f32,
    reference: ViewportAnchorReference,
}

impl ViewportTextAnchor {
    fn viewport_top(self, row: &crate::layout::VisualRow) -> f32 {
        match self.reference {
            ViewportAnchorReference::RowTop => row.y + self.offset_from_reference,
            ViewportAnchorReference::RowFraction => {
                row.y + self.offset_from_reference * row.height()
            }
            ViewportAnchorReference::Baseline => row.baseline + self.offset_from_reference,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ViewportAnchorReference {
    RowTop,
    RowFraction,
    Baseline,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImmediateLayoutIntent {
    PreserveViewport,
    PreserveViewportAndRevealCaret,
    RevealCaret,
}

fn overwrite_for_alternate(force: bool) -> ArtifactOverwrite {
    if force {
        ArtifactOverwrite::ReplaceExisting
    } else {
        ArtifactOverwrite::RefuseExisting
    }
}

fn allocate_style_edit_group_id() -> Option<StyleEditGroupId> {
    NEXT_STYLE_EDIT_GROUP_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_add(1)
        })
        .ok()
        .map(StyleEditGroupId)
}

/// Serial composition root for one buffer and its attached views.
mod syntax;
pub use syntax::CodeLanguagePolicy;
mod background_work;
mod document_mode;
mod markdown_code;
pub use background_work::BackgroundWorkStatus;
#[cfg(test)]
mod flat_text_tests;
#[cfg(test)]
mod presentation_tests;
pub use document_mode::{DocumentMode, DocumentModeState};
mod whitespace;

pub struct Core<P: TextMeasurementProvider> {
    document: Document,
    background: background_work::BackgroundWork,
    syntax: syntax::CoreSyntax,
    buffer_commands: BufferCommandState,
    whitespace_defaults: crate::layout::WhitespacePresentationOptions,
    startup_view_options: Option<(bool, crate::command::VisibleWhitespaceSetting, bool)>,
    startup_effects: Vec<ExFrontendRequest>,
    views: BTreeMap<ViewId, View<P>>,
    next_view: Option<u64>,
    next_layout_job: Option<u64>,
    /// Set while one viewport is materialized from several regions, which
    /// must share one view configuration; syntax publishes before them.
    syntax_poll_deferred: bool,
    edit_group_owner: Option<ViewId>,
    edit_group_restoration: Option<OpenGroupRestoration>,
    /// Explicit frontend-owned style gesture. It owns the document's sole
    /// open history group until ended, its view is removed, or an unrelated
    /// coordinator event consumes it.
    style_edit_group: Option<OpenStyleEditGroup>,
    /// Set only during the synchronous coordinator-owned compound runner.
    /// Nested calls to `handle` publish one ordinary event and return their
    /// continuation to the iterative runner through `queued_replay`.
    replay_undo_floor: Option<usize>,
    queued_replay: Option<ReplayPlan>,
    /// The projection `buffer_commands`' marks are offsets in: that of the
    /// view that last published them.
    buffer_marks_kind: crate::document::ProjectionKind,
    /// Views of a follower lineage whose positions a native edit captured
    /// before committing; their lineage's map exists only after the commit.
    deferred_follower_anchors: Vec<(ViewId, crate::command::CommandPositionAnchors)>,
    pending_scripts: BTreeMap<ViewId, scripting::PendingReplay>,
    /// Buffer-open autocommands have fired (first view attached).
    buffer_opened: bool,
    /// Autocommands are running; their own mode changes fire nothing.
    firing_autocmds: bool,
    autocmd_input_generation: u64,
    compound_replay_event_limit: usize,
    global_replay_time_limit: std::time::Duration,
    #[cfg(test)]
    input_panic: Option<(InputEvent, InputPanicStage)>,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InputPanicStage {
    BeforeDispatch,
    AfterDispatch,
    AfterNestedCommand,
}

#[derive(Clone, Debug)]
struct OpenGroupRestoration {
    generation: u64,
    parent: HistoryLocation,
    before: HistoryRestorationSnapshot,
}

/// Another view's open undo unit, detached while one input event runs.
#[derive(Debug)]
struct ParkedEditGroup {
    owner: ViewId,
    restoration: Option<OpenGroupRestoration>,
}

/// Only model/controller state participates in input publication. Layout
/// snapshots remain disposable, and no document-sized layout cache is cloned.
struct InputPublicationCheckpoint {
    document: crate::document::DocumentCommandCheckpoint,
    buffer_commands: BufferCommandState,
    views: BTreeMap<ViewId, InputViewCheckpoint>,
    edit_group_owner: Option<ViewId>,
    edit_group_restoration: Option<OpenGroupRestoration>,
    style_edit_group: Option<OpenStyleEditGroup>,
    replay_undo_floor: Option<usize>,
    queued_replay: Option<ReplayPlan>,
}

struct InputViewCheckpoint {
    commands: CommandInterpreter,
    composition: Option<CompositionSession>,
    completion: Option<crate::command::completion::CompletionSession>,
    viewport_anchor: Option<ViewportTextAnchor>,
    viewport_left: f32,
    viewport_top: f32,
    wrap: bool,
}

#[derive(Clone, Debug)]
struct OpenStyleEditGroup {
    identity: StyleEditGroup,
    generation: u64,
    parent: HistoryLocation,
    before: HistoryRestorationSnapshot,
}

#[derive(Debug)]
enum ReplayFrame {
    Mapping {
        plan: crate::command::mappings::MappingReplayPlan,
        event: usize,
    },
    Macro {
        plan: MacroReplayPlan,
        iteration: usize,
        event: usize,
    },
    ExNormal {
        plan: ExNormalReplayPlan,
        target: usize,
        event: usize,
        line_started: bool,
    },
    Script(Box<scripting::ScriptFrame>),
}

#[derive(Debug)]
enum ReplayAction<'a> {
    Input {
        event: InputEvent,
        ex_normal: bool,
        remap: bool,
    },
    RunScript,
    BeginExNormalLine(&'a ExNormalTarget),
    FinishExNormalLine,
    PopFrame,
}

struct CoreOutcomeAccumulator {
    command: Option<CommandOutput>,
    document_changed: bool,
    position_map: Option<PositionMap>,
    layout_changed: bool,
    composition_changes: Vec<ViewCompositionChange>,
}

impl CoreOutcomeAccumulator {
    fn new(mut outcome: CoreOutcome) -> Self {
        Self {
            command: outcome.command.take(),
            document_changed: outcome.document_changed,
            position_map: outcome.position_map.take(),
            layout_changed: outcome.layout_changed,
            composition_changes: outcome.composition_changes,
        }
    }

    fn merge(&mut self, mut outcome: CoreOutcome) -> Result<(), CoreError> {
        if let Some(next) = outcome.command.take() {
            match self.command.as_mut() {
                Some(command) => command.merge(next),
                None => self.command = Some(next),
            }
        }
        self.document_changed |= outcome.document_changed;
        self.layout_changed |= outcome.layout_changed;
        self.composition_changes
            .append(&mut outcome.composition_changes);
        if let Some(next) = outcome.position_map.take() {
            self.position_map = Some(match self.position_map.take() {
                Some(previous) => previous.then(&next)?,
                None => next,
            });
        }
        Ok(())
    }

    fn command_mut(&mut self) -> &mut CommandOutput {
        self.command
            .as_mut()
            .expect("an input replay starts with one command output")
    }

    fn finish(self) -> CoreOutcome {
        CoreOutcome {
            command: self.command,
            document_changed: self.document_changed,
            position_map: self.position_map,
            layout_changed: self.layout_changed,
            composition_changes: self.composition_changes,
        }
    }
}

impl<P: TextMeasurementProvider> Core<P> {
    pub fn selection_options(&self) -> &crate::command::SelectionOptions {
        &self.buffer_commands.selection_options
    }
    pub fn set_selection_option(&mut self, keymodel: bool, value: &str) -> bool {
        if !self.buffer_commands.selection_options.set(keymodel, value) {
            return false;
        }
        self.install_buffer_commands_everywhere();
        true
    }

    pub fn set_autoselect(&mut self, enabled: bool) {
        self.buffer_commands.selection_options.autoselect = enabled;
        self.install_buffer_commands_everywhere();
    }

    pub fn set_shiftselect(&mut self, enabled: bool) {
        self.buffer_commands.selection_options.shiftselect = enabled;
        self.install_buffer_commands_everywhere();
    }

    /// Apply the configured initiation policy to an existing exact selection.
    pub fn set_selection_origin(
        &mut self,
        view_id: ViewId,
        origin: crate::command::SelectionOrigin,
        return_mode: Mode,
    ) -> Result<(), CoreError> {
        self.focus_view(view_id);
        let view = self
            .views
            .get_mut(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        if !matches!(
            view.commands.mode(),
            Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
        ) {
            return Err(CoreError::NoVisualSelection);
        }
        view.commands
            .set_native_selection_origin(&self.document, origin, return_mode);
        Ok(())
    }

    pub fn new(document: Document) -> Self {
        let buffer_commands = CommandInterpreter::new().export_buffer_state();
        Self {
            document,
            background: Default::default(),
            syntax: syntax::CoreSyntax::default(),
            buffer_commands,
            whitespace_defaults: Default::default(),
            startup_view_options: None,
            startup_effects: Vec::new(),
            views: BTreeMap::new(),
            next_view: Some(1),
            next_layout_job: Some(1),
            syntax_poll_deferred: false,
            edit_group_owner: None,
            edit_group_restoration: None,
            style_edit_group: None,
            replay_undo_floor: None,
            queued_replay: None,
            buffer_marks_kind: crate::document::ProjectionKind::Literal,
            deferred_follower_anchors: Vec::new(),
            pending_scripts: BTreeMap::new(),
            buffer_opened: false,
            firing_autocmds: false,
            autocmd_input_generation: 0,
            compound_replay_event_limit: MACRO_REPLAY_EVENT_LIMIT,
            global_replay_time_limit: crate::command::ex_global::GLOBAL_REPLAY_TIME_BUDGET,
            #[cfg(test)]
            input_panic: None,
        }
    }

    pub fn initialize_style_defaults(
        &mut self,
        json: &[u8],
    ) -> Result<Vec<String>, crate::document::StyleDefaultsError> {
        if !self.views.is_empty() {
            return Err(crate::document::StyleDefaultsError::NotPristine);
        }
        self.document.initialize_style_defaults(json)
    }

    pub fn replace_style_defaults(
        &mut self,
        json: &[u8],
    ) -> Result<Vec<String>, crate::document::StyleDefaultsError> {
        // A view switch back to the configured format has already reinstalled
        // these defaults; keep layout work and syntax presentation.
        if self.document.style_defaults_installed(json) {
            return Ok(Vec::new());
        }
        for view in self.views.values_mut() {
            update_viewport_anchor(&self.document, view);
        }
        let diagnostics = self.document.replace_style_defaults(json)?;
        for view in self.views.values_mut() {
            cancel_active_layout_work(view);
            view.layout.invalidate_syntax_presentation(true);
            view.long_line_checkpoints = LongLineCheckpointCache::default();
        }
        Ok(diagnostics)
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn selected_character_style(
        &self,
        view_id: ViewId,
    ) -> Result<crate::document::ResolvedCharacterStyle, CoreError> {
        self.focus_view(view_id);
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        let selection = self.active_linear_selection_identity(view_id)?;
        let range = selection.as_ref().map(|value| value.range());
        let at = range
            .as_ref()
            .map_or(view.commands.cursor(), |range| range.start);
        let upstream = range.is_none()
            && if matches!(view.commands.mode(), Mode::Insert | Mode::Replace) {
                view.commands.insertion_boundary_affinity()
            } else if view.commands.mode() == Mode::Normal {
                BoundaryAffinity::Downstream
            } else {
                view.commands.boundary_affinity()
            } == BoundaryAffinity::Upstream;
        let mut first = if range.is_none() && view.commands.typing_link_disabled() {
            DocumentLayoutStyles::semantic_character_at(self.document.projection(), at, upstream)
        } else {
            DocumentLayoutStyles::character_at(self.document.projection(), at, upstream)
        }
        .map_err(LayoutError::from)?;
        if range.is_none() {
            view.commands
                .apply_typing_presentation(&self.document, &mut first)?;
        }
        Ok(first)
    }

    /// Return native Bold/Italic presentation from the authoritative logical
    /// selection and transformation capability. This query performs no layout
    /// work and therefore remains valid for an offscreen linear selection.
    pub fn selection_semantic_style_presentation(
        &self,
        view_id: ViewId,
        style: SemanticInlineStyle,
    ) -> Result<SemanticStylePresentation, CoreError> {
        self.focus_view(view_id);
        if let Some(presentation) = self.table_semantic_style_presentation(view_id, style)? {
            return Ok(presentation);
        }
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        let selection_kind = match view.commands.mode() {
            Mode::VisualCharacter => LogicalSelectionKind::Character,
            Mode::VisualLine => LogicalSelectionKind::Line,
            Mode::VisualBlock => LogicalSelectionKind::Block,
            Mode::Normal | Mode::Insert | Mode::Replace | Mode::CommandLine => {
                LogicalSelectionKind::None
            }
        };
        if selection_kind == LogicalSelectionKind::None
            && matches!(
                view.commands.mode(),
                Mode::Normal | Mode::Insert | Mode::Replace
            )
        {
            let values = match style {
                SemanticInlineStyle::Strong => vec![(
                    StyleProperty::CharacterBold,
                    crate::document::StylePropertyValue::Boolean(true),
                )],
                SemanticInlineStyle::Emphasis => vec![(
                    StyleProperty::CharacterSlant,
                    crate::document::StylePropertyValue::FontSlant(
                        crate::document::FontSlant::Italic,
                    ),
                )],
                _ => Vec::new(),
            };
            let supported = !values.is_empty()
                && self
                    .document
                    .validate_typing_properties_at(
                        view.commands.cursor(),
                        if view.commands.mode() == Mode::Normal {
                            BoundaryAffinity::Downstream
                        } else {
                            view.commands.insertion_boundary_affinity()
                        },
                        &values,
                    )
                    .is_ok();
            let current = self.selected_character_style(view_id)?;
            let on = match style {
                SemanticInlineStyle::Strong => current.bold,
                SemanticInlineStyle::Emphasis => {
                    current.slant != crate::document::FontSlant::Upright
                }
                _ => false,
            };
            return Ok(SemanticStylePresentation {
                selection_kind,
                selection: Some(self.list_selection_identity(view_id)?),
                state: if on {
                    SemanticStyleState::On
                } else {
                    SemanticStyleState::Off
                },
                can_set: supported,
                can_clear: supported,
            });
        }
        if !matches!(
            selection_kind,
            LogicalSelectionKind::Character | LogicalSelectionKind::Line
        ) {
            return Ok(SemanticStylePresentation {
                selection_kind,
                selection: None,
                state: SemanticStyleState::Off,
                can_set: false,
                can_clear: false,
            });
        }

        let selection = self
            .active_linear_selection_identity(view_id)?
            .ok_or(CoreError::NoVisualSelection)?;
        let range = selection.range();
        if range.is_empty() {
            return Ok(SemanticStylePresentation {
                selection_kind,
                selection: Some(selection),
                state: SemanticStyleState::Off,
                can_set: false,
                can_clear: false,
            });
        }

        let mut covered = self
            .document
            .projection()
            .style_spans_for_region(&range)
            .into_iter()
            .filter(|span| span.application == StyleApplication::Semantic(style))
            .filter_map(|span| {
                let start = span.range.start.max(range.start);
                let end = span.range.end.min(range.end);
                (start < end).then_some(start..end)
            })
            .collect::<Vec<_>>();
        covered.sort_by_key(|segment| (segment.start, segment.end));
        let inside_cell = self
            .document
            .projection()
            .table_cell_at(range.start)
            .is_some_and(|(_, _, cell)| range.end <= cell.range.end);
        let state = if inside_cell {
            ranged_boolean_style_state(
                self.document.projection().text_tree(),
                range.clone(),
                false,
                covered.iter().cloned().map(|range| (range, true)),
            )
        } else if covered.is_empty() {
            SemanticStyleState::Off
        } else {
            let mut cursor = range.start;
            let mut has_gap = false;
            for segment in covered {
                if segment.start > cursor {
                    has_gap = true;
                    break;
                }
                cursor = cursor.max(segment.end);
                if cursor >= range.end {
                    break;
                }
            }
            if !has_gap && cursor >= range.end {
                SemanticStyleState::On
            } else {
                SemanticStyleState::Mixed
            }
        };
        let can_set = self
            .document
            .semantic_style_edit_capability(range.clone(), style, true)
            .is_ok();
        let can_clear = self
            .document
            .semantic_style_edit_capability(range, style, false)
            .is_ok();
        Ok(SemanticStylePresentation {
            selection_kind,
            selection: Some(selection),
            state,
            can_set,
            can_clear,
        })
    }

    /// Strikethrough state for the current selection or pending typing style.
    pub fn selection_strikethrough_state(
        &self,
        view_id: ViewId,
    ) -> Result<SemanticStyleState, CoreError> {
        self.focus_view(view_id);
        if let Some(state) = self.table_strikethrough_state(view_id)? {
            return Ok(state);
        }
        if self.active_linear_selection_identity(view_id)?.is_none() {
            let view = self
                .views
                .get(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            if !matches!(
                view.commands.mode(),
                Mode::Normal | Mode::Insert | Mode::Replace
            ) {
                return Err(CoreError::StaleLogicalSelection);
            }
            return Ok(if self.selected_character_style(view_id)?.strikethrough {
                SemanticStyleState::On
            } else {
                SemanticStyleState::Off
            });
        }
        let selection = self
            .active_linear_selection_identity(view_id)?
            .ok_or(CoreError::StaleLogicalSelection)?;
        let range = selection.range();
        let resolved =
            DocumentLayoutStyles::resolve_region(self.document.projection(), range.clone())
                .map_err(LayoutError::from)?;
        Ok(ranged_boolean_style_state(
            self.document.projection().text_tree(),
            range,
            resolved.default_paint.strikethrough,
            resolved
                .paint_runs
                .iter()
                .map(|run| (run.text_range.clone(), run.paint.strikethrough)),
        ))
    }

    pub fn can_insert_list_paragraph(&self, view_id: ViewId) -> Result<bool, CoreError> {
        self.focus_view(view_id);
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        Ok(self.document.is_modifiable()
            && !self.document.is_read_only()
            && view.composition.is_none()
            && view.commands.can_insert_list_paragraph(&self.document)
            && self
                .list_selection_identity(view_id)
                .is_ok_and(|selection| {
                    selection.kind() == LogicalSelectionKind::None && selection.range().is_empty()
                }))
    }

    /// Structural toolbar/menu query, like `can_set_task_list`.
    pub fn can_set_alert(&self, view_id: ViewId) -> Result<bool, CoreError> {
        self.focus_view(view_id);
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        if view.composition.is_some() || !self.document.is_modifiable() {
            return Ok(false);
        }
        Ok(self
            .list_selection_identity(view_id)
            .is_ok_and(|selection| self.document.can_set_alert(selection.range())))
    }

    /// Structural toolbar/menu query: no layout, source parsing or trial edit.
    pub fn can_set_task_list(&self, view_id: ViewId) -> Result<bool, CoreError> {
        self.focus_view(view_id);
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        if view.composition.is_some() || !self.document.is_modifiable() {
            return Ok(false);
        }
        Ok(self
            .list_selection_identity(view_id)
            .is_ok_and(|selection| self.document.can_set_task_list(selection.range())))
    }

    pub fn list_selection_identity(
        &self,
        view_id: ViewId,
    ) -> Result<LogicalSelectionIdentity, CoreError> {
        self.focus_view(view_id);
        if let Some(selection) = self.table_logical_selection(view_id)? {
            return Ok(selection);
        }
        if let Some(selection) = self.active_linear_selection_identity(view_id)? {
            return Ok(selection);
        }
        let commands = &self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?
            .commands;
        if !matches!(commands.mode(), Mode::Normal | Mode::Insert | Mode::Replace) {
            return Err(CoreError::NoVisualSelection);
        }
        let cursor = commands.cursor();
        Ok(LogicalSelectionIdentity {
            view: view_id,
            document: self.document.id(),
            revision: self.document.revision(),
            kind: LogicalSelectionKind::None,
            anchor: cursor,
            active: cursor,
            active_affinity: commands.boundary_affinity(),
            range: cursor..cursor,
        })
    }

    pub fn selected_named_styles(
        &self,
        view_id: ViewId,
    ) -> Result<crate::document::SelectedNamedStyles, CoreError> {
        self.focus_view(view_id);
        if let Some(styles) = self.table_named_styles(view_id)? {
            return Ok(styles);
        }
        let selection = self.list_selection_identity(view_id)?;
        let commands = &self.views[&view_id].commands;
        let typing = selection.kind() == LogicalSelectionKind::None
            && matches!(commands.mode(), Mode::Insert | Mode::Replace);
        let affinity = if commands.mode() == Mode::Normal {
            BoundaryAffinity::Downstream
        } else if typing {
            commands.insertion_boundary_affinity()
        } else {
            selection.active_affinity()
        };
        let mut selected = if self.document.format().is_code() {
            self.document
                .projection()
                .selected_code_named_styles(selection.range(), affinity)
        } else {
            self.document.projection().selected_display_styles(
                selection.range(),
                affinity,
                commands.typing_link_disabled(),
                selection.kind() == LogicalSelectionKind::None
                    && commands
                        .typing_named_style()
                        .is_some_and(|id| id.0.is_empty()),
            )
        };
        if typing
            && selected
                .character
                .as_ref()
                .is_some_and(|style| self.document.character_style_is_code(style))
            && !self.document.is_code_at(commands.cursor(), affinity)?
        {
            selected.character = None;
            selected.character_mixed = false;
        }
        if !self.document.format().is_code() && selection.kind() == LogicalSelectionKind::None {
            if commands.typing_link_disabled()
                && selected.character.as_ref().is_some_and(|id| id.0 == "Link")
            {
                selected.character = None;
            }
            if let Some(named) = self.views[&view_id].commands.typing_named_style() {
                if !named.0.is_empty() {
                    selected.character = Some(named.clone());
                    selected.character_mixed = false;
                }
            }
        }
        Ok(selected)
    }

    fn active_linear_selection_identity(
        &self,
        view_id: ViewId,
    ) -> Result<Option<LogicalSelectionIdentity>, CoreError> {
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        let kind = match view.commands.mode() {
            Mode::VisualCharacter => LogicalSelectionKind::Character,
            Mode::VisualLine => LogicalSelectionKind::Line,
            Mode::Normal | Mode::Insert | Mode::Replace | Mode::VisualBlock | Mode::CommandLine => {
                return Ok(None)
            }
        };
        let range = view
            .commands
            .line_selection_range(&self.document, view.layout.snapshot())
            .ok_or(CoreError::NoVisualSelection)?;
        let active = view.commands.cursor();
        let anchor = view.commands.visual_anchor().unwrap_or(active);
        Ok(Some(LogicalSelectionIdentity {
            view: view_id,
            document: self.document.id(),
            revision: self.document.revision(),
            kind,
            anchor,
            active,
            active_affinity: view.commands.boundary_affinity(),
            range,
        }))
    }

    /// Begin one explicit live style-edit gesture at an exact document and
    /// style-sheet identity. Only one explicit style group may be active in a
    /// core. A group with no successful edits creates no history entry.
    pub fn begin_style_edit_group(
        &mut self,
        view_id: ViewId,
        document: DocumentId,
        revision: Revision,
        style_sheet_revision: StyleSheetRevision,
    ) -> Result<StyleEditGroup, CoreError> {
        self.focus_view(view_id);
        if !self.views.contains_key(&view_id) {
            return Err(CoreError::UnknownView(view_id));
        }
        if let Some(open) = &self.style_edit_group {
            return Err(CoreError::StyleEditGroup(
                StyleEditGroupError::AlreadyActive(open.identity.id),
            ));
        }
        self.validate_style_sheet_identity(document, revision, style_sheet_revision)?;
        let id = allocate_style_edit_group_id().ok_or(CoreError::IdentifierExhausted(
            CoreIdentifierKind::StyleEditGroup,
        ))?;

        // A style gesture is independent of any command-layer Insert/Replace
        // unit. Preserve that unit's true owner endpoint before opening the
        // model history group used by this gesture.
        self.finalize_open_edit_group(view_id)?;
        let identity = StyleEditGroup {
            id,
            view: view_id,
            document,
            begin_document_revision: revision,
            begin_style_sheet_revision: style_sheet_revision,
        };
        let parent = self.document.history_status().current;
        let before = self
            .views
            .get(&view_id)
            .expect("view existence checked before beginning style edit group")
            .commands
            .capture_history_restoration(&self.document)?;
        self.document.begin_edit_group();
        self.style_edit_group = Some(OpenStyleEditGroup {
            identity,
            generation: self.document.edit_group_generation(),
            parent,
            before,
        });
        Ok(identity)
    }

    /// End and consume an explicit style-edit capability. Successfully
    /// committed edits remain published and become one history unit; ending
    /// never rolls them back. Reusing the capability after this call fails.
    pub fn end_style_edit_group(
        &mut self,
        view_id: ViewId,
        group: StyleEditGroup,
    ) -> Result<(), CoreError> {
        self.focus_view(view_id);
        self.validate_style_edit_group(view_id, group)?;
        self.finalize_style_edit_group()?;
        Ok(())
    }

    /// Change buffer write policy against an exact current source snapshot.
    pub fn set_read_only(
        &mut self,
        document: DocumentId,
        revision: Revision,
        value: bool,
    ) -> Result<(), CoreError> {
        self.validate_buffer_policy_snapshot(document, revision)?;
        self.document.set_read_only(value);
        Ok(())
    }
    pub fn mark_recovered(
        &mut self,
        document: DocumentId,
        revision: Revision,
    ) -> Result<(), CoreError> {
        self.validate_buffer_policy_snapshot(document, revision)?;
        self.document.mark_recovered();
        Ok(())
    }
    fn validate_buffer_policy_snapshot(
        &self,
        document: DocumentId,
        revision: Revision,
    ) -> Result<(), CoreError> {
        if document != self.document.id() {
            return Err(DocumentError::WrongDocument.into());
        }
        if revision != self.document.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: self.document.revision(),
                actual: revision,
            }
            .into());
        }
        Ok(())
    }

    /// Acknowledge that a native frontend successfully persisted the exact
    /// current source snapshot. Stale acknowledgements are rejected before an
    /// open edit group or save-point state is changed.
    pub fn mark_saved(
        &mut self,
        document: DocumentId,
        revision: Revision,
    ) -> Result<(), CoreError> {
        if document != self.document.id() {
            return Err(CoreError::Document(DocumentError::WrongDocument));
        }
        if revision != self.document.revision() {
            return Err(CoreError::Document(DocumentError::WrongSnapshot {
                expected: self.document.revision(),
                actual: revision,
            }));
        }
        self.finalize_style_edit_group()?;
        if let Some(owner) = self.edit_group_owner {
            self.finalize_open_edit_group(owner)?;
        } else {
            self.edit_group_restoration = None;
        }
        self.document.mark_saved();
        Ok(())
    }

    /// Finalize the active command-layer edit unit and capture immutable bytes
    /// for external storage. The returned value can be sent to a provider
    /// without retaining a mutable borrow of `Core`.
    pub fn prepare_artifact_write(
        &mut self,
        intent: ArtifactWriteIntent,
    ) -> Result<PreparedArtifactWrite, CoreError> {
        self.prepare_artifact_write_with_force(intent, false)
    }
    pub fn prepare_artifact_write_with_force(
        &mut self,
        intent: ArtifactWriteIntent,
        force: bool,
    ) -> Result<PreparedArtifactWrite, CoreError> {
        self.document.validate_write_policy(force)?;
        if let Some(view) = self.edit_group_owner {
            self.accept_completion(view)?;
        }
        self.finalize_style_edit_group()?;
        self.edit_group_owner = None;
        self.edit_group_restoration = None;
        Ok(self
            .document
            .prepare_artifact_write_with_force(intent, force)?)
    }

    /// Publish a provider result after the external operation has finished.
    /// Persistence metadata changes do not invalidate formatted or layout
    /// snapshots.
    pub fn complete_artifact_write(
        &mut self,
        completion: ArtifactWriteCompletion,
    ) -> Result<ArtifactWriteCompletionStatus, CoreError> {
        Ok(self.document.complete_artifact_write(completion)?)
    }

    /// Adapt one typed Ex file request into either immutable source bytes for
    /// external storage or a revision-tagged host/session request.
    ///
    /// The method performs no I/O. Full writes to the current binding are
    /// saves and establish a save point only after successful completion.
    /// Explicit alternate paths and every partial write remain alternate
    /// writes. `:saveas` adopts its receipt only after success. An unchanged
    /// pathless `:xit` skips storage and immediately yields its tagged quit
    /// request.
    pub fn prepare_ex_file_request(
        &mut self,
        request: &ExFileRequest,
    ) -> Result<PreparedExFileRequest, CoreError> {
        if let ExFileRequest::WriteAll { force } = request {
            self.document.validate_write_policy(*force)?;
        }
        let tag = ExRequestTag::new(self.document.id(), self.document.revision());
        let tagged = |request| TaggedExFileRequest::new(tag, request);

        if let ExFileRequest::NavigateArgument {
            target,
            force,
            write_first: true,
            path,
            line,
        } = request
        {
            self.document.validate_write_policy(*force)?;
            let intent = self.ex_artifact_write_intent(path.as_deref(), *force, None)?;
            let write = self.prepare_artifact_write_with_force(intent, *force)?;
            let after_success = tagged(ExFileRequest::NavigateArgument {
                target: *target,
                force: *force,
                write_first: false,
                path: None,
                line: *line,
            });
            return Ok(PreparedExFileRequest::ArtifactWrite(
                PreparedExArtifactWrite::new(tag, write, Some(after_success)),
            ));
        }

        let (path, force, range, quit_after_success) = match request {
            ExFileRequest::Write { path, force, range } => {
                (path.as_deref(), *force, range.as_deref(), false)
            }
            ExFileRequest::WriteQuit { path, force, range } => {
                (path.as_deref(), *force, range.as_deref(), true)
            }
            ExFileRequest::Xit { path: None, force } if !self.document.is_dirty() => {
                return Ok(PreparedExFileRequest::Host(tagged(ExFileRequest::Quit {
                    force: *force,
                })));
            }
            ExFileRequest::Xit { path, force } => (path.as_deref(), *force, None, true),
            ExFileRequest::SaveAs { path, force } => {
                let write = self.prepare_artifact_write_with_force(
                    ArtifactWriteIntent::SaveAs {
                        destination: ArtifactPath::from(path.clone()),
                        overwrite: overwrite_for_alternate(*force),
                    },
                    *force,
                )?;
                return Ok(PreparedExFileRequest::ArtifactWrite(
                    PreparedExArtifactWrite::new(tag, write, None),
                ));
            }
            request => return Ok(PreparedExFileRequest::Host(tagged(request.clone()))),
        };

        self.document.validate_write_policy(force)?;
        let intent = self.ex_artifact_write_intent(path, force, range)?;
        let write = self.prepare_artifact_write_with_force(intent, force)?;
        let after_success = quit_after_success.then(|| tagged(ExFileRequest::Quit { force }));
        Ok(PreparedExFileRequest::ArtifactWrite(
            PreparedExArtifactWrite::new(tag, write, after_success),
        ))
    }

    /// Publish an Ex write result and release its attached host action only
    /// after success. If the document moved to another history state while I/O
    /// was in flight, a `:wq`/`:xit` close is explicitly suppressed so newer
    /// edits cannot be discarded.
    pub fn complete_ex_artifact_write(
        &mut self,
        prepared: &PreparedExArtifactWrite,
        completion: ArtifactWriteCompletion,
    ) -> Result<CompletedExArtifactWrite, CoreError> {
        let expected_document = prepared.write().document();
        let expected_token = prepared.write().token();
        if expected_document != self.document.id()
            || completion.document() != expected_document
            || completion.token() != expected_token
        {
            return Err(CoreError::ExWriteCompletionMismatch {
                expected_document,
                actual_document: completion.document(),
                expected_token,
                actual_token: completion.token(),
            });
        }

        let status = self.complete_artifact_write(completion)?;
        let post_write = match prepared.after_success().cloned() {
            None => ExPostWriteDisposition::NotRequested,
            Some(request) if matches!(status, ArtifactWriteCompletionStatus::Failed { .. }) => {
                ExPostWriteDisposition::WriteFailed(request)
            }
            Some(request) => {
                let captured_history = prepared.write().history_location();
                let current_history = self.document.history_status().current;
                if captured_history == current_history {
                    ExPostWriteDisposition::Ready(request)
                } else {
                    ExPostWriteDisposition::DocumentChanged {
                        request,
                        captured_history,
                        current_history,
                        current_revision: self.document.revision(),
                    }
                }
            }
        };
        Ok(CompletedExArtifactWrite::new(status, post_write))
    }

    fn ex_artifact_write_intent(
        &self,
        path: Option<&str>,
        force: bool,
        range: Option<&crate::command::ex_execute::ResolvedExRange>,
    ) -> Result<ArtifactWriteIntent, CoreError> {
        if let Some(range) = range {
            if range.document != self.document.id() {
                return Err(DocumentError::WrongDocument.into());
            }
            if range.revision != self.document.revision() {
                return Err(DocumentError::WrongSnapshot {
                    expected: range.revision,
                    actual: self.document.revision(),
                }
                .into());
            }
        }
        let source_range = match range {
            Some(range) => Some(self.document.addressed_source_range(
                range.text.clone(),
                range.start.source.as_ref().map(|source| source.start),
                range.end.source.as_ref().map(|source| source.end),
            )?),
            None => None,
        };
        let range_is_whole_document = source_range.as_ref().is_some_and(|range| {
            // The first editable source boundary may follow an encoding BOM.
            range.start
                == self
                    .document
                    .physical_line_ranges(0)
                    .map_or(0, |(line, _)| line.start)
                && range.end == self.document.source_byte_len()
        });
        let ranged_scope = source_range.map(ArtifactWriteScope::PrimarySourceBytes);
        let requested_destination = path.map(ArtifactPath::from);
        let targets_current_binding = match (
            requested_destination.as_ref(),
            self.document.artifact_binding(),
        ) {
            (None, Some(_)) => true,
            (Some(destination), Some(binding)) => destination == binding.path(),
            _ => false,
        };

        if let Some(range) =
            range.filter(|_| targets_current_binding && !range_is_whole_document && !force)
        {
            return Err(CoreError::PartialCurrentWriteRequiresForce {
                range: crate::command::ex_execute::HardLineRange {
                    start: range.start.index,
                    end: range.end.index,
                },
            });
        }

        if targets_current_binding && (range.is_none() || range_is_whole_document) {
            return Ok(ArtifactWriteIntent::Save {
                // An existing current binding is the normal save target and
                // never needs `!` merely because it already exists.
                overwrite: ArtifactOverwrite::ReplaceExisting,
            });
        }

        let destination = match requested_destination {
            Some(destination) => destination,
            None => self
                .document
                .artifact_binding()
                .map(|binding| binding.path().clone())
                .ok_or(PersistenceError::NoCurrentArtifact)?,
        };
        let scope = ranged_scope.unwrap_or(ArtifactWriteScope::WholeArtifact);
        Ok(ArtifactWriteIntent::WriteAlternate {
            destination,
            scope,
            overwrite: if targets_current_binding {
                ArtifactOverwrite::ReplaceExisting
            } else {
                overwrite_for_alternate(force)
            },
        })
    }

    pub fn add_view(&mut self, provider: P, width: f32, height: f32) -> ViewId {
        self.try_add_view(provider, width, height)
            .expect("the compatibility add_view API exhausted a non-reusing u64 identifier space")
    }

    /// Fallible host-facing attachment API. View identifiers are never reused,
    /// including after a view is removed.
    pub fn try_add_view(
        &mut self,
        provider: P,
        width: f32,
        height: f32,
    ) -> Result<ViewId, CoreError> {
        self.try_add_view_with_layout_execution_context(
            provider,
            width,
            height,
            LayoutExecutionContext::WorkerPool,
        )
    }

    /// Attach a view and declare the executor on which immediate synchronous
    /// shaping callbacks will actually run. The declaration is validated
    /// against the provider; it never causes Core to masquerade as another
    /// executor or thread.
    pub fn add_view_with_layout_execution_context(
        &mut self,
        provider: P,
        width: f32,
        height: f32,
        immediate_layout_context: LayoutExecutionContext,
    ) -> ViewId {
        self.try_add_view_with_layout_execution_context(
            provider,
            width,
            height,
            immediate_layout_context,
        )
        .expect("the compatibility add_view API exhausted a non-reusing u64 identifier space")
    }

    pub fn try_add_view_with_layout_execution_context(
        &mut self,
        provider: P,
        width: f32,
        height: f32,
        immediate_layout_context: LayoutExecutionContext,
    ) -> Result<ViewId, CoreError> {
        self.try_add_view_with_initial_layout(
            provider,
            ViewLayout::new(width, height),
            immediate_layout_context,
        )
    }

    pub(crate) fn try_add_view_with_initial_layout(
        &mut self,
        provider: P,
        layout: ViewLayout,
        immediate_layout_context: LayoutExecutionContext,
    ) -> Result<ViewId, CoreError> {
        let presentation = self.document.default_presentation();
        self.try_add_view_with_presentation(
            provider,
            layout,
            immediate_layout_context,
            presentation,
        )
    }

    /// Attach a view that shows the buffer with `presentation`, for example
    /// a diff's live side, which is always Code.
    pub fn try_add_view_with_presentation(
        &mut self,
        provider: P,
        layout: ViewLayout,
        immediate_layout_context: LayoutExecutionContext,
        presentation: crate::document::ViewPresentation,
    ) -> Result<ViewId, CoreError> {
        // A view asking for a projection no other view shows builds it, at
        // the current history node, before its first layout.
        let wanted = self.document.wanted_kind(presentation);
        if !self.document.has_lineage(wanted) {
            self.document
                .add_lineage(wanted)
                .map_err(command_model_transaction_error)?;
        }
        let previous_focus = self.document.focus();
        self.document.set_focus(presentation);
        let result =
            self.try_add_view_focused(provider, layout, immediate_layout_context, presentation);
        self.document.set_focus(previous_focus);
        result
    }

    fn try_add_view_focused(
        &mut self,
        provider: P,
        mut layout: ViewLayout,
        immediate_layout_context: LayoutExecutionContext,
        presentation: crate::document::ViewPresentation,
    ) -> Result<ViewId, CoreError> {
        let id = self.allocate_view_id()?;
        let mut commands = CommandInterpreter::new();
        commands.install_buffer_state(&self.buffer_state_for(presentation));
        commands.set_reflow_language(self.reflow_language());
        commands.note_document_revision(self.document.revision());
        commands.follow_format_line_mode(self.document.format());
        commands.set_layout_options(layout.wrap());
        if let Some(options) = &self.startup_view_options {
            commands.install_startup_view_options(options);
            layout.set_wrap(options.0);
        }
        layout.set_regional_cache_retains_document(prelayout::retains_complete_presentation(
            &self.document,
        ));
        if presentation.diff {
            self.document.set_code_views(true);
        }
        let engine = LayoutEngine::new(provider);
        let observed_metrics_generation = inspect_layout_provider(&engine).metrics_generation;
        self.views.insert(
            id,
            View {
                align_indents_override: None,
                commands,
                layout,
                diff_typing_line: None,
                engine,
                composition: None,
                completion: None,
                composition_layout: None,
                search: Default::default(),
                syntax_wait: Default::default(),
                viewport_anchor: None,
                diff_edit_viewport: None,
                fresh_projection: false,
                presentation,
                immediate_layout_context,
                observed_metrics_generation,
                active_layout_work: None,
                active_prelayout_work: None,
                long_line_checkpoints: LongLineCheckpointCache::default(),
            },
        );
        // Measurement failures leave the attached view without a current
        // snapshot and are retained as presentation diagnostics. Identifier
        // exhaustion is structural, so the fallible API removes the partial
        // attachment and reports it; the compatibility wrapper panics only in
        // that unreachable-at-human-scale case.
        if let Err(error) =
            self.materialize_immediate_viewport(id, ImmediateLayoutIntent::RevealCaret)
        {
            if matches!(error, CoreError::IdentifierExhausted(_)) {
                self.views.remove(&id);
                return Err(error);
            }
            self.record_presentation_error(id, error);
        }
        self.fire_buffer_open_events(id);
        Ok(id)
    }

    /// Detach one view without committing any of its transient marked text.
    /// Existing Insert/Replace or live style edits remain committed and their
    /// open undo group is closed. Any worker request owned by this view is
    /// cooperatively cancelled before the view state is dropped.
    pub fn remove_view(&mut self, view_id: ViewId) -> Result<ViewRemovalOutcome, CoreError> {
        self.focus_view(view_id);
        self.cancel_pending_script(view_id);
        if !self.views.contains_key(&view_id) {
            return Err(CoreError::UnknownView(view_id));
        }
        let style_group_closed = self
            .style_edit_group
            .as_ref()
            .is_some_and(|open| open.identity.view == view_id);
        if style_group_closed {
            // Restoration must be captured while the owning view still
            // exists. The capability is consumed even if final attachment
            // unexpectedly fails; already committed edits are never rolled
            // back by view teardown.
            self.finalize_style_edit_group()?;
        }
        let mut view = self
            .views
            .remove(&view_id)
            .expect("view existence checked before style-group finalization");
        self.document
            .set_code_views(self.views.values().any(|view| view.presentation.diff));
        let layout_work_cancelled = cancel_active_layout_work(&mut view);
        let composition_discarded = view.composition.take().is_some();
        let command_group_closed = self.edit_group_owner == Some(view_id);
        if command_group_closed {
            self.document.close_edit_group();
            self.edit_group_owner = None;
            self.edit_group_restoration = None;
        }
        Ok(ViewRemovalOutcome {
            edit_group_closed: style_group_closed || command_group_closed,
            composition_discarded,
            layout_work_cancelled,
        })
    }

    fn install_buffer_commands(&mut self, view_id: ViewId) {
        self.sync_register_filename();
        let state = self
            .buffer_state_for(self.views[&view_id].presentation)
            .into_owned_if_translated();
        let view = self
            .views
            .get_mut(&view_id)
            .expect("view existence checked by serial coordinator");
        view.commands
            .install_buffer_state(state.as_ref().unwrap_or(&self.buffer_commands));
    }

    fn publish_buffer_commands(&mut self, source: ViewId) {
        let next = self
            .views
            .get(&source)
            .expect("source view remains attached during serial dispatch")
            .commands
            .export_buffer_state();
        self.buffer_commands = next;
        self.buffer_marks_kind = self.document.kind_for(self.views[&source].presentation);
        self.install_buffer_commands_everywhere();
    }

    /// The buffer's shared command state as a view with `presentation` uses
    /// it: marks are offsets in the projection that published them, so a
    /// view of the other projection receives them translated through their
    /// source boundaries.
    pub(super) fn buffer_state_for(
        &self,
        presentation: crate::document::ViewPresentation,
    ) -> std::borrow::Cow<'_, BufferCommandState> {
        let kind = self.document.kind_for(presentation);
        if kind == self.buffer_marks_kind
            || self.buffer_commands.marks.is_empty()
            || !self.document.has_lineage(self.buffer_marks_kind)
        {
            return std::borrow::Cow::Borrowed(&self.buffer_commands);
        }
        let mut state = self.buffer_commands.clone();
        state.marks = state
            .marks
            .iter()
            .filter_map(|(name, offset)| {
                self.document
                    .translate_offset(self.buffer_marks_kind, kind, *offset)
                    .map(|offset| (*name, offset))
            })
            .collect();
        std::borrow::Cow::Owned(state)
    }

    fn install_buffer_commands_everywhere(&mut self) {
        let ids = self.views.keys().copied().collect::<Vec<_>>();
        for id in ids {
            let state = self
                .buffer_state_for(self.views[&id].presentation)
                .into_owned_if_translated();
            match &state {
                Some(state) => self
                    .views
                    .get_mut(&id)
                    .expect("listed view")
                    .commands
                    .install_buffer_state(state),
                None => {
                    let view = self.views.get_mut(&id).expect("listed view");
                    view.commands.install_buffer_state(&self.buffer_commands);
                }
            }
        }
    }

    pub fn command_state(&self, view: ViewId) -> Option<&CommandInterpreter> {
        self.focus_view(view);
        self.views.get(&view).map(|view| &view.commands)
    }

    /// Answer document queries for `view`'s presentation. An unknown view
    /// leaves the buffer default.
    pub(crate) fn focus_view(&self, view: ViewId) {
        let presentation = self
            .views
            .get(&view)
            .map(|view| view.presentation)
            .unwrap_or_else(|| self.document.default_presentation());
        self.document.set_focus(presentation);
    }

    /// Answer document queries for the buffer as a whole: its default
    /// presentation. Source-level identities (save, source copies, read-only
    /// and recovery) use this revision, whatever view was addressed last.
    pub fn focus_buffer(&self) {
        self.document
            .set_focus(self.document.default_presentation());
    }

    /// Run `work` for `view`'s presentation, then restore the previous focus,
    /// so a pass over other views never leaves the acting view misfocused.
    pub(crate) fn with_view_focus<R>(
        &mut self,
        view: ViewId,
        work: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let previous = self.document.focus();
        self.focus_view(view);
        let result = work(self);
        self.document.set_focus(previous);
        result
    }

    /// Rebase views of a follower lineage that a native edit deferred, now
    /// that their lineage has followed the commit.
    pub(crate) fn rebase_deferred_follower_views(
        &mut self,
        acting: &PositionMap,
    ) -> Result<(), CoreError> {
        for (id, anchors) in std::mem::take(&mut self.deferred_follower_anchors) {
            if !self.views.contains_key(&id) {
                continue;
            }
            let transition = self.view_transition(id, acting, anchors.revision());
            let mut commands = self.views[&id].commands.clone();
            if !commands.apply_position_map(&anchors, &transition)? {
                return Err(CoreError::Position(PositionError::WrongSnapshot {
                    expected: transition.source_revision(),
                    actual: anchors.revision(),
                }));
            }
            let previous = self.document.focus();
            self.focus_view(id);
            let recovered = commands.recover_physical_cursor_display(&self.document);
            commands.follow_format_line_mode(self.document.format());
            self.document.set_focus(previous);
            recovered?;
            self.views.get_mut(&id).expect("checked").commands = commands;
        }
        Ok(())
    }

    /// Capture every listed view's anchors under its own presentation.
    pub(crate) fn capture_view_anchors(
        &self,
        views: impl Iterator<Item = ViewId>,
        capture: fn(
            &CommandInterpreter,
            &Document,
        ) -> Result<crate::command::CommandPositionAnchors, DocumentError>,
    ) -> Result<Vec<(ViewId, crate::command::CommandPositionAnchors)>, CoreError> {
        let previous = self.document.focus();
        let result = views
            .map(|id| {
                self.focus_view(id);
                capture(&self.views[&id].commands, &self.document)
                    .map(|anchors| (id, anchors))
                    .map_err(CoreError::from)
            })
            .collect();
        self.document.set_focus(previous);
        result
    }

    /// The exact map that carries `view`'s positions, captured at `from`,
    /// across the last publication: the acting lineage's `acting` map, or the
    /// map its own lineage followed by (the composed per-event capture or the
    /// last single commit), or identity when its lineage did not move.
    pub(crate) fn view_transition(
        &self,
        view: ViewId,
        acting: &PositionMap,
        from: Revision,
    ) -> PositionMap {
        let Some(kind) = self
            .views
            .get(&view)
            .map(|view| self.document.kind_for(view.presentation))
        else {
            return acting.clone();
        };
        let current = self.document.revision_of(kind);
        let exact =
            |map: &&PositionMap| map.source_revision() == from && map.target_revision() == current;
        if exact(&acting) {
            return acting.clone();
        }
        if let Some(map) = self
            .document
            .last_captured_map(kind)
            .filter(exact)
            .or_else(|| self.document.last_follow_map(kind).filter(exact))
        {
            return map.clone();
        }
        if from == current {
            return self.document.with_lineage_focus(kind, |document| {
                PositionMap::identity(
                    document.id(),
                    crate::document::PositionDomain::FormattedText,
                    current,
                    document.projection().text_tree().byte_len(),
                )
            });
        }
        acting.clone()
    }

    /// The buffer as `view` shows it: projection, format and revision
    /// queries answer for that view until another view is addressed.
    pub fn view_document(&self, view: ViewId) -> &Document {
        self.focus_view(view);
        &self.document
    }

    pub fn view_presentation(
        &self,
        view: ViewId,
    ) -> Result<crate::document::ViewPresentation, CoreError> {
        self.views
            .get(&view)
            .map(|view| view.presentation)
            .ok_or(CoreError::UnknownView(view))
    }

    /// The format `view` shows: the buffer's, except that a diff view of a
    /// literal buffer is always Code.
    pub fn view_format(&self, view: ViewId) -> Result<Format, CoreError> {
        Ok(self.document.format_for(self.view_presentation(view)?))
    }

    /// Change what one view shows. No source, revision, history, dirty
    /// state or other view changes; this view lays out again.
    pub fn set_view_presentation(
        &mut self,
        view_id: ViewId,
        presentation: crate::document::ViewPresentation,
    ) -> Result<CoreOutcome, CoreError> {
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        if view.presentation == presentation {
            return Ok(CoreOutcome::default());
        }
        let before = self.capture_presentations()?;
        self.views
            .get_mut(&view_id)
            .expect("validated view")
            .presentation = presentation;
        let changed = self.reconcile_presentations(before)?;
        Ok(CoreOutcome {
            layout_changed: changed,
            ..Default::default()
        })
    }

    /// Every view's projection, format and positions before a presentation
    /// change, captured under its own presentation.
    pub(crate) fn capture_presentations(&self) -> Result<Vec<PresentationBefore>, CoreError> {
        let ids = self.views.keys().copied().collect::<Vec<_>>();
        let anchors = self.capture_view_anchors(
            ids.into_iter(),
            CommandInterpreter::capture_format_position_anchors,
        )?;
        Ok(anchors
            .into_iter()
            .map(|(id, anchors)| {
                let presentation = self.views[&id].presentation;
                PresentationBefore {
                    id,
                    kind: self.document.kind_for(presentation),
                    format: self.document.format_for(presentation),
                    anchors,
                }
            })
            .collect())
    }

    /// After view presentations or the buffer's format choice changed, carry
    /// each view whose projection changed into it: through the switch map
    /// when its lineage is built now, otherwise through the translation
    /// between two live projections of the same source. Release lineages no
    /// view shows. No source, revision of another lineage, history, dirty
    /// state or register changes. Returns whether any view changed.
    pub(crate) fn reconcile_presentations(
        &mut self,
        before: Vec<PresentationBefore>,
    ) -> Result<bool, CoreError> {
        let mut changed = Vec::new();
        for entry in &before {
            let Some(view) = self.views.get(&entry.id) else {
                continue;
            };
            let wanted = self.document.wanted_kind(view.presentation);
            if wanted != entry.kind {
                let map = if self.document.has_lineage(wanted) {
                    self.document.lineage_translation_from(entry.kind, wanted)
                } else {
                    self.document
                        .add_lineage_from(entry.kind, wanted)
                        .map(|map| map.expect("a missing lineage is built"))
                }
                .map_err(command_model_transaction_error)?;
                let mut commands = self.views[&entry.id].commands.clone();
                if !commands.apply_position_map(&entry.anchors, &map)? {
                    return Err(CoreError::Position(PositionError::WrongSnapshot {
                        expected: map.source_revision(),
                        actual: entry.anchors.revision(),
                    }));
                }
                let view = self.views.get_mut(&entry.id).expect("listed view");
                view.viewport_anchor = view.viewport_anchor.and_then(|current| {
                    match map.map_text_anchor(current.anchor) {
                        Ok(
                            MappingOutcome::Exact(anchor)
                            | MappingOutcome::Moved(anchor)
                            | MappingOutcome::CollapsedByDeletion(anchor)
                            | MappingOutcome::RecoveredFromProvenance(anchor),
                        ) => Some(ViewportTextAnchor { anchor, ..current }),
                        _ => None,
                    }
                });
                view.commands = commands;
                view.fresh_projection = true;
                changed.push(entry.id);
            } else if self.document.format_for(view.presentation) != entry.format {
                changed.push(entry.id);
            }
        }
        let shown = self
            .views
            .values()
            .map(|view| self.document.kind_for(view.presentation))
            .collect::<Vec<_>>();
        if !self.views.is_empty() {
            // Shared marks are offsets in the projection that published them;
            // move them to a surviving one before that lineage is released.
            if !shown.contains(&self.buffer_marks_kind)
                && self.document.has_lineage(self.buffer_marks_kind)
            {
                let (from, to) = (self.buffer_marks_kind, shown[0]);
                self.buffer_commands.marks = self
                    .buffer_commands
                    .marks
                    .iter()
                    .filter_map(|(name, offset)| {
                        self.document
                            .translate_offset(from, to, *offset)
                            .map(|offset| (*name, offset))
                    })
                    .collect();
                self.buffer_marks_kind = to;
            }
            for kind in [
                crate::document::ProjectionKind::Literal,
                crate::document::ProjectionKind::Preview,
            ] {
                if !shown.contains(&kind) {
                    self.document.release_lineage(kind);
                }
            }
        }
        self.restyle_views(|id| changed.contains(&id));
        for id in &changed {
            let id = *id;
            self.with_view_focus(id, |core| {
                let view = core.views.get_mut(&id).expect("listed view");
                view.commands.retire_table_selection(&core.document);
                view.commands
                    .follow_format_line_mode(core.document.format());
            });
            if let Err(error) =
                self.materialize_immediate_viewport(id, ImmediateLayoutIntent::PreserveViewport)
            {
                self.record_presentation_error(id, error);
            }
        }
        Ok(!changed.is_empty())
    }

    /// Discard the styled layout of the selected views after their styling
    /// changed without a new revision. Geometry is rebuilt on the next frame.
    pub(crate) fn restyle_views(&mut self, mut selected: impl FnMut(ViewId) -> bool) {
        self.document
            .set_code_views(self.views.values().any(|view| view.presentation.diff));
        for (id, view) in &mut self.views {
            if !selected(*id) {
                continue;
            }
            update_viewport_anchor(&self.document, view);
            cancel_active_layout_work(view);
            if let Some(previous) = view.active_prelayout_work.take() {
                previous.cancellation.cancel();
            }
            view.layout.invalidate_syntax_presentation(true);
            view.long_line_checkpoints = LongLineCheckpointCache::default();
            view.fresh_projection = true;
        }
    }

    /// The buffer's `textwidth` state shared by every view.
    pub fn text_width(&self) -> crate::document::TextWidthSetting {
        self.buffer_commands.text_width
    }

    /// Propagate the application default. Every view of this buffer sees the
    /// new value unless the buffer holds an explicit `:set textwidth` override.
    pub fn set_text_width_default(&mut self, width: u32) {
        self.buffer_commands.text_width.set_default(width);
        for view in self.views.values_mut() {
            view.commands.set_text_width_default(width);
        }
    }

    /// Install the canonical detected language into every view so reflow can
    /// select its comment profile without consulting syntax coverage.
    fn publish_reflow_language(&mut self) {
        let language = self.reflow_language();
        for view in self.views.values_mut() {
            if view.commands.reflow_language() != language.as_deref() {
                view.commands.set_reflow_language(language.clone());
            }
        }
    }

    /// Status coordinates always refer to the physical source artifact.
    pub fn physical_line_location(
        &self,
        view: ViewId,
    ) -> Result<crate::command::LineLocation, CoreError> {
        self.focus_view(view);
        let state = self.views.get(&view).ok_or(CoreError::UnknownView(view))?;
        state.commands.physical_line_location(&self.document)
    }

    pub fn line_location(&self, view: ViewId) -> Result<crate::command::LineLocation, CoreError> {
        self.focus_view(view);
        let state = self.views.get(&view).ok_or(CoreError::UnknownView(view))?;
        state
            .commands
            .line_location(&self.document, state.layout.snapshot())
    }

    pub fn layout(&self, view: ViewId) -> Option<&ViewLayout> {
        self.focus_view(view);
        self.views.get(&view).map(|view| &view.layout)
    }

    /// Return the layout a frontend should paint. Native marked text owns a
    /// disposable composed layout while the command model keeps using the
    /// source-backed layout for document-coordinate motions.
    /// Application-owned padding belongs to the document canvas coordinates,
    /// so scrolling moves it out of view. It never changes persisted styles.
    pub fn set_view_insets(
        &mut self,
        view_id: ViewId,
        insets: crate::layout::EdgeInsets,
    ) -> Result<(), CoreError> {
        self.focus_view(view_id);
        if [insets.top, insets.left, insets.bottom, insets.right]
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err(LayoutError::InvalidGeometry.into());
        }
        let view = self
            .views
            .get_mut(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        let pinned_to_top = view.layout.viewport_top() == 0.0;
        let before = view.layout.configuration_generation();
        view.layout.set_insets(insets);
        if before != view.layout.configuration_generation() {
            cancel_active_layout_work(view);
        } else if current_snapshot_for_layout(
            &self.document,
            &view.layout,
            inspect_layout_provider(&view.engine),
        )
        .is_some()
        {
            return Ok(());
        }
        self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::PreserveViewport)?;
        if pinned_to_top {
            let view = self
                .views
                .get_mut(&view_id)
                .expect("inset view remains attached");
            view.layout.set_viewport_top(0.0)?;
            update_viewport_anchor(&self.document, view);
        }
        self.rematerialize_active_composition(view_id, true)?;
        Ok(())
    }

    pub fn presentation_layout(&self, view: ViewId) -> Option<&ViewLayout> {
        self.focus_view(view);
        self.views.get(&view).map(View::presentation_layout)
    }

    pub(crate) fn inspect_presentation_layout(
        &self,
        view_id: ViewId,
    ) -> Result<PresentationLayout<'_>, CoreError> {
        self.focus_view(view_id);
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        Ok(view.inspect_presentation_layout(&self.document))
    }

    /// Return the current absolute presentation origin and only those bounds
    /// proven exact for the current document/configuration/provider identity.
    pub fn viewport_state(&self, view_id: ViewId) -> Result<ViewportState, CoreError> {
        let PresentationLayout {
            layout: presentation_layout,
            requirements,
            current_snapshot,
        } = self.inspect_presentation_layout(view_id)?;
        let snapshot_is_current = current_snapshot.is_some();
        Ok(ViewportState {
            document_id: self.document.id(),
            document_revision: self.document.revision(),
            layout_revision: current_snapshot.map(|snapshot| snapshot.revision),
            configuration_generation: presentation_layout.configuration_generation(),
            measurement_environment_id: requirements.measurement_environment_id,
            metrics_generation: requirements.metrics_generation,
            left: presentation_layout.viewport_left(),
            top: presentation_layout.viewport_top(),
            maximum_left: if snapshot_is_current {
                presentation_layout.maximum_viewport_left()
            } else {
                None
            },
            estimated_maximum_left: if snapshot_is_current {
                presentation_layout.estimated_maximum_viewport_left()
            } else {
                presentation_layout.viewport_left()
            },
            maximum_top: if snapshot_is_current {
                presentation_layout.maximum_viewport_top()
            } else {
                None
            },
            estimated_maximum_top: if snapshot_is_current {
                presentation_layout.estimated_maximum_viewport_top()
            } else {
                presentation_layout.viewport_top()
            },
            scale: presentation_layout.scale(),
            wrap: presentation_layout.wrap(),
            top_is_exact: layout_origin_has_exact_geometry(
                current_snapshot,
                presentation_layout.height(),
                presentation_layout.viewport_top(),
            ),
        })
    }

    /// A Vim window-width column is the zoomed Base Paragraph `0` advance.
    /// This bounded metrics-only request never resolves or shapes document text.
    pub fn default_column_width(&mut self, view_id: ViewId) -> Result<f32, CoreError> {
        self.focus_view(view_id);
        let (style, _) = self.default_paragraph_metrics()?;
        let (document, revision) = (self.document.id(), self.document.revision());
        let view = self
            .views
            .get_mut(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        let scale = view.layout.scale();
        crate::layout::default_column_width(
            view.engine.provider_mut(),
            document,
            revision,
            &style,
            scale,
        )
        .map_err(|error| CoreError::Layout(LayoutError::Measurement(error)))
    }

    /// The measured height of one default row in layout units, at the view's
    /// scale, including the default paragraph's line spacing.
    pub(crate) fn default_row_height(&mut self, view_id: ViewId) -> Result<f32, CoreError> {
        let (style, spacing) = self.default_paragraph_metrics()?;
        let (document, revision) = (self.document.id(), self.document.revision());
        let view = self
            .views
            .get_mut(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        let scale = view.layout.scale();
        Ok(view
            .engine
            .measured_row_advance(document, revision, &style, spacing, scale)?)
    }

    /// Read the sheet that styles the default paragraph: the application's
    /// Code sheet in Code, else the document's own.
    pub(crate) fn with_default_style_sheet<R>(
        &self,
        read: impl FnOnce(&crate::document::StyleSheet) -> R,
    ) -> R {
        if self.document.format().is_code() {
            read(&crate::document::code_style::snapshot())
        } else {
            read(self.document.projection().style_sheet())
        }
    }

    /// The default paragraph's shaping style and line spacing.
    fn default_paragraph_metrics(
        &self,
    ) -> Result<
        (
            crate::layout::ResolvedTextStyle,
            crate::document::LineSpacing,
        ),
        CoreError,
    > {
        let malformed =
            |message: &'static str| CoreError::Layout(LayoutError::MalformedMeasurement(message));
        self.with_default_style_sheet(|sheet| {
            let paragraph = sheet
                .default_paragraph_style()
                .map_err(|_| malformed("Invalid default paragraph style"))?;
            let style = crate::layout::shaping_style(&paragraph.character)
                .map_err(|_| malformed("Invalid default paragraph font"))?;
            Ok((style, paragraph.line_spacing))
        })
    }

    /// Scheduling requirements for a view's provider. A frontend uses this
    /// before selecting the compatible executor for `compute_layout_job`.
    pub fn layout_provider_requirements(
        &self,
        view: ViewId,
    ) -> Result<LayoutProviderRequirements, CoreError> {
        self.focus_view(view);
        let view = self.views.get(&view).ok_or(CoreError::UnknownView(view))?;
        Ok(inspect_layout_provider(&view.engine))
    }

    pub fn prepare_view_layout_job(
        &mut self,
        view_id: ViewId,
        priority: LayoutJobPriority,
        mut region: LayoutJobRegion,
        cancellation: LayoutCancellationToken,
    ) -> Result<crate::layout::LayoutJobRequest, CoreError> {
        self.focus_view(view_id);
        if !self.syntax_poll_deferred {
            self.poll_syntax();
        }
        if !self.views.contains_key(&view_id) {
            return Err(CoreError::UnknownView(view_id));
        }
        if let LayoutJobRegion::Viewport(viewport) = &region {
            if viewport.needs_automatic_horizontal_focus() {
                let view = &self.views[&view_id];
                let position = view.commands.visual_position();
                let offset = view
                    .search_preview_destination(&self.document)
                    .unwrap_or_else(|| {
                        position.map_or(view.commands.cursor(), |position| position.text_offset)
                    });
                let desired_x = view.commands.desired_x().or_else(|| {
                    view.layout
                        .snapshot()?
                        .logical_endpoint_geometry(offset, view.commands.boundary_affinity())
                        .ok()
                        .map(|geometry| geometry.rect.x)
                });
                let retain_focus = priority != LayoutJobPriority::Background
                    || view.layout.snapshot().is_some_and(|snapshot| {
                        snapshot.document_revision == self.document.revision()
                            && snapshot
                                .logical_endpoint_geometry(
                                    offset,
                                    view.commands.boundary_affinity(),
                                )
                                .is_ok_and(|geometry| {
                                    geometry.rect.x >= view.layout.viewport_left()
                                        && geometry.rect.x
                                            <= view.layout.viewport_left() + view.layout.width()
                                        && geometry.rect.y + geometry.rect.height
                                            >= view.layout.viewport_top()
                                        && geometry.rect.y
                                            <= view.layout.viewport_top() + view.layout.height()
                                })
                    });
                if retain_focus {
                    region = LayoutJobRegion::Viewport(
                        viewport.clone().with_horizontal_focus(offset, desired_x),
                    );
                }
            }
        }
        let document_revision = self.document.revision();
        let requirements = {
            let view = self
                .views
                .get_mut(&view_id)
                .expect("view existence was checked above");
            refresh_observed_metrics(view);
            let requirements = inspect_layout_provider(&view.engine);
            cancel_obsolete_layout_work(view, document_revision, requirements);
            if cancellation.is_cancelled() {
                return Err(CoreError::LayoutJob(LayoutJobError::Cancelled));
            }
            requirements
        };
        if let Some(active) = self
            .views
            .values()
            .flat_map(|view| {
                [
                    view.active_layout_work.as_ref(),
                    view.active_prelayout_work.as_ref(),
                ]
                .into_iter()
                .flatten()
            })
            .find(|active| active.cancellation.shares_state_with(&cancellation))
        {
            // One token represents exactly one request. Sharing it across
            // views would let cancellation in one view leak into another.
            return Err(CoreError::LayoutJob(
                LayoutJobError::CancellationTokenAlreadyActive {
                    job_id: active.job_id,
                },
            ));
        }
        let job_id = self.allocate_layout_job_id()?;
        let tracked_cancellation = cancellation.clone();
        let mut request = {
            let view = self
                .views
                .get_mut(&view_id)
                .expect("view remains attached during serial preparation");
            prepare_layout_job(
                &self.document,
                &mut view.layout,
                requirements,
                job_id,
                priority,
                region,
                cancellation,
            )?
        };
        let view = &self.views[&view_id];
        request.capture_table_measurements(&view.engine);
        request.capture_wrap_checkpoints(&self.document, &view.layout, &view.long_line_checkpoints);
        let next = ActiveLayoutWork {
            job_id: request.job_id(),
            cancellation: tracked_cancellation,
            document_revision: request.document_revision(),
            configuration_generation: request.configuration_generation(),
            geometry: None,
            measurement_environment_id: request.measurement_environment_id(),
            metrics_generation: request.metrics_generation(),
        };
        let previous = self
            .views
            .get_mut(&view_id)
            .expect("view remains attached after serial preparation")
            .active_layout_work
            .replace(next);
        if let Some(previous) = previous {
            previous.cancellation.cancel();
        }
        Ok(request)
    }

    /// Prepare the exact viewport extension carried by a partial-edge command
    /// result. Identity checks prevent a frontend from accidentally applying a
    /// demand after another edit, reflow, metrics generation, or installation.
    pub fn prepare_view_layout_demand(
        &mut self,
        view_id: ViewId,
        priority: LayoutJobPriority,
        demand: &LayoutDemand,
        cancellation: LayoutCancellationToken,
    ) -> Result<crate::layout::LayoutJobRequest, CoreError> {
        self.focus_view(view_id);
        let (viewport_top, viewport_height) = self.validate_view_layout_demand(view_id, demand)?;
        let mut viewport = ViewportLayoutRegion::new(
            demand.requested_hard_lines(),
            viewport_top,
            viewport_height,
        )?;
        if let Some((offset, x)) = demand.horizontal_focus() {
            viewport = viewport.with_horizontal_focus(offset, x);
        }
        if demand.requires_complete_horizontal_geometry() {
            viewport = viewport.with_complete_horizontal_geometry();
        }
        let region = LayoutJobRegion::Viewport(viewport);
        self.prepare_view_layout_job(view_id, priority, region, cancellation)
    }

    fn validate_view_layout_demand(
        &mut self,
        view_id: ViewId,
        demand: &LayoutDemand,
    ) -> Result<(f32, f32), CoreError> {
        let (viewport_top, viewport_height) = {
            let view = self
                .views
                .get_mut(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            refresh_observed_metrics(view);
            let snapshot = view.layout.snapshot();
            let current_revision = snapshot.map(|snapshot| snapshot.revision);
            let is_current = snapshot.is_some_and(|snapshot| {
                snapshot.document_id == demand.document_id()
                    && snapshot.document_revision == demand.document_revision()
                    && snapshot.revision == demand.layout_revision()
                    && snapshot.configuration_generation == demand.configuration_generation()
                    && snapshot.metrics_generation == demand.metrics_generation()
                    && snapshot.coverage.hard_lines() == demand.materialized_hard_lines()
            });
            if !is_current {
                return Err(CoreError::StaleLayoutDemand {
                    demand: demand.layout_revision(),
                    current: current_revision,
                });
            }
            (
                view.layout.viewport_top(),
                view.layout.height().max(f32::EPSILON),
            )
        };
        Ok((viewport_top, viewport_height))
    }

    /// Atomically validate and install a worker candidate into one view. A
    /// stale, cancelled, superseded, or provider-incompatible result changes
    /// neither its visible snapshot nor its regional height/cache state.
    pub fn install_view_layout_job(
        &mut self,
        view_id: ViewId,
        mut candidate: LayoutJobCandidate,
    ) -> Result<InstalledLayoutJob, CoreError> {
        self.focus_view(view_id);
        // Validate against already-published presentation state. Publishing a
        // newly completed syntax result here would cancel this very candidate
        // during synchronous shaping. Syntax is published before preparation
        // or by an explicit host poll; either boundary still retires stale jobs.
        let job_id = candidate.job_id();
        let streamed = candidate.take_streamed_checkpoints();
        let checkpoint = candidate.next_long_line_checkpoint().cloned();
        let view = self
            .views
            .get_mut(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        refresh_observed_metrics(view);
        let requirements = inspect_layout_provider(&view.engine);
        let table_measurements = candidate.table_measurements();
        let installed = install_layout_job(
            &mut view.layout,
            LayoutInstallTarget {
                document_id: self.document.id(),
                document_revision: self.document.revision(),
                measurement_environment_id: requirements.measurement_environment_id,
                metrics_generation: requirements.metrics_generation,
            },
            candidate,
        )?;
        view.engine.install_table_measurements(table_measurements);
        for checkpoint in streamed.into_iter().chain(checkpoint) {
            view.long_line_checkpoints
                .insert(&self.document, &view.layout, checkpoint);
        }
        if view
            .active_layout_work
            .as_ref()
            .is_some_and(|active| active.job_id == job_id)
        {
            // Successful installation is completion, not cancellation. Any
            // scheduler clone of the token must remain false.
            view.active_layout_work = None;
        }
        if let Some(snapshot) = view.layout.snapshot() {
            view.commands.rebind_visual_block(&self.document, snapshot);
        }
        // A host may install its own asynchronously computed viewport rather
        // than use the immediate layout helper. Honor the same pending syntax
        // baseline anchor before replacing it with the ordinary scroll anchor.
        if view.viewport_anchor.is_some_and(|anchor| {
            anchor.reference == ViewportAnchorReference::Baseline
                && anchor.anchor.document() == self.document.id()
                && anchor.anchor.revision() == self.document.revision()
                && view.layout.snapshot().is_some_and(|snapshot| {
                    snapshot
                        .coverage
                        .contains_text_offset(anchor.anchor.offset())
                })
        }) {
            if let Err(error) = restore_viewport_anchor(view) {
                view.layout.record_error(error);
            }
        }
        update_viewport_anchor(&self.document, view);
        Ok(installed)
    }

    fn allocate_view_id(&mut self) -> Result<ViewId, CoreError> {
        let raw = self
            .next_view
            .ok_or(CoreError::IdentifierExhausted(CoreIdentifierKind::View))?;
        self.next_view = raw.checked_add(1);
        Ok(ViewId(raw))
    }

    fn allocate_layout_job_id(&mut self) -> Result<LayoutJobId, CoreError> {
        let raw = self.next_layout_job.ok_or(CoreError::IdentifierExhausted(
            CoreIdentifierKind::LayoutJob,
        ))?;
        self.next_layout_job = raw.checked_add(1);
        Ok(LayoutJobId(raw))
    }

    fn materialize_immediate_viewport(
        &mut self,
        view_id: ViewId,
        intent: ImmediateLayoutIntent,
    ) -> Result<(), CoreError> {
        self.materialize_immediate_viewport_with_focus(view_id, intent, true)
    }

    fn materialize_immediate_viewport_with_focus(
        &mut self,
        view_id: ViewId,
        intent: ImmediateLayoutIntent,
        allow_automatic_horizontal_focus: bool,
    ) -> Result<(), CoreError> {
        self.poll_syntax();
        // Publishing syntax between the regions of one viewport would leave
        // the earlier regions laid out for a stale configuration.
        let deferred = std::mem::replace(&mut self.syntax_poll_deferred, true);
        let result = self.with_view_focus(view_id, |core| {
            core.materialize_immediate_viewport_focused(
                view_id,
                intent,
                allow_automatic_horizontal_focus,
            )
        });
        self.syntax_poll_deferred = deferred;
        result
    }

    fn materialize_immediate_viewport_focused(
        &mut self,
        view_id: ViewId,
        intent: ImmediateLayoutIntent,
        allow_automatic_horizontal_focus: bool,
    ) -> Result<(), CoreError> {
        self.synchronize_whitespace(view_id)?;
        let _ = self.open_collapsed_at_caret(view_id)?;
        // Font registration can advance metrics during shaping. Publishing
        // syntax on a subsequent slice can also invalidate a wrap checkpoint.
        // Retry only disposable layout work, never the input/source transaction.
        for attempt in 0..3 {
            let before = self.layout_provider_requirements(view_id)?;
            let configuration = self.views[&view_id].layout.configuration_generation();
            let result = self.materialize_immediate_viewport_once(
                view_id,
                intent,
                allow_automatic_horizontal_focus,
            );
            // A compound edit can place the caret far beyond the preserved
            // editing row. Its exact new location takes priority over that
            // old viewport anchor; acquire one bounded band around the caret.
            let result = if intent == ImmediateLayoutIntent::PreserveViewportAndRevealCaret
                && matches!(
                    result,
                    Err(CoreError::Layout(LayoutError::OutsideMaterializedCoverage))
                ) {
                self.materialize_immediate_viewport_once(
                    view_id,
                    ImmediateLayoutIntent::RevealCaret,
                    allow_automatic_horizontal_focus,
                )
            } else {
                result
            };
            let result =
                result.and_then(|()| self.materialize_revealed_horizontal_viewport(view_id));
            if result.is_ok() || attempt == 2 {
                return result;
            }
            let after = self.layout_provider_requirements(view_id)?;
            if before.metrics_generation == after.metrics_generation
                && before.measurement_environment_id == after.measurement_environment_id
                && configuration == self.views[&view_id].layout.configuration_generation()
            {
                return result;
            }
        }
        unreachable!("bounded layout retry always returns")
    }

    /// Revealing a caret can leave the old horizontal band on giant rows.
    /// Refill only the resulting viewport, preserving the published target.
    fn materialize_revealed_horizontal_viewport(
        &mut self,
        view_id: ViewId,
    ) -> Result<(), CoreError> {
        let view = &self.views[&view_id];
        let layout = &view.layout;
        let (left, top) = (layout.viewport_left(), layout.viewport_top());
        if layout
            .snapshot()
            .is_some_and(|snapshot| !snapshot.covers_horizontal_viewport(left, layout.width()))
        {
            let caret = (view.commands.cursor(), view.commands.boundary_affinity());
            let retain_caret = layout.snapshot().is_some_and(|snapshot| {
                snapshot
                    .logical_endpoint_geometry(caret.0, caret.1)
                    .is_ok_and(|geometry| {
                        geometry.rect.x >= left && geometry.rect.x <= left + layout.width()
                    })
            });
            self.materialize_requested_viewport(view_id, left, top)?;
            // Refilling a table band can refine provisional column coordinates.
            // Keep an already-visible caret visible at its new x without
            // undoing a manual vertical or horizontal scroll away from it.
            if retain_caret {
                let view = self.views.get_mut(&view_id).expect("validated view");
                if let Some(geometry) = view
                    .layout
                    .snapshot()
                    .and_then(|snapshot| snapshot.logical_endpoint_geometry(caret.0, caret.1).ok())
                {
                    let left = view.layout.reveal_viewport_left(
                        geometry.rect.x
                            ..geometry.rect.x
                                + geometry.rect.width.max(crate::layout::CARET_REVEAL_WIDTH),
                        geometry.rect.x,
                    );
                    view.layout.set_viewport_left(left)?;
                    update_viewport_anchor(&self.document, view);
                }
            }
        }
        Ok(())
    }

    fn materialize_immediate_viewport_once(
        &mut self,
        view_id: ViewId,
        intent: ImmediateLayoutIntent,
        allow_automatic_horizontal_focus: bool,
    ) -> Result<(), CoreError> {
        const MIN_OVERSCAN_LINES: usize = 8;

        let hard_line_count = self.document.projection().presentation_line_count();
        let document_revision = self.document.revision();
        let (
            focus_offset,
            viewport_top,
            viewport_height,
            preserved_anchor,
            visual_block_endpoints,
            fresh_projection,
        ) = {
            let view = self
                .views
                .get_mut(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            let document_is_stale = view.layout.snapshot().is_some_and(|snapshot| {
                snapshot.document_id != self.document.id()
                    || snapshot.document_revision != self.document.revision()
            });
            refresh_observed_metrics(view);
            let requirements = inspect_layout_provider(&view.engine);
            cancel_obsolete_layout_work(view, document_revision, requirements);
            let rebased = view.layout.is_rebased_to(self.document.revision());
            view.layout
                .synchronize_document_hard_line_count(
                    hard_line_count,
                    document_is_stale && !rebased,
                )
                .map_err(LayoutError::from)?;
            let caret_offset = view
                .search_preview_destination(&self.document)
                .unwrap_or_else(|| {
                    view.commands
                        .visual_position()
                        .map_or(view.commands.cursor(), |position| position.text_offset)
                });
            let focus_offset = match (intent, view.viewport_anchor) {
                (
                    ImmediateLayoutIntent::PreserveViewport
                    | ImmediateLayoutIntent::PreserveViewportAndRevealCaret,
                    Some(anchor),
                ) if anchor.anchor.document() == self.document.id()
                    && anchor.anchor.revision() == self.document.revision() =>
                {
                    anchor.anchor.offset()
                }
                _ => caret_offset,
            };
            (
                focus_offset,
                view.layout.viewport_top(),
                view.layout.height(),
                view.viewport_anchor,
                view.commands.active_visual_block_endpoint_offsets(),
                std::mem::take(&mut view.fresh_projection),
            )
        };
        let focus_line = self
            .document
            .projection()
            .presentation_line_at_offset(focus_offset)
            .ok_or(LayoutError::InvalidTextOffset(focus_offset))?;
        if self.materialize_long_line_focus(
            view_id,
            focus_offset,
            focus_line,
            intent,
            preserved_anchor,
        )? {
            return Ok(());
        }
        let requested_top = {
            let view = self.views.get(&view_id).expect("view was validated above");
            match (intent, preserved_anchor) {
                (
                    ImmediateLayoutIntent::PreserveViewport
                    | ImmediateLayoutIntent::PreserveViewportAndRevealCaret,
                    Some(anchor),
                ) if anchor.anchor.document() == self.document.id()
                    && anchor.anchor.revision() == self.document.revision() =>
                {
                    let focus_top = view
                        .layout
                        .hard_line_prefix_height(focus_line)
                        .map_err(LayoutError::from)?
                        .height()
                        .min(f64::from(f32::MAX)) as f32;
                    (focus_top + anchor.offset_from_reference).max(0.0)
                }
                (ImmediateLayoutIntent::RevealCaret, _) => {
                    let cursor_is_materialized = view.layout.snapshot().is_some_and(|snapshot| {
                        snapshot.document_id == self.document.id()
                            && snapshot.document_revision == self.document.revision()
                            && snapshot.configuration_generation
                                == view.layout.configuration_generation()
                            && snapshot.coverage.contains_text_offset(focus_offset)
                    });
                    if cursor_is_materialized {
                        viewport_top
                    } else {
                        let focus_top =
                            view.layout
                                .hard_line_prefix_height(focus_line)
                                .map_err(LayoutError::from)?
                                .height()
                                .min(f64::from(f32::MAX)) as f32;
                        (focus_top - viewport_height / 2.0).max(0.0)
                    }
                }
                (
                    ImmediateLayoutIntent::PreserveViewport
                    | ImmediateLayoutIntent::PreserveViewportAndRevealCaret,
                    _,
                ) => viewport_top,
            }
        };
        let initial_layout =
            self.views[&view_id].layout.snapshot().is_none() && preserved_anchor.is_none();
        let (visible_start, visible_end) = {
            let view = self.views.get(&view_id).expect("view was validated above");
            // A width change resets offscreen heights to estimates. In prose,
            // one hard line can span many rows: those estimates would schedule
            // several screens of unnecessary reflow on every resize tick.
            // Seed work from the previously visible lines instead. This is
            // only a work hint; the extension loop below still requires exact
            // coverage at the new size before publishing the presentation.
            let previous_visible = view
                .layout
                .snapshot()
                .filter(|snapshot| {
                    intent == ImmediateLayoutIntent::PreserveViewport
                        && snapshot.document_id == self.document.id()
                        && snapshot.document_revision == document_revision
                        && (snapshot.viewport_width != view.layout.width()
                            || snapshot.viewport_height != viewport_height)
                })
                .and_then(|snapshot| {
                    let mut rows = snapshot.rows.iter().filter(|row| {
                        row.y + row.height() > viewport_top
                            && row.y < viewport_top + snapshot.viewport_height
                    });
                    let first = rows.next()?;
                    let last = rows.next_back().unwrap_or(first);
                    Some((first.hard_line_index, last.hard_line_index + 1))
                });
            let (start, end) = if initial_layout {
                // Unmeasured prose heights describe hard lines, not wrapped
                // screens. Start small and let the exact coverage loop extend
                // only as far as the first viewport needs. Speculation can fill
                // the neighboring pages after the first correct presentation.
                (
                    focus_line,
                    view.layout.step_visible_lines(focus_line, 4, true),
                )
            } else if let Some(previous) = previous_visible {
                previous
            } else {
                let start = view
                    .layout
                    .first_line_reaching_y(f64::from(requested_top))
                    .map_err(LayoutError::from)?
                    .unwrap_or(hard_line_count - 1);
                let bottom = requested_top + viewport_height.max(f32::EPSILON);
                let end = view
                    .layout
                    .hard_line_at_y(f64::from(bottom))
                    .map_err(LayoutError::from)?
                    .map_or(hard_line_count, |hit| hit.hard_line() + 1);
                (start, end)
            };
            (start.min(focus_line), end.max(focus_line + 1))
        };
        // Nothing is cached after a first layout or a Preview/Code switch:
        // lay out only what is visible and let speculation prepare the
        // neighboring screens afterwards.
        // Diff mode's collapsed context hides runs of zero height, which
        // overscan and growth cross without counting.
        let layout = &self.views[&view_id].layout;
        let overscan = if initial_layout || fresh_projection {
            0
        } else {
            layout
                .visible_line_count(visible_start..visible_end)
                .max(MIN_OVERSCAN_LINES)
        };
        let mut start = layout.step_visible_lines(visible_start, overscan, false);
        let mut end = layout.step_visible_lines(visible_end.min(hard_line_count), overscan, true);
        if let Some((anchor, active)) = visual_block_endpoints {
            let anchor_line = self
                .document
                .projection()
                .presentation_line_at_offset(anchor)
                .ok_or(LayoutError::InvalidTextOffset(anchor))?;
            let active_line = self
                .document
                .projection()
                .presentation_line_at_offset(active)
                .ok_or(LayoutError::InvalidTextOffset(active))?;
            start = start.min(anchor_line.min(active_line));
            end = end.max(anchor_line.max(active_line).saturating_add(1));
        }
        let mut next_requested_top = requested_top;

        loop {
            // A band stops at a giant line that fills its viewport, so an
            // estimated height above the focus can leave the focus line out.
            // Start after the last such line and add its tail in slices.
            let sliced_line = {
                let view = &self.views[&view_id];
                let requirements = inspect_layout_provider(&view.engine);
                (start..focus_line).rev().find(|&line| {
                    self.document
                        .projection()
                        .presentation_line_range(line)
                        .is_some_and(|range| {
                            self.lays_out_in_slices(&view.layout, requirements, line, &range)
                        })
                })
            };
            let band_start = sliced_line.map_or(start, |line| line + 1);
            let mut region = ViewportLayoutRegion::new(
                band_start..end,
                next_requested_top,
                viewport_height.max(f32::EPSILON),
            )?;
            if intent != ImmediateLayoutIntent::RevealCaret {
                region = region.with_horizontal_anchor(focus_offset);
            }
            let region = LayoutJobRegion::Viewport(if allow_automatic_horizontal_focus {
                region
            } else {
                region.without_automatic_horizontal_focus()
            });
            let request = self.prepare_view_layout_job(
                view_id,
                LayoutJobPriority::ChangedVisibleRows,
                region,
                LayoutCancellationToken::new(),
            )?;
            let candidate = {
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("view remains attached during serial layout");
                compute_layout_job(&mut view.engine, &request, view.immediate_layout_context)?
            };
            let candidate = if sliced_line.is_some() {
                viewport::include_preceding_rows(
                    self,
                    view_id,
                    candidate,
                    viewport_height.max(f32::EPSILON),
                )?
            } else {
                candidate
            };
            self.install_view_layout_job(view_id, candidate)?;

            let (extend_before, extend_after) = {
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("view remains attached after layout installation");
                if intent != ImmediateLayoutIntent::RevealCaret {
                    view.viewport_anchor = preserved_anchor;
                    restore_viewport_anchor(view)?;
                } else {
                    // A distant caret needs a bounded band of its own. Its
                    // estimated acquisition origin does not position the view:
                    // reveal the exact row from the previous viewport.
                    view.layout.set_viewport_top(viewport_top)?;
                }
                if intent != ImmediateLayoutIntent::PreserveViewport {
                    viewport::reveal_presentation_caret_row(&self.document, view)?;
                }
                update_viewport_anchor(&self.document, view);
                viewport_extension_needed(view)
            };
            if !extend_before && !extend_after {
                return Ok(());
            }
            let layout = &self.views[&view_id].layout;
            let growth = layout.visible_line_count(start..end).max(1);
            let previous = start..end;
            if extend_before {
                start = layout.step_visible_lines(start, growth, false);
            }
            if extend_after {
                end = layout
                    .step_visible_lines(end, growth, true)
                    .min(hard_line_count);
            }
            if start == previous.start && end == previous.end {
                return Ok(());
            }
            next_requested_top = self
                .views
                .get(&view_id)
                .expect("view remains attached while extending layout")
                .layout
                .viewport_top();
        }
    }

    /// Whether visible layout must page through `line` in resumable slices:
    /// a wrapped giant hard line that is not retained whole and exact. A
    /// pre-rendered document's prepared giant lines take the ordinary path,
    /// which reuses their cached rows without shaping.
    pub(super) fn lays_out_in_slices(
        &self,
        layout: &ViewLayout,
        requirements: LayoutProviderRequirements,
        line: usize,
        range: &std::ops::Range<usize>,
    ) -> bool {
        layout.wrap()
            && range.len() > MAX_LONG_LINE_LAYOUT_SLICE_BYTES
            && !layout.regional_line_prepared_whole(
                self.document.id(),
                self.document.revision(),
                requirements,
                self.document.projection().presentation_line_count(),
                line,
            )
    }

    /// Reach a distant caret or viewport anchor by resuming exact wrap state.
    /// The first visit must discover preceding row boundaries, but each job
    /// captures at most one bounded text slice and only the final slice is
    /// published. Later visits start from the nearest validated checkpoint.
    fn materialize_long_line_focus(
        &mut self,
        view_id: ViewId,
        focus_offset: usize,
        focus_line: usize,
        intent: ImmediateLayoutIntent,
        preserved_anchor: Option<ViewportTextAnchor>,
    ) -> Result<bool, CoreError> {
        let line = self
            .document
            .projection()
            .presentation_line_range(focus_line)
            .ok_or(LayoutError::InvalidTextOffset(focus_offset))?;
        let (line_start, line_end) = (line.start, line.end);
        let view = self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?;
        let requirements = inspect_layout_provider(&view.engine);
        if !self.lays_out_in_slices(&view.layout, requirements, focus_line, &line) {
            return Ok(false);
        }
        let (mut checkpoint, top, height) = {
            let view = self
                .views
                .get_mut(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            view.long_line_checkpoints
                .discard_stale(&self.document, &view.layout, requirements);
            let mut checkpoint = view
                .long_line_checkpoints
                .before(line_start..line_end, focus_offset);
            if let Some(current) = &checkpoint {
                // Retain enough of the preceding slice to paint the viewport
                // when the editing row falls just after a checkpoint boundary.
                checkpoint = view.long_line_checkpoints.before_height(
                    line_start..line_end,
                    (current.completed_height() - view.layout.height()).max(0.0),
                );
            }
            (
                checkpoint,
                view.layout.viewport_top(),
                view.layout.height().max(f32::EPSILON),
            )
        };
        let mut preceding_tail = None;
        loop {
            let work_start = checkpoint
                .as_ref()
                .map_or(line_start, LongLineLayoutCheckpoint::next_text_offset);
            let viewport = match checkpoint.take() {
                Some(checkpoint) => {
                    ViewportLayoutRegion::resume_long_line(checkpoint, top, height)?
                }
                None => ViewportLayoutRegion::new(focus_line..focus_line + 1, top, height)?,
            };
            let request = self.prepare_view_layout_job(
                view_id,
                LayoutJobPriority::ChangedVisibleRows,
                LayoutJobRegion::Viewport(viewport),
                LayoutCancellationToken::new(),
            )?;
            let mut candidate = {
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("layout view remains attached");
                compute_layout_job(&mut view.engine, &request, view.immediate_layout_context)?
            };
            let coverage = candidate.regional_snapshot().lines()[0].text_coverage();
            if coverage.start <= focus_offset && focus_offset <= coverage.end {
                if let Some(preceding) = &preceding_tail {
                    let rows = candidate.regional_snapshot().lines()[0].rows();
                    let row = rows
                        .iter()
                        .find(|row| {
                            row.text_range.start <= focus_offset
                                && focus_offset <= row.text_range.end
                        })
                        .expect("focus lies in the candidate");
                    let view = &self.views[&view_id];
                    let desired_top = if intent != ImmediateLayoutIntent::RevealCaret {
                        preserved_anchor.map(|anchor| anchor.viewport_top(row))
                    } else {
                        None
                    }
                    .unwrap_or_else(|| {
                        let prefix = view
                            .layout
                            .hard_line_prefix_height(focus_line)
                            .expect("validated focus line")
                            .height() as f32;
                        view.layout.reveal_viewport_top(row, top - prefix)
                    });
                    if rows[0].y > desired_top {
                        require_joinable_configuration(&candidate, preceding)?;
                        candidate.prepend_long_line_slice(preceding);
                    }
                }
                let caret = self.views[&view_id].commands.cursor();
                let following_line = focus_line + 1;
                if intent == ImmediateLayoutIntent::PreserveViewportAndRevealCaret
                    && coverage.end < caret
                    && self
                        .document
                        .projection()
                        .presentation_line_range(following_line)
                        .is_some_and(|line| line.start <= caret && caret <= line.end)
                {
                    // Enter can split a giant paragraph. Preserve the saved
                    // row and shape the new paragraph's first bounded slice in
                    // the same published snapshot before revealing the caret.
                    // Subsequent typing still anchors the viewport in the old
                    // paragraph, so the caret need not remain at the new start.
                    let preceding = candidate.regional_snapshot().clone();
                    let request = self.prepare_view_layout_job(
                        view_id,
                        LayoutJobPriority::ChangedVisibleRows,
                        LayoutJobRegion::Viewport(ViewportLayoutRegion::new(
                            following_line..following_line + 1,
                            top,
                            height,
                        )?),
                        LayoutCancellationToken::new(),
                    )?;
                    let view = self.views.get_mut(&view_id).expect("validated edit view");
                    candidate = compute_layout_job(
                        &mut view.engine,
                        &request,
                        view.immediate_layout_context,
                    )?;
                    require_joinable_configuration(&candidate, &preceding)?;
                    candidate.prepend_adjacent_region(&preceding);
                }
                if intent != ImmediateLayoutIntent::RevealCaret {
                    if let Some(anchor) = preserved_anchor {
                        let relative_reference = candidate.regional_snapshot().lines()[0]
                            .rows()
                            .iter()
                            .find(|row| {
                                row.text_range.start <= focus_offset
                                    && focus_offset <= row.text_range.end
                            })
                            .map(|row| anchor.viewport_top(row));
                        if let Some(reference) = relative_reference {
                            let required = -reference;
                            if required > 0. {
                                candidate = viewport::include_preceding_rows(
                                    self, view_id, candidate, required,
                                )?;
                            }
                        }
                    }
                }
                loop {
                    let preceding = candidate.regional_snapshot().clone();
                    let continuation = candidate.next_long_line_checkpoint().cloned();
                    self.install_view_layout_job(view_id, candidate)?;
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("layout view remains attached");
                    if intent != ImmediateLayoutIntent::RevealCaret {
                        view.viewport_anchor = preserved_anchor;
                        restore_viewport_anchor(view)?;
                    }
                    if intent != ImmediateLayoutIntent::PreserveViewport {
                        viewport::reveal_presentation_caret_row(&self.document, view)?;
                    }
                    update_viewport_anchor(&self.document, view);
                    let top = view.layout.viewport_top();
                    let bottom = top + view.layout.height();
                    let snapshot = view.layout.snapshot().expect("installed long-line layout");
                    if snapshot
                        .coverage
                        .vertical_range()
                        .is_none_or(|coverage| bottom <= coverage.end)
                    {
                        break;
                    }
                    let region = if let Some(checkpoint) = continuation {
                        ViewportLayoutRegion::resume_long_line(checkpoint, top, height)?
                    } else {
                        let following = preceding.hard_lines().end;
                        if following >= self.document.projection().presentation_line_count() {
                            break;
                        }
                        ViewportLayoutRegion::new(following..following + 1, top, height)?
                    };
                    let same_line = region.long_line_checkpoint().is_some();
                    let request = self.prepare_view_layout_job(
                        view_id,
                        LayoutJobPriority::ChangedVisibleRows,
                        LayoutJobRegion::Viewport(region),
                        LayoutCancellationToken::new(),
                    )?;
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("validated editing view");
                    candidate = compute_layout_job(
                        &mut view.engine,
                        &request,
                        view.immediate_layout_context,
                    )?;
                    require_joinable_configuration(&candidate, &preceding)?;
                    if same_line {
                        candidate.prepend_long_line_slice(&preceding);
                    } else {
                        candidate.prepend_adjacent_region(&preceding);
                    }
                }
                return Ok(true);
            }
            let next = candidate
                .next_long_line_checkpoint()
                .cloned()
                .filter(|next| next.next_text_offset() > work_start)
                .ok_or(LayoutJobError::InvalidLongLineCheckpoint(
                    "continuation did not reach or advance toward the requested caret",
                ))?;
            let view = self
                .views
                .get_mut(&view_id)
                .expect("layout view remains attached");
            view.long_line_checkpoints
                .insert(&self.document, &view.layout, next.clone());
            candidate.retain_viewport_tail(preceding_tail.as_ref());
            preceding_tail = Some(candidate.regional_snapshot().clone());
            checkpoint = Some(next);
        }
    }

    /// Measure the terminal viewport backward by hard-line band. A trailing
    /// empty line must not cause an overscan job to capture a preceding giant
    /// paragraph in full; long bands use the same resumable chunks as caret
    /// navigation, and only their viewport tail is retained between chunks.
    fn materialize_document_end(
        &mut self,
        view_id: ViewId,
        staged_layout: &mut ViewLayout,
        requirements: LayoutProviderRequirements,
        immediate_layout_context: LayoutExecutionContext,
        horizontal_focus: Option<(usize, Option<f32>)>,
    ) -> Result<Vec<LongLineLayoutCheckpoint>, CoreError> {
        let count = self.document.projection().presentation_line_count();
        let height = staged_layout.height().max(f32::EPSILON);
        let mut following = None;
        let mut following_height = 0.0;
        let mut checkpoints = Vec::new();
        for line in (0..count).rev() {
            let range = self
                .document
                .projection()
                .presentation_line_range(line)
                .ok_or(LayoutError::InvalidTextOffset(
                    self.document.projection().text_tree().byte_len(),
                ))?;
            let long = self.lays_out_in_slices(staged_layout, requirements, line, &range);
            let mut checkpoint = if long {
                let view = self.views.get_mut(&view_id).expect("view was validated");
                view.long_line_checkpoints.discard_stale(
                    &self.document,
                    staged_layout,
                    requirements,
                );
                view.long_line_checkpoints
                    .before(range.clone(), range.end)
                    .and_then(|last| {
                        view.long_line_checkpoints.before_height(
                            range.clone(),
                            (last.completed_height() - height).max(0.0),
                        )
                    })
            } else {
                None
            };
            let mut chunk_tail = None;
            loop {
                let work_start = checkpoint
                    .as_ref()
                    .map_or(range.start, LongLineLayoutCheckpoint::next_text_offset);
                let region = match checkpoint.take() {
                    Some(checkpoint) => {
                        ViewportLayoutRegion::resume_long_line(checkpoint, f32::MAX, height)?
                    }
                    None => ViewportLayoutRegion::new(line..line + 1, f32::MAX, height)?,
                };
                let region = match horizontal_focus {
                    Some((offset, desired_x)) => region.with_horizontal_focus(offset, desired_x),
                    None => region,
                };
                let job_id = self.allocate_layout_job_id()?;
                let request = prepare_layout_job(
                    &self.document,
                    staged_layout,
                    requirements,
                    job_id,
                    LayoutJobPriority::NewlyExposedRows,
                    LayoutJobRegion::Viewport(region),
                    LayoutCancellationToken::new(),
                )?;
                let mut candidate = {
                    let view = self.views.get_mut(&view_id).expect("view remains attached");
                    compute_layout_job(&mut view.engine, &request, immediate_layout_context)?
                };
                let next = candidate.next_long_line_checkpoint().cloned();
                candidate.retain_viewport_tail(chunk_tail.as_ref());
                if let Some(next) = next {
                    if next.next_text_offset() <= work_start {
                        return Err(LayoutJobError::InvalidLongLineCheckpoint(
                            "document-end continuation did not advance",
                        )
                        .into());
                    }
                    chunk_tail = Some(candidate.regional_snapshot().clone());
                    checkpoints.push(next.clone());
                    if checkpoints.len() > 256 {
                        checkpoints.remove(0);
                    }
                    checkpoint = Some(next);
                    continue;
                }
                following_height += candidate.regional_snapshot().lines()[0].height();
                candidate.append_following_viewport_tail(following.as_ref());
                if following_height >= f64::from(height) || line == 0 {
                    install_layout_job(
                        staged_layout,
                        LayoutInstallTarget {
                            document_id: self.document.id(),
                            document_revision: self.document.revision(),
                            measurement_environment_id: requirements.measurement_environment_id,
                            metrics_generation: requirements.metrics_generation,
                        },
                        candidate,
                    )?;
                    staged_layout.set_viewport_top(f32::MAX)?;
                    return Ok(checkpoints);
                }
                following = Some(candidate.regional_snapshot().clone());
                break;
            }
        }
        unreachable!("a formatted document always has one hard line")
    }

    /// Finite scrolling inside a giant wrapped hard line resumes the same
    /// bounded checkpoints as caret reveal. Only disposable staged geometry
    /// changes here; the caller validates and publishes the final viewport.
    fn materialize_long_line_requested_viewport(
        &mut self,
        view_id: ViewId,
        staged_layout: &mut ViewLayout,
        requirements: LayoutProviderRequirements,
        context: LayoutExecutionContext,
        target_line: usize,
        offset: f64,
        requested_top: f32,
        horizontal_focus: Option<(usize, Option<f32>)>,
        past_estimated_end: bool,
    ) -> Result<Option<Vec<LongLineLayoutCheckpoint>>, CoreError> {
        let projection = self.document.projection();
        let count = projection.presentation_line_count();
        let range = projection.presentation_line_range(target_line).ok_or(
            LayoutError::InvalidTextOffset(projection.text_tree().byte_len()),
        )?;
        if !self.lays_out_in_slices(staged_layout, requirements, target_line, &range) {
            return Ok(None);
        }
        let height = staged_layout.height().max(f32::EPSILON);
        let mut checkpoint = {
            let view = self
                .views
                .get_mut(&view_id)
                .expect("validated scrolling view");
            view.long_line_checkpoints
                .discard_stale(&self.document, staged_layout, requirements);
            view.long_line_checkpoints
                .before_height(range, (offset as f32 - height).max(0.))
        };
        let mut line = target_line;
        let mut preceding: Option<crate::layout::RegionalLayoutSnapshot> = None;
        let mut checkpoints = Vec::new();
        loop {
            let target_prefix = staged_layout
                .hard_line_prefix_height(target_line)
                .map_err(LayoutError::from)?
                .height();
            let target_height = staged_layout
                .hard_line_range_height(target_line..target_line + 1)
                .map_err(LayoutError::from)?;
            let effective_offset = if target_height.is_exact() {
                offset.min(target_height.height())
            } else {
                offset
            };
            let top = if staged_layout.has_shared_scroll_range() {
                requested_top
            } else {
                (target_prefix + effective_offset).min(f64::from(f32::MAX)) as f32
            };
            let line_prefix = staged_layout
                .hard_line_prefix_height(line)
                .map_err(LayoutError::from)?
                .height() as f32;
            let relative_top = top - line_prefix;
            let work_start = checkpoint
                .as_ref()
                .map(LongLineLayoutCheckpoint::next_text_offset);
            let region = match checkpoint.take() {
                Some(checkpoint) => {
                    ViewportLayoutRegion::resume_long_line(checkpoint, top, height)?
                }
                None => ViewportLayoutRegion::new(line..line + 1, top, height)?,
            };
            let region = match horizontal_focus {
                Some((offset, desired_x)) => region.with_horizontal_focus(offset, desired_x),
                None => region,
            };
            let job = self.allocate_layout_job_id()?;
            let request = prepare_layout_job(
                &self.document,
                staged_layout,
                requirements,
                job,
                LayoutJobPriority::NewlyExposedRows,
                LayoutJobRegion::Viewport(region),
                LayoutCancellationToken::new(),
            )?;
            let mut candidate = {
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("scrolling view remains attached");
                compute_layout_job(&mut view.engine, &request, context)?
            };
            let next = candidate.next_long_line_checkpoint().cloned();
            if let Some(next) = &next {
                let start = work_start.unwrap_or(
                    candidate.regional_snapshot().lines()[0]
                        .hard_line_range()
                        .start,
                );
                if next.next_text_offset() <= start {
                    return Err(LayoutJobError::InvalidLongLineCheckpoint(
                        "finite-scroll continuation did not advance",
                    )
                    .into());
                }
                checkpoints.push(next.clone());
                if checkpoints.len() > 256 {
                    checkpoints.remove(0);
                }
            }
            let current = &candidate.regional_snapshot().lines()[0];
            let ends_before_target = current
                .rows()
                .last()
                .is_some_and(|row| row.y + row.height() < relative_top);
            let reaches_end = next.is_none()
                && line + 1 == count
                && current
                    .rows()
                    .last()
                    .is_some_and(|row| row.y + row.height() < relative_top + height);
            if past_estimated_end && reaches_end {
                // The request lies beyond the measured end, so it shows the
                // document end exactly as document-end materialization would.
                if current
                    .rows()
                    .last()
                    .is_some_and(|row| row.y + row.height() < height)
                {
                    return Ok(None);
                }
                candidate.retain_viewport_tail(preceding.as_ref().filter(|previous| {
                    previous.lines().len() == 1 && previous.hard_lines().end == line + 1
                }));
                install_layout_job(
                    staged_layout,
                    LayoutInstallTarget {
                        document_id: self.document.id(),
                        document_revision: self.document.revision(),
                        measurement_environment_id: requirements.measurement_environment_id,
                        metrics_generation: requirements.metrics_generation,
                    },
                    candidate,
                )?;
                staged_layout.set_viewport_top(if staged_layout.has_shared_scroll_range() {
                    requested_top
                } else {
                    f32::MAX
                })?;
                return Ok(Some(checkpoints));
            }
            if ends_before_target && next.is_some() {
                candidate.retain_viewport_tail(preceding.as_ref().filter(|previous| {
                    previous.lines().len() == 1 && previous.hard_lines().end == line + 1
                }));
                preceding = Some(candidate.regional_snapshot().clone());
                checkpoint = next;
                continue;
            }
            if let Some(previous) = &preceding {
                if previous.hard_lines().end == line + 1 {
                    candidate.prepend_long_line_slice_in_range(
                        previous,
                        relative_top..relative_top + height,
                    );
                } else {
                    candidate.prepend_adjacent_region(previous);
                }
            }
            let retained = candidate.regional_snapshot().clone();
            install_layout_job(
                staged_layout,
                LayoutInstallTarget {
                    document_id: self.document.id(),
                    document_revision: self.document.revision(),
                    measurement_environment_id: requirements.measurement_environment_id,
                    metrics_generation: requirements.metrics_generation,
                },
                candidate,
            )?;
            let target_prefix = staged_layout
                .hard_line_prefix_height(target_line)
                .map_err(LayoutError::from)?
                .height();
            let target_height = staged_layout
                .hard_line_range_height(target_line..target_line + 1)
                .map_err(LayoutError::from)?;
            let effective_offset = if target_height.is_exact() {
                offset.min(target_height.height())
            } else {
                offset
            };
            let top = if staged_layout.has_shared_scroll_range() {
                requested_top
            } else {
                (target_prefix + effective_offset).min(f64::from(f32::MAX)) as f32
            };
            staged_layout.set_viewport_top(top)?;
            let snapshot = staged_layout.snapshot().ok_or(LayoutError::NoRows)?;
            let missing = snapshot.missing_viewport_edges(staged_layout.viewport_top(), height);
            if !missing.0 && !missing.1 {
                return Ok(Some(checkpoints));
            }
            if missing.0 {
                return Err(LayoutError::OutsideMaterializedCoverage.into());
            }
            preceding = Some(retained);
            if let Some(next) = next {
                checkpoint = Some(next);
            } else {
                line += 1;
                if line >= count {
                    return Ok(Some(checkpoints));
                }
            }
        }
    }

    /// Stage and atomically install the exact local layout needed for an
    /// absolute vertical presentation request. The requested y is first
    /// resolved through the compact height index. Its hard line and within-line
    /// offset then act as the refinement anchor, so discovering different
    /// heights in the local overscan cannot strand the viewport on neighboring
    /// text. Unknown heights before that neighborhood remain estimates.
    fn materialize_requested_viewport(
        &mut self,
        view_id: ViewId,
        left: f32,
        requested_top: f32,
    ) -> Result<(), CoreError> {
        self.materialize_requested_viewport_with_focus(view_id, left, requested_top, None)
    }

    /// A resize preserves a caret that was already on screen. Explicit scrolling
    /// passes no focus so it can freely move away from the insertion location.
    fn materialize_requested_viewport_with_focus(
        &mut self,
        view_id: ViewId,
        left: f32,
        requested_top: f32,
        horizontal_focus: Option<(usize, Option<f32>)>,
    ) -> Result<(), CoreError> {
        self.with_view_focus(view_id, |core| {
            core.materialize_requested_viewport_focused(
                view_id,
                left,
                requested_top,
                horizontal_focus,
            )
        })
    }

    fn materialize_requested_viewport_focused(
        &mut self,
        view_id: ViewId,
        left: f32,
        requested_top: f32,
        horizontal_focus: Option<(usize, Option<f32>)>,
    ) -> Result<(), CoreError> {
        // A wheel tick usually stays inside the already materialized overscan.
        // Reuse that exact document-coordinate geometry without cloning caches,
        // publishing another layout revision or cancelling its background job.
        let already_covered = {
            let view = self
                .views
                .get(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            let requirements = inspect_layout_provider(&view.engine);
            current_snapshot_for_layout(&self.document, &view.layout, requirements).is_some_and(
                |snapshot| {
                    !snapshot.has_horizontal_materialization()
                        && snapshot.missing_viewport_edges(
                            snapshot.clamp_viewport_top(requested_top, view.layout.height()),
                            view.layout.height(),
                        ) == (false, false)
                },
            )
        };
        if already_covered {
            let view = self.views.get_mut(&view_id).expect("view was validated");
            view.layout.set_viewport_top(requested_top.max(0.0))?;
            view.layout.set_viewport_left(left)?;
            update_viewport_anchor(&self.document, view);
            return Ok(());
        }
        // Keep the content location resolved from the caller's geometry even
        // if a retry retires exact heights and replaces them with estimates.
        // None is the explicit end-of-document refinement intent.
        let layout = &self
            .views
            .get(&view_id)
            .ok_or(CoreError::UnknownView(view_id))?
            .layout;
        let y = f64::from(requested_top.max(0.0));
        let mut target_hit = layout.hard_line_at_y(y).map_err(LayoutError::from)?;
        if target_hit.is_none() {
            if let Some(line) = layout.first_line_reaching_y(y).map_err(LayoutError::from)? {
                let top = layout
                    .hard_line_prefix_height(line)
                    .map_err(LayoutError::from)?
                    .height();
                target_hit = layout.hard_line_at_y(top).map_err(LayoutError::from)?;
            }
        }
        // Resolving newly exposed text can register a fallback font and retire
        // metrics while the disposable viewport is being shaped. Rebuild only
        // that staged viewport; the scroll has not been published, so neither
        // axis, anchors, nor command/source state is applied twice. Persistent
        // invalidation and unrelated provider failures must still terminate.
        for attempt in 0..3 {
            let before = self.layout_provider_requirements(view_id)?;
            let result = self.materialize_requested_viewport_once(
                view_id,
                left,
                requested_top,
                target_hit,
                horizontal_focus,
            );
            if result.is_ok() || attempt == 2 {
                return result;
            }
            let after = self.layout_provider_requirements(view_id)?;
            if before.metrics_generation == after.metrics_generation
                || before.measurement_environment_id != after.measurement_environment_id
                || before.threading != after.threading
            {
                return result;
            }
        }
        unreachable!("bounded viewport retry always returns")
    }

    fn materialize_requested_viewport_once(
        &mut self,
        view_id: ViewId,
        left: f32,
        requested_top: f32,
        target_hit: Option<crate::layout::HardLineHeightHit>,
        horizontal_focus: Option<(usize, Option<f32>)>,
    ) -> Result<(), CoreError> {
        const MIN_OVERSCAN_LINES: usize = 8;

        let hard_line_count = self.document.projection().presentation_line_count();
        let document_revision = self.document.revision();
        let (mut staged_layout, requirements, immediate_layout_context, metrics_changed) = {
            let view = self
                .views
                .get(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            let requirements = inspect_layout_provider(&view.engine);
            (
                view.layout.clone(),
                requirements,
                view.immediate_layout_context,
                view.observed_metrics_generation != requirements.metrics_generation,
            )
        };
        let dependency_changed = !staged_layout.height_metrics_match(
            requirements.measurement_environment_id,
            requirements.metrics_generation,
        ) && staged_layout.snapshot().is_some_and(|snapshot| {
            snapshot.measurement_environment_id != requirements.measurement_environment_id
                || snapshot.metrics_generation != requirements.metrics_generation
        });
        if metrics_changed || dependency_changed {
            staged_layout.invalidate_text_metrics();
        }
        let document_is_stale = staged_layout.snapshot().is_some_and(|snapshot| {
            snapshot.document_id != self.document.id()
                || snapshot.document_revision != document_revision
        });
        let rebased = staged_layout.is_rebased_to(document_revision);
        staged_layout
            .synchronize_document_hard_line_count(hard_line_count, document_is_stale && !rebased)
            .map_err(LayoutError::from)?;

        // Horizontal materialization uses the requested origin during capture;
        // publication remains atomic with the staged vertical viewport.
        staged_layout.set_viewport_left(left)?;

        let viewport_height = staged_layout.height().max(f32::EPSILON);
        let requested_top = requested_top.max(0.0);
        let target_line = target_hit.map_or(hard_line_count - 1, |hit| hit.hard_line());
        let target_line_top = match target_hit {
            Some(hit) => hit.line_top(),
            None => staged_layout
                .hard_line_prefix_height(target_line)
                .map_err(LayoutError::from)?
                .height(),
        };
        let offset_from_target_line = (f64::from(requested_top) - target_line_top).max(0.0);

        let mut new_checkpoints;
        // Past the estimated extent, a sliced final line resumes from its
        // nearest checkpoint instead of wrapping everything to the line end:
        // its estimated height is only a placeholder until measured.
        let long_last_line = if target_hit.is_none() {
            self.materialize_long_line_requested_viewport(
                view_id,
                &mut staged_layout,
                requirements,
                immediate_layout_context,
                target_line,
                offset_from_target_line,
                requested_top,
                horizontal_focus,
                true,
            )?
        } else {
            None
        };
        if let Some(checkpoints) = long_last_line {
            new_checkpoints = checkpoints;
        } else if target_hit.is_none() {
            new_checkpoints = self.materialize_document_end(
                view_id,
                &mut staged_layout,
                requirements,
                immediate_layout_context,
                horizontal_focus,
            )?;
            if staged_layout.has_shared_scroll_range() {
                staged_layout.set_viewport_top(requested_top)?;
            }
        } else if let Some(checkpoints) = self.materialize_long_line_requested_viewport(
            view_id,
            &mut staged_layout,
            requirements,
            immediate_layout_context,
            target_line,
            offset_from_target_line,
            requested_top,
            horizontal_focus,
            false,
        )? {
            new_checkpoints = checkpoints;
        } else {
            let estimated_line_top = staged_layout
                .hard_line_prefix_height(target_line)
                .map_err(LayoutError::from)?
                .height();
            let estimated_target_top =
                (estimated_line_top + offset_from_target_line).min(f64::from(f32::MAX)) as f32;
            // A metric retry can replace a tall wrapped line with a short
            // estimate. Its retained within-line offset still belongs to that
            // line, not to hundreds of later estimated lines. Bound only the
            // interval estimate; shaping retains the full requested offset.
            let estimated_line_height = staged_layout
                .hard_line_range_height(target_line..target_line + 1)
                .map_err(LayoutError::from)?
                .height();
            let estimated_visible_bottom = estimated_line_top
                + offset_from_target_line.min(estimated_line_height)
                + f64::from(viewport_height);
            let visible_end = staged_layout
                .hard_line_at_y(estimated_visible_bottom)
                .map_err(LayoutError::from)?
                .map_or(hard_line_count, |hit| hit.hard_line().saturating_add(1));
            let visible_start = staged_layout
                .first_line_reaching_y(f64::from(estimated_target_top))
                .map_err(LayoutError::from)?
                .unwrap_or(target_line)
                .min(target_line);
            let visible_end = visible_end.max(target_line.saturating_add(1));
            let overscan = staged_layout
                .visible_line_count(visible_start..visible_end)
                .max(MIN_OVERSCAN_LINES);
            let mut start = staged_layout.step_visible_lines(visible_start, overscan, false);
            let mut end =
                staged_layout.step_visible_lines(visible_end.min(hard_line_count), overscan, true);
            let mut next_requested_top = estimated_target_top;

            loop {
                let region =
                    ViewportLayoutRegion::new(start..end, next_requested_top, viewport_height)?;
                let region = LayoutJobRegion::Viewport(match horizontal_focus {
                    Some((offset, desired_x)) => region.with_horizontal_focus(offset, desired_x),
                    None => region,
                });
                let job_id = self.allocate_layout_job_id()?;
                let mut request = prepare_layout_job(
                    &self.document,
                    &mut staged_layout,
                    requirements,
                    job_id,
                    LayoutJobPriority::NewlyExposedRows,
                    region,
                    LayoutCancellationToken::new(),
                )?;
                let mut candidate = {
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("view remains attached during serial layout");
                    request.capture_wrap_checkpoints(
                        &self.document,
                        &staged_layout,
                        &view.long_line_checkpoints,
                    );
                    compute_layout_job(&mut view.engine, &request, immediate_layout_context)?
                };
                new_checkpoints = candidate.take_streamed_checkpoints();
                install_layout_job(
                    &mut staged_layout,
                    LayoutInstallTarget {
                        document_id: self.document.id(),
                        document_revision,
                        measurement_environment_id: requirements.measurement_environment_id,
                        metrics_generation: requirements.metrics_generation,
                    },
                    candidate,
                )?;

                let refined_line_top = staged_layout
                    .hard_line_prefix_height(target_line)
                    .map_err(LayoutError::from)?
                    .height();
                let refined_line_height = staged_layout
                    .hard_line_range_height(target_line..target_line + 1)
                    .map_err(LayoutError::from)?
                    .height();
                let anchored_top =
                    refined_line_top + offset_from_target_line.min(refined_line_height);
                let top = if staged_layout.has_shared_scroll_range() {
                    requested_top
                } else {
                    anchored_top.min(f64::from(f32::MAX)) as f32
                };
                staged_layout.set_viewport_top(top)?;

                let (extend_before, extend_after) =
                    viewport_layout_extension_needed(&staged_layout);
                if !extend_before && !extend_after {
                    break;
                }
                let growth = staged_layout.visible_line_count(start..end).max(1);
                let previous = start..end;
                if extend_before {
                    start = staged_layout.step_visible_lines(start, growth, false);
                }
                if extend_after {
                    end = staged_layout
                        .step_visible_lines(end, growth, true)
                        .min(hard_line_count);
                }
                if start == previous.start && end == previous.end {
                    break;
                }
                next_requested_top = staged_layout.viewport_top();
            }
        }

        staged_layout.set_viewport_left(left)?;
        let actual_requirements = {
            let view = self
                .views
                .get(&view_id)
                .expect("view remains attached before atomic layout publication");
            inspect_layout_provider(&view.engine)
        };
        if actual_requirements.threading != requirements.threading {
            return Err(CoreError::LayoutJob(
                LayoutJobError::ProviderThreadingChanged {
                    expected: requirements.threading,
                    actual: actual_requirements.threading,
                },
            ));
        }
        if actual_requirements.measurement_environment_id != requirements.measurement_environment_id
        {
            return Err(CoreError::LayoutJob(
                LayoutJobError::WrongMeasurementEnvironment {
                    expected: requirements.measurement_environment_id,
                    actual: actual_requirements.measurement_environment_id,
                },
            ));
        }
        if actual_requirements.metrics_generation != requirements.metrics_generation {
            return Err(CoreError::LayoutJob(LayoutJobError::StaleMetrics {
                expected: requirements.metrics_generation,
                actual: actual_requirements.metrics_generation,
            }));
        }

        let view = self
            .views
            .get_mut(&view_id)
            .expect("view remains attached for atomic layout publication");
        if let Some(active) = view.active_layout_work.take() {
            active.cancellation.cancel();
        }
        view.layout = staged_layout;
        cancel_obsolete_layout_work(view, document_revision, requirements);
        for checkpoint in new_checkpoints {
            view.long_line_checkpoints
                .insert(&self.document, &view.layout, checkpoint);
        }
        view.observed_metrics_generation = requirements.metrics_generation;
        update_viewport_anchor(&self.document, view);
        Ok(())
    }

    fn ensure_command_layout(
        &mut self,
        view_id: ViewId,
        intent: ImmediateLayoutIntent,
        target_geometry_only: bool,
    ) -> Result<bool, CoreError> {
        let document_revision = self.document.revision();
        let needs_layout = {
            let view = self
                .views
                .get_mut(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            let metrics_changed = refresh_observed_metrics(view);
            let requirements = inspect_layout_provider(&view.engine);
            cancel_obsolete_layout_work(view, document_revision, requirements);
            let cursor = view.commands.cursor();
            let visual_block_endpoints = view.commands.active_visual_block_endpoint_offsets();
            let top = view.layout.viewport_top();
            metrics_changed
                || view.layout.snapshot().is_none_or(|snapshot| {
                    snapshot.document_id != self.document.id()
                        || snapshot.document_revision != self.document.revision()
                        || snapshot.configuration_generation
                            != view.layout.configuration_generation()
                        || snapshot.measurement_environment_id
                            != requirements.measurement_environment_id
                        || snapshot.metrics_generation != requirements.metrics_generation
                        || (!target_geometry_only
                            && intent != ImmediateLayoutIntent::PreserveViewport
                            && (!snapshot.coverage.contains_text_offset(cursor)
                                || !snapshot.horizontal_text_is_materialized(cursor)))
                        || visual_block_endpoints.is_some_and(|(anchor, active)| {
                            !snapshot.coverage.contains_text_offset(anchor)
                                || !snapshot.coverage.contains_text_offset(active)
                        })
                        || (!target_geometry_only
                            && snapshot.missing_viewport_edges(top, view.layout.height())
                                != (false, false))
                })
        };
        if needs_layout {
            // Rebuilding only the viewport can leave a scrolled-away caret
            // outside the new snapshot too. Caret-relative commands need its
            // row; viewport-relative commands need their original viewport.
            self.materialize_immediate_viewport(view_id, intent)?;
        }
        Ok(needs_layout)
    }

    fn record_presentation_error(&mut self, view_id: ViewId, error: CoreError) {
        let layout_error = match error {
            CoreError::Layout(error) => Some(error),
            CoreError::LayoutJob(LayoutJobError::Layout(error)) => Some(error),
            _ => None,
        };
        if let (Some(view), Some(error)) = (self.views.get_mut(&view_id), layout_error) {
            view.layout.record_error(error);
        }
    }

    fn rebase_viewport_anchors(&mut self, acting: &PositionMap) -> Result<(), CoreError> {
        let previous_focus = self.document.focus();
        let ids = self.views.keys().copied().collect::<Vec<_>>();
        for id in ids {
            // Each view follows its own lineage's transition, under its own
            // presentation.
            let from = self.views[&id]
                .layout
                .snapshot()
                .map(|snapshot| snapshot.document_revision)
                .or_else(|| {
                    self.views[&id]
                        .viewport_anchor
                        .map(|anchor| anchor.anchor.revision())
                })
                .unwrap_or_else(|| acting.source_revision());
            let map = &self.view_transition(id, acting, from);
            self.focus_view(id);
            let local_change = (map.source_revision() != map.target_revision())
                .then(|| {
                    self.document
                        .layout_change_between(map.source_revision(), map.target_revision())
                })
                .flatten();
            let view = self.views.get_mut(&id).expect("listed view");
            if map.source_revision() != map.target_revision() {
                // Only checkpoints current before the edit may be carried
                // across it.
                view.long_line_checkpoints
                    .retain_current_configuration(&view.layout);
                if let Some(edit) = view.diff_edit_viewport.take() {
                    edit.continue_edit(view, map)?;
                }
                let change = document_layout_change(
                    &self.document,
                    &view.layout,
                    map,
                    local_change.as_ref(),
                );
                let indent_dirty = view
                    .layout
                    .synchronize_indent_projection(std::sync::Arc::new(
                        self.document.projection().clone(),
                    ));
                view.layout.rebase_document_change(&change);
                if self.document.format().is_code() {
                    if let Some(local) = &local_change {
                        view.syntax_wait.rebase_visible_edit(map, local);
                    }
                }
                if let Some(typing) = &view.diff_typing_line {
                    typing.rebase(&self.document, &change, &mut view.layout);
                }
                if !indent_dirty.is_empty()
                    && view
                        .layout
                        .whitespace_presentation()
                        .align_indents_to_previous_line
                {
                    // A line's alignment depends on preceding lines, so an
                    // edit leaves its own line's alignment unchanged; the
                    // rebase below verifies that line's text before each
                    // checkpoint. Only checkpoints in following lines whose
                    // alignment can change are retired.
                    // A history move is not one bounded change, but its map
                    // still names the first changed offset.
                    let edited_start = match &change {
                        DocumentLayoutChange::Local { new_hull, .. } => Some(new_hull.start),
                        DocumentLayoutChange::Full => {
                            map.replacements().map(|(_, new)| new.start).min()
                        }
                    };
                    let edited_line = edited_start.and_then(|start| {
                        self.document
                            .projection()
                            .presentation_line_at_offset(start)
                    });
                    if edited_line == Some(indent_dirty.start) {
                        view.long_line_checkpoints
                            .retire_lines(indent_dirty.start + 1..indent_dirty.end);
                    } else {
                        view.long_line_checkpoints = LongLineCheckpointCache::default();
                    }
                    view.layout.invalidate_geometry_lines(indent_dirty);
                }
                view.engine.rebase_document_change(&change);
            }
            view.long_line_checkpoints
                .rebase(&self.document, map, &view.layout);
            let Some(current) = view.viewport_anchor else {
                continue;
            };
            if current.anchor.revision() != map.source_revision() {
                view.viewport_anchor = None;
                continue;
            }
            view.viewport_anchor = match map.map_text_anchor(current.anchor)? {
                MappingOutcome::Exact(anchor)
                | MappingOutcome::Moved(anchor)
                | MappingOutcome::CollapsedByDeletion(anchor)
                | MappingOutcome::RecoveredFromProvenance(anchor) => {
                    Some(ViewportTextAnchor { anchor, ..current })
                }
                MappingOutcome::Ambiguous(_) | MappingOutcome::Unresolvable(_) => None,
            };
        }
        self.document.set_focus(previous_focus);
        Ok(())
    }

    fn materialize_views_after_document_change(
        &mut self,
        active: ViewId,
        active_intent: ImmediateLayoutIntent,
    ) {
        for view in self.views.values_mut() {
            // A structural edit in another view may remove a rectangle's
            // stable cell identities. Retire its fallback text extent before
            // exposing the new selection or painting the changed document.
            view.commands.retire_invalid_table_selection(&self.document);
        }
        let view_ids: Vec<_> = self.views.keys().copied().collect();
        for view_id in view_ids {
            // A source commit retires snapshot-bound completion queries and
            // their preview layouts before any new presentation is built.
            let _ = self.retire_stale_completion(view_id);
            let intent = if view_id == active {
                active_intent
            } else {
                ImmediateLayoutIntent::PreserveViewport
            };
            let view = &self.views[&view_id];
            let diff_anchor = view.viewport_anchor.filter(|_| {
                intent != ImmediateLayoutIntent::RevealCaret
                    && view
                        .layout
                        .awaits_live_diff(self.document.id(), self.document.revision())
            });
            let left = view.layout.viewport_left();
            if let Err(error) = self.materialize_immediate_viewport(view_id, intent) {
                self.record_presentation_error(view_id, error);
            }
            let view = self.views.get_mut(&view_id).expect("attached view");
            view.diff_edit_viewport = diff_anchor
                .and_then(|anchor| diff::DiffEditViewport::capture(view, anchor, left, intent));
        }
    }

    fn cancel_all_active_layout_work(&mut self) {
        for view in self.views.values_mut() {
            cancel_active_layout_work(view);
        }
    }

    /// Return the active revision-bound overlay for a view, if any.
    pub fn composition_overlay(
        &self,
        view: ViewId,
    ) -> Result<Option<CompositionOverlay>, CoreError> {
        self.focus_view(view);
        let view = self.views.get(&view).ok_or(CoreError::UnknownView(view))?;
        if let Some(session) = &view.composition {
            return session
                .overlay(&self.document)
                .map(Some)
                .map_err(CoreError::from);
        }
        view.completion
            .as_ref()
            .filter(|session| session.is_current(&self.document, &view.commands))
            .map(|session| session.overlay(&self.document).map_err(CoreError::from))
            .transpose()
            .map(Option::flatten)
    }

    /// Shape and wrap the active composition through the same provider and
    /// resolved style inputs as ordinary document layout. Only the affected
    /// hard lines and an already materialized viewport neighborhood are
    /// captured. Thus repeated marked-text updates do not flatten or lay out
    /// the complete document. The source-backed `ViewLayout` is cloned as
    /// disposable presentation state; publishing it cannot mutate source,
    /// history, commands, or the restorable base layout.
    fn materialize_composition_layout(
        &mut self,
        view_id: ViewId,
        reveal_selection: bool,
    ) -> Result<(), CoreError> {
        let (overlay, affinity, mut composed_layout, base_coverage, requested_top) = {
            let view = self
                .views
                .get(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            let overlay = self
                .composition_overlay(view_id)?
                .ok_or(CoreError::Composition(CompositionError::NoActiveSession))?;
            (
                overlay,
                view.commands.boundary_affinity(),
                view.layout.clone(),
                view.layout
                    .snapshot()
                    .map(|snapshot| snapshot.coverage.hard_lines()),
                view.layout.viewport_top(),
            )
        };

        let base_line_count = self.document.projection().presentation_line_count();
        let replaced = overlay.replacement_range();
        let affected_start = self
            .document
            .projection()
            .presentation_line_at_offset(replaced.start)
            .ok_or(LayoutError::InvalidTextOffset(replaced.start))?;
        let affected_end = self
            .document
            .projection()
            .presentation_line_at_offset(replaced.end)
            .ok_or(LayoutError::InvalidTextOffset(replaced.end))?
            .saturating_add(1)
            .min(base_line_count);
        let affected = affected_start..affected_end;
        let affected_line = self
            .document
            .projection()
            .presentation_line_range(affected_start)
            .ok_or(LayoutError::InvalidTextOffset(replaced.start))?;
        if affected.len() == 1
            && composed_layout.wrap()
            && affected_line.len() > MAX_LONG_LINE_LAYOUT_SLICE_BYTES
            && !overlay.marked_text().contains('\n')
        {
            return self.materialize_long_composition_layout(
                view_id,
                overlay,
                affinity,
                composed_layout,
                affected_line,
                affected_start,
                base_line_count,
                reveal_selection,
            );
        }
        let base_region = base_coverage
            .filter(|visible| ranges_touch(visible, &affected))
            .map_or_else(
                || affected.clone(),
                |visible| union_ranges(visible, &affected),
            );
        let base_text_start = self
            .document
            .projection()
            .presentation_line_range(base_region.start)
            .ok_or(LayoutError::InvalidTextOffset(replaced.start))?
            .start;
        let base_text_end = self
            .document
            .projection()
            .presentation_line_range(base_region.end - 1)
            .ok_or(LayoutError::InvalidTextOffset(replaced.end))?
            .end;
        let text_origin = overlay
            .overlay_offset_for_base_boundary(base_text_start, Association::BeforeInsertion)
            .ok_or(LayoutError::InvalidTextOffset(base_text_start))?;
        let text_end = overlay
            .overlay_offset_for_base_boundary(base_text_end, Association::AfterInsertion)
            .ok_or(LayoutError::InvalidTextOffset(base_text_end))?;
        let text = overlay
            .text_in_range(text_origin..text_end)
            .ok_or(LayoutError::InvalidTextOffset(text_end))?;
        let line_ranges = hard_line_ranges(&text, text_origin);
        let overlay_line_count = base_line_count - base_region.len() + line_ranges.len();
        let requested_end = base_region
            .start
            .checked_add(line_ranges.len())
            .ok_or(LayoutError::InvalidTextOffset(overlay.utf8_len()))?;
        if requested_end > overlay_line_count {
            return Err(LayoutError::MalformedMeasurement(
                "composition hard-line range exceeds the overlay",
            )
            .into());
        }
        let following_base_range = (base_region.end < base_line_count).then(|| {
            self.document
                .projection()
                .presentation_line_range(base_region.end)
                .expect("validated following presentation line")
        });
        let following_line_range = following_base_range
            .as_ref()
            .map(|range| map_base_range_to_overlay(&overlay, range))
            .transpose()?;
        if (requested_end < overlay_line_count) != following_line_range.is_some() {
            return Err(LayoutError::MalformedMeasurement(
                "composition regional layout has inconsistent following-line context",
            )
            .into());
        }

        let style_end = following_base_range
            .as_ref()
            .map(|range| {
                self.document
                    .projection()
                    .text_tree()
                    .next_grapheme_boundary(range.start)
                    .map(|next| next.unwrap_or(range.start).min(range.end))
            })
            .transpose()
            .map_err(DocumentError::FormattedTextStorage)?
            .unwrap_or(base_text_end);
        let styles = DocumentLayoutStyles::resolve_region_for_presentation(
            self.document.projection(),
            base_text_start..style_end,
            self.views[&view_id]
                .layout
                .presentation_overlays(self.document.id(), self.document.revision()),
            self.document.format(),
        )
        .map_err(LayoutError::from)?;
        let indent_marked_style = resolved_composition_shaping_style(
            &styles,
            overlay.replacement_range().start,
            overlay.base_utf8_len(),
            affinity,
        );
        let styles = composition_layout_styles(styles, &overlay, affinity)?;
        composed_layout
            .synchronize_document_hard_line_count(overlay_line_count, true)
            .map_err(LayoutError::from)?;
        let captured_view = composed_layout.capture_for_regional_layout_job(text_origin..text_end);
        let job_id = self.allocate_layout_job_id()?;
        if !composed_layout.begin_layout_job(job_id) {
            return Err(CoreError::IdentifierExhausted(
                CoreIdentifierKind::LayoutJob,
            ));
        }
        let cancellation = LayoutCancellationToken::new();
        let view = self
            .views
            .get_mut(&view_id)
            .expect("composition view remains attached during synchronous layout");
        if self.document.format().is_code()
            && composed_layout
                .whitespace_presentation()
                .align_indents_to_previous_line
        {
            view.engine.prepare_indent_composition(
                std::sync::Arc::new(self.document.projection().clone()),
                overlay.layout_text().clone(),
                overlay.replacement_range(),
                overlay.marked_text(),
                indent_marked_style.clone(),
                composed_layout.indent_index.clone(),
                composed_layout.whitespace_tabstop(),
            )?;
        }
        let region = view.engine.layout_hard_line_region_cancellable(
            self.document.id(),
            self.document.revision(),
            &text,
            text_origin,
            &line_ranges,
            base_region.start,
            overlay_line_count,
            overlay.utf8_len(),
            following_line_range,
            &styles,
            &captured_view,
            &cancellation,
        );
        let region = match region {
            Ok(region) => region,
            Err(LayoutComputationError::Layout(error)) => return Err(error.into()),
            Err(LayoutComputationError::Cancelled) => return Err(LayoutJobError::Cancelled.into()),
        };
        composed_layout.publish_layout_job_viewport(job_id, region, requested_top)?;
        viewport::restore_composition_viewport(
            &mut composed_layout,
            &overlay,
            view.viewport_anchor,
        )?;
        if reveal_selection {
            viewport::reveal_layout_row_at(
                &mut composed_layout,
                overlay.presentation_caret_offset(),
                BoundaryAffinity::Downstream,
            )?;
        }
        view.composition_layout = Some(composed_layout);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn materialize_long_composition_layout(
        &mut self,
        view_id: ViewId,
        overlay: CompositionOverlay,
        affinity: BoundaryAffinity,
        mut composed_layout: ViewLayout,
        base_range: std::ops::Range<usize>,
        line_index: usize,
        line_count: usize,
        reveal_selection: bool,
    ) -> Result<(), CoreError> {
        let replaced = overlay.replacement_range();
        let marked = overlay.marked_range();
        let full_range = base_range.start
            ..overlay
                .overlay_offset_for_base_boundary(base_range.end, Association::AfterInsertion)
                .ok_or(LayoutError::InvalidTextOffset(base_range.end))?;
        let tree = &overlay.layout_text().tree;
        let focus = overlay.presentation_caret_offset();
        let mut checkpoint = {
            let view = self
                .views
                .get_mut(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            let requirements = inspect_layout_provider(&view.engine);
            view.long_line_checkpoints
                .discard_stale(&self.document, &view.layout, requirements);
            view.long_line_checkpoints
                .before(
                    base_range.clone(),
                    replaced.start.saturating_sub(128).max(base_range.start),
                )
                .and_then(|checkpoint| {
                    checkpoint.for_unchanged_prefix(full_range.clone(), replaced.start)
                })
        };
        let to_base = |offset: usize, end: bool| {
            if offset <= marked.start {
                offset
            } else if offset < marked.end {
                if end {
                    replaced.end
                } else {
                    replaced.start
                }
            } else {
                replaced.end + offset - marked.end
            }
        };
        let cancellation = LayoutCancellationToken::new();
        loop {
            let work_start = checkpoint
                .as_ref()
                .map_or(full_range.start, LongLineLayoutCheckpoint::next_text_offset);
            let (work_end, capture) = crate::layout::capture_composition_range(
                tree,
                work_start,
                full_range.clone(),
                &composed_layout,
                checkpoint.as_ref(),
                &cancellation,
            )?;
            let stream_overflow = work_end - work_start > MAX_LONG_LINE_LAYOUT_SLICE_BYTES;
            let text = if stream_overflow {
                None
            } else {
                let text = tree
                    .slice(capture.clone())
                    .map_err(DocumentError::FormattedTextStorage)?;
                Some(text)
            };
            let indentation_tree = (checkpoint.is_none()
                && self.document.format().is_code()
                && composed_layout.wrap()
                && work_end < full_range.end)
                .then(|| tree.clone());
            let mut style_capture = if stream_overflow {
                capture.start..full_range.end
            } else {
                capture.clone()
            };
            if let Some(tree) = &indentation_tree {
                let indentation_end =
                    crate::layout::ascii_indentation_end(tree, full_range.clone(), &cancellation)?;
                style_capture.end = style_capture.end.max(indentation_end);
            }
            let following_base = ((work_end == full_range.end || stream_overflow)
                && line_index + 1 < line_count)
                .then(|| {
                    self.document
                        .projection()
                        .presentation_line_range(line_index + 1)
                        .unwrap()
                });
            let following = following_base
                .as_ref()
                .map(|range| map_base_range_to_overlay(&overlay, range))
                .transpose()?;
            let style_end = following_base
                .as_ref()
                .map(|range| {
                    self.document
                        .projection()
                        .text_tree()
                        .next_grapheme_boundary(range.start)
                        .map(|next| next.unwrap_or(range.start).min(range.end))
                })
                .transpose()
                .map_err(DocumentError::FormattedTextStorage)?
                .unwrap_or_else(|| to_base(style_capture.end, true));
            let styles = DocumentLayoutStyles::resolve_region_for_presentation(
                self.document.projection(),
                to_base(capture.start, false)..style_end,
                self.views[&view_id]
                    .layout
                    .presentation_overlays(self.document.id(), self.document.revision()),
                self.document.format(),
            )
            .map_err(LayoutError::from)?;
            let indent_marked_style = resolved_composition_shaping_style(
                &styles,
                overlay.replacement_range().start,
                overlay.base_utf8_len(),
                affinity,
            );
            let styles = composition_layout_styles(styles, &overlay, affinity)?;
            let mut captured_view = composed_layout.capture_for_regional_layout_job(style_capture);
            if stream_overflow {
                captured_view.set_horizontal_focus(focus);
            }
            let job_id = self.allocate_layout_job_id()?;
            if !composed_layout.begin_layout_job(job_id) {
                return Err(CoreError::IdentifierExhausted(
                    CoreIdentifierKind::LayoutJob,
                ));
            }
            let view = self
                .views
                .get_mut(&view_id)
                .ok_or(CoreError::UnknownView(view_id))?;
            if self.document.format().is_code()
                && composed_layout
                    .whitespace_presentation()
                    .align_indents_to_previous_line
            {
                view.engine.prepare_indent_composition(
                    std::sync::Arc::new(self.document.projection().clone()),
                    overlay.layout_text().clone(),
                    overlay.replacement_range(),
                    overlay.marked_text(),
                    indent_marked_style.clone(),
                    composed_layout.indent_index.clone(),
                    composed_layout.whitespace_tabstop(),
                )?;
            }
            let slice = crate::layout::HardLineLayoutSlice {
                indentation_tree,
                full_range: full_range.clone(),
                work_range: work_start..work_end,
                shaping_context_range: capture.clone(),
                hard_line_index: line_index,
                checkpoint,
            };
            let region = if stream_overflow {
                view.engine.layout_overflow_slice_cancellable(
                    self.document.id(),
                    self.document.revision(),
                    tree,
                    &slice,
                    line_count,
                    following,
                    &styles,
                    &captured_view,
                    &cancellation,
                )
            } else {
                view.engine.layout_hard_line_slices_cancellable(
                    self.document.id(),
                    self.document.revision(),
                    text.as_ref().expect("ordinary slices retain bounded text"),
                    capture.start,
                    &[slice],
                    line_count,
                    overlay.utf8_len(),
                    following,
                    &styles,
                    &captured_view,
                    &cancellation,
                )
            }
            .map_err(|error| match error {
                LayoutComputationError::Layout(error) => CoreError::Layout(error),
                LayoutComputationError::Cancelled => {
                    CoreError::LayoutJob(LayoutJobError::Cancelled)
                }
            })?;
            let coverage = region.lines()[0].text_coverage();
            if coverage.start <= focus && focus <= coverage.end {
                let top = composed_layout.viewport_top();
                composed_layout.publish_layout_job_viewport(job_id, region, top)?;
                viewport::restore_composition_viewport(
                    &mut composed_layout,
                    &overlay,
                    view.viewport_anchor,
                )?;
                if reveal_selection {
                    viewport::reveal_layout_row_at(
                        &mut composed_layout,
                        focus,
                        BoundaryAffinity::Downstream,
                    )?;
                }
                view.composition_layout = Some(composed_layout);
                return Ok(());
            }
            checkpoint = Some(
                region
                    .next_long_line_checkpoint()
                    .cloned()
                    .filter(|next| next.next_text_offset() > work_start)
                    .ok_or(LayoutJobError::InvalidLongLineCheckpoint(
                        "composition continuation did not advance toward its caret",
                    ))?,
            );
        }
    }

    fn rematerialize_active_composition(
        &mut self,
        view_id: ViewId,
        reveal_selection: bool,
    ) -> Result<(), CoreError> {
        self.refresh_completion_preview_policy(view_id)?;
        if self.views.get(&view_id).is_some_and(|view| {
            view.composition.is_some()
                || view
                    .completion
                    .as_ref()
                    .is_some_and(|session| session.has_inline_preview())
        }) {
            self.materialize_composition_layout(view_id, reveal_selection)?;
        }
        Ok(())
    }

    fn place_cursor(
        &mut self,
        view_id: ViewId,
        document_revision: Revision,
        text_offset: usize,
        affinity: BoundaryAffinity,
        extend_selection: bool,
        word_selection: bool,
        begin_pointer_gesture: bool,
        row_selection: Option<std::ops::Range<usize>>,
    ) -> Result<CoreOutcome, CoreError> {
        if document_revision != self.document.revision() {
            return Err(CoreError::Document(DocumentError::WrongSnapshot {
                expected: self.document.revision(),
                actual: document_revision,
            }));
        }
        self.document.text_point(text_offset)?;

        let keep_pointer_viewport = row_selection.is_some();
        let word = if keep_pointer_viewport {
            row_selection
        } else if word_selection {
            Some(CommandInterpreter::pointer_word_range(
                &self.document,
                text_offset,
            )?)
        } else {
            None
        };

        let mut composition_changes = Vec::new();
        if self
            .views
            .get(&view_id)
            .is_some_and(|view| view.composition.is_some())
        {
            let cancelled = self.handle_composition_event(view_id, CompositionEvent::Cancel)?;
            composition_changes.extend(cancelled.composition_changes);
        }

        // Pointer motion is an explicit Insert/Replace undo break. Capture the
        // final pre-motion caret from the view that owns the open unit before
        // moving the invoking view.
        self.finalize_open_edit_group(view_id)?;

        let commands = &mut self
            .views
            .get_mut(&view_id)
            .expect("view existence checked above")
            .commands;
        if let Some(word) = word {
            if keep_pointer_viewport {
                commands.select_pointer_row_range(&self.document, word, extend_selection);
            } else {
                commands.select_pointer_range(&self.document, word, extend_selection);
            }
        } else {
            let placed = commands.set_cursor_from_pointer(
                &self.document,
                text_offset,
                affinity,
                extend_selection,
            );
            debug_assert!(placed, "the boundary was validated before placement");
            if begin_pointer_gesture {
                commands.begin_pointer_gesture(&self.document);
            }
        }
        // Shift-click from one cell into another selects cells, as a drag does.
        if extend_selection && !keep_pointer_viewport {
            commands.promote_cross_cell_selection(&self.document);
        }

        // A gutter gesture already names an exact displayed row. Its complete
        // logical end may lie far outside horizontal materialization; selecting
        // it must neither scroll sideways nor shape its unseen text. Native
        // drag autoscroll supplies subsequent explicit viewport requests.
        if keep_pointer_viewport {
            return Ok(CoreOutcome {
                layout_changed: true,
                composition_changes,
                ..CoreOutcome::default()
            });
        }

        // An on-screen pointer move changes selection, not text geometry. Keep
        // the exact snapshot when its caret row and viewport are already fully
        // materialized. Distant/partial long-line destinations retain the normal
        // materialization path, including its checkpoint and viewport policy.
        self.poll_syntax();
        self.synchronize_whitespace(view_id)?;
        let opened_collapsed = self.open_collapsed_at_caret(view_id)?;
        let reuse_visible = !opened_collapsed && {
            let view = &self.views[&view_id];
            let requirements = inspect_layout_provider(&view.engine);
            current_snapshot_for_layout(&self.document, &view.layout, requirements).is_some_and(
                |snapshot| {
                    !snapshot.has_horizontal_materialization()
                        && viewport_extension_needed(view) == (false, false)
                        && viewport::capture_caret_baseline_anchor(&self.document, view)
                            .and_then(|anchor| viewport::anchor_geometry(snapshot, anchor).ok())
                            .is_some_and(|geometry| {
                                let bounds = snapshot.rows[geometry.row_index].reveal_bounds();
                                bounds.start >= view.layout.viewport_top()
                                    && bounds.end
                                        <= view.layout.viewport_top() + view.layout.height()
                            })
                },
            )
        };
        if reuse_visible {
            let view = self.views.get_mut(&view_id).expect("validated view");
            viewport::reveal_presentation_caret_row(&self.document, view)?;
            update_viewport_anchor(&self.document, view);
        } else {
            self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::RevealCaret)?;
        }
        Ok(CoreOutcome {
            command: None,
            document_changed: false,
            position_map: None,
            // Even if row geometry was reusable, the old and new caret and
            // selection regions need presentation invalidation.
            layout_changed: true,
            composition_changes,
        })
    }

    fn select_all(
        &mut self,
        view_id: ViewId,
        document: DocumentId,
        revision: Revision,
    ) -> Result<CoreOutcome, CoreError> {
        if document != self.document.id() {
            return Err(DocumentError::WrongDocument.into());
        }
        if revision != self.document.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: self.document.revision(),
                actual: revision,
            }
            .into());
        }
        let mut composition_changes = Vec::new();
        if self
            .views
            .get(&view_id)
            .is_some_and(|view| view.composition.is_some())
        {
            let cancelled = self.handle_composition_event(view_id, CompositionEvent::Cancel)?;
            composition_changes.extend(cancelled.composition_changes);
        }
        // The dedicated input intention is recordable and replayable without
        // depending on the original document's final visual row or byte length.
        let mut outcome =
            self.handle(view_id, CoreEvent::Input(InputEvent::Key(Key::SelectAll)))?;
        outcome.composition_changes.extend(composition_changes);
        Ok(outcome)
    }

    fn go_to_line(
        &mut self,
        view_id: ViewId,
        document: DocumentId,
        revision: Revision,
        line: u64,
    ) -> Result<CoreOutcome, CoreError> {
        if document != self.document.id() {
            return Err(DocumentError::WrongDocument.into());
        }
        if revision != self.document.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: self.document.revision(),
                actual: revision,
            }
            .into());
        }
        let mut composition_changes = Vec::new();
        if self.views[&view_id].composition.is_some() {
            let cancelled = self.handle_composition_event(view_id, CompositionEvent::Cancel)?;
            composition_changes.extend(cancelled.composition_changes);
        }
        self.finalize_open_edit_group(view_id)?;
        let command = self
            .views
            .get_mut(&view_id)
            .expect("view checked")
            .commands
            .go_to_line(&self.document, line);
        self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::RevealCaret)?;
        Ok(CoreOutcome {
            command: Some(command),
            layout_changed: true,
            composition_changes,
            ..CoreOutcome::default()
        })
    }

    fn validate_style_sheet_identity(
        &self,
        document: DocumentId,
        revision: Revision,
        style_sheet_revision: StyleSheetRevision,
    ) -> Result<(), CoreError> {
        if document != self.document.id() {
            return Err(CoreError::Document(DocumentError::WrongDocument));
        }
        if revision != self.document.revision() {
            return Err(CoreError::Document(DocumentError::WrongSnapshot {
                expected: self.document.revision(),
                actual: revision,
            }));
        }
        let actual_sheet_revision = self.document.projection().style_sheet().revision;
        if style_sheet_revision != actual_sheet_revision {
            return Err(CoreError::StaleStyleSheet {
                expected: style_sheet_revision,
                actual: actual_sheet_revision,
            });
        }
        Ok(())
    }

    fn validate_style_edit_group(
        &self,
        view_id: ViewId,
        group: StyleEditGroup,
    ) -> Result<(), CoreError> {
        if !self.views.contains_key(&view_id) {
            return Err(CoreError::UnknownView(view_id));
        }
        let Some(open) = self.style_edit_group.as_ref() else {
            return Err(CoreError::StyleEditGroup(
                StyleEditGroupError::NoActiveGroup,
            ));
        };
        if group.id != open.identity.id {
            return Err(CoreError::StyleEditGroup(StyleEditGroupError::WrongGroup {
                expected: open.identity.id,
                actual: group.id,
            }));
        }
        if view_id != open.identity.view {
            return Err(CoreError::StyleEditGroup(StyleEditGroupError::WrongOwner {
                expected: open.identity.view,
                actual: view_id,
            }));
        }
        if group.view != open.identity.view {
            return Err(CoreError::StyleEditGroup(StyleEditGroupError::WrongOwner {
                expected: open.identity.view,
                actual: group.view,
            }));
        }
        if group.document != open.identity.document {
            return Err(CoreError::StyleEditGroup(
                StyleEditGroupError::WrongDocument {
                    expected: open.identity.document,
                    actual: group.document,
                },
            ));
        }
        if group.begin_document_revision != open.identity.begin_document_revision
            || group.begin_style_sheet_revision != open.identity.begin_style_sheet_revision
            || self.document.edit_group_depth() == 0
            || self.document.edit_group_generation() != open.generation
        {
            return Err(CoreError::StyleEditGroup(
                StyleEditGroupError::IdentityMismatch,
            ));
        }
        Ok(())
    }

    /// Consume the active explicit style capability and close its document
    /// history group. The capability is taken before any fallible restoration
    /// work, and the model group is always closed: end/failure never rolls
    /// back or poisons the successfully committed prefix.
    fn finalize_style_edit_group(&mut self) -> Result<bool, CoreError> {
        let Some(open) = self.style_edit_group.take() else {
            return Ok(false);
        };
        let current = self.document.history_status().current;
        let restoration = if current != open.parent {
            match self.views.get(&open.identity.view) {
                Some(view) => match view.commands.capture_history_restoration(&self.document) {
                    Ok(after) => self
                        .document
                        .attach_history_restoration(
                            current.node,
                            HistoryRestoration::new(open.before, after),
                        )
                        .map_err(CoreError::from),
                    Err(error) => Err(CoreError::from(error)),
                },
                None => Err(CoreError::UnknownView(open.identity.view)),
            }
        } else {
            Ok(())
        };
        self.document.close_edit_group();
        restoration?;
        Ok(true)
    }

    /// Finalize the active Insert/Replace undo unit at a host-driven edit-group
    /// boundary. The unit's last cursor/mark restoration belongs to the view
    /// that opened it, even when a different view invokes the boundary.
    fn finalize_open_edit_group(&mut self, invoking_view: ViewId) -> Result<(), CoreError> {
        let owner = self.edit_group_owner.unwrap_or(invoking_view);
        if let Some(open) = self.edit_group_restoration.as_ref() {
            let current = self.document.history_status().current;
            if current != open.parent {
                let owner_view = self
                    .views
                    .get(&owner)
                    .ok_or(CoreError::UnknownView(owner))?;
                // Host boundaries such as Save answer for the buffer's default
                // projection, which can differ from the typing view (a Markdown
                // diff is literal). Its restoration must use its own lineage.
                let after = self.document.with_lineage_focus(
                    self.document.kind_for(owner_view.presentation),
                    |document| owner_view.commands.capture_history_restoration(document),
                )?;
                self.document.attach_history_restoration(
                    current.node,
                    HistoryRestoration::new(open.before.clone(), after),
                )?;
            }
        }
        if self.edit_group_owner.is_some() {
            self.document.close_edit_group();
        }
        self.edit_group_owner = None;
        self.edit_group_restoration = None;
        Ok(())
    }

    fn publish_pending_typing(
        &mut self,
        view_id: ViewId,
        mut candidate: CommandInterpreter,
    ) -> Result<CoreOutcome, CoreError> {
        let previous_cursor = self.views[&view_id].commands.cursor();
        let normal = self.views[&view_id].commands.mode() == Mode::Normal;
        let before = normal
            .then(|| {
                self.views[&view_id]
                    .commands
                    .capture_history_restoration(&self.document)
            })
            .transpose()?;
        if normal {
            self.finalize_open_edit_group(view_id)?;
        }
        let entered = candidate.begin_native_character_typing(&mut self.document);
        self.views.get_mut(&view_id).expect("view checked").commands = candidate;
        if let Some(before) = before {
            self.edit_group_owner = Some(view_id);
            self.edit_group_restoration = Some(OpenGroupRestoration {
                generation: self.document.edit_group_generation(),
                parent: self.document.history_status().current,
                before,
            });
        }
        let moved = self
            .views
            .get(&view_id)
            .expect("view checked")
            .commands
            .cursor()
            != previous_cursor;
        if moved {
            if let Err(error) =
                self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::RevealCaret)
            {
                self.record_presentation_error(view_id, error);
            }
        }
        Ok(CoreOutcome {
            layout_changed: moved || entered,
            ..CoreOutcome::default()
        })
    }

    /// An ordinary action supersedes an uninstalled syntax-only adjustment.
    /// Capture the displayed viewport while its source revision is still current.
    fn retire_syntax_baseline_anchors(&mut self) {
        for view in self.views.values_mut() {
            if view
                .viewport_anchor
                .is_some_and(|anchor| anchor.reference == ViewportAnchorReference::Baseline)
            {
                update_viewport_anchor(&self.document, view);
            }
        }
    }

    /// Prepare all controller images before a native transaction commits. The
    /// caller chooses ordinary or Markdown-view anchor association; every
    /// view must map successfully before any live controller is replaced.
    fn prepare_mapped_commands(
        &mut self,
        map: &PositionMap,
        capture_anchors: fn(
            &CommandInterpreter,
            &Document,
        )
            -> Result<crate::command::CommandPositionAnchors, DocumentError>,
    ) -> Result<BTreeMap<ViewId, CommandInterpreter>, CoreError> {
        let anchors = self.capture_view_anchors(
            self.views.keys().copied().collect::<Vec<_>>().into_iter(),
            capture_anchors,
        )?;
        let mut next_commands = self
            .views
            .iter()
            .map(|(id, view)| (*id, view.commands.clone()))
            .collect::<BTreeMap<_, _>>();
        // Views of another live lineage follow it, whose map exists only
        // once the transaction publishes.
        let (anchors, deferred): (Vec<_>, Vec<_>) = anchors
            .into_iter()
            .partition(|(_, captured)| captured.revision() == map.source_revision());
        self.deferred_follower_anchors = deferred;
        for (id, captured) in &anchors {
            let commands = next_commands
                .get_mut(id)
                .expect("captured view remains attached during serial dispatch");
            if !commands.apply_position_map(captured, map)? {
                return Err(CoreError::Position(PositionError::WrongSnapshot {
                    expected: self.document.revision(),
                    actual: captured.revision(),
                }));
            }
        }
        self.retire_syntax_baseline_anchors();
        Ok(next_commands)
    }

    /// Commit one prepared native edit as its own undo unit.
    ///
    /// Preparation happened before any open Insert/Replace group is closed, so
    /// a rejected edit changes neither the document nor controller grouping.
    /// The owner of an open group keeps its exact restoration endpoint; the
    /// verified candidate is then rebound only to the closed group. Every
    /// view's controller is rebased through the edit's position map before
    /// any is replaced. `install` adjusts each rebased controller, and
    /// `finish` places the invoking view's caret and reports whether typing
    /// resumes, which opens the next undo unit at this edit's result. Returns
    /// the prepared position map the views were rebased through.
    pub(super) fn commit_native_transaction(
        &mut self,
        view: ViewId,
        preflight: PreparedModelTransaction,
        capture_anchors: fn(
            &CommandInterpreter,
            &Document,
        )
            -> Result<crate::command::CommandPositionAnchors, DocumentError>,
        mut install: impl FnMut(&mut Self, ViewId, &mut CommandInterpreter),
        finish: impl FnOnce(&mut Self) -> bool,
    ) -> Result<(PositionMap, CommittedModelTransaction), CoreError> {
        let before_revision = self.document.revision();
        let map = preflight.text_position_map().clone();
        let before = self.views[&view]
            .commands
            .capture_history_restoration(&self.document)?;
        let mapped = self.prepare_mapped_commands(&map, capture_anchors)?;
        self.finalize_open_edit_group(view)?;
        let prepared = self
            .document
            .rebind_prepared_after_group_close(preflight)
            .map_err(command_model_transaction_error)?;
        let committed = self
            .document
            .commit_model_transaction(prepared)
            .map_err(command_model_transaction_error)?;
        debug_assert_eq!(committed.before_revision(), before_revision);
        debug_assert_ne!(committed.after_revision(), before_revision);
        for (id, mut commands) in mapped {
            install(self, id, &mut commands);
            self.views.get_mut(&id).expect("prepared view").commands = commands;
        }
        let resumes_typing = finish(self);
        let after = self.views[&view]
            .commands
            .capture_history_restoration(&self.document)?;
        let parent = self.document.history_status().current;
        // Showing another projection creates no history node to restore.
        if committed.summary().kind() != crate::document::ModelChangeKind::Presentation {
            self.document.attach_history_restoration(
                parent.node,
                HistoryRestoration::new(before, after.clone()),
            )?;
        }
        if resumes_typing {
            self.edit_group_owner = Some(view);
            self.edit_group_restoration = Some(OpenGroupRestoration {
                generation: self.document.edit_group_generation(),
                parent,
                before: after,
            });
        }
        Ok((map, committed))
    }

    /// [`Self::commit_native_transaction`] with ordinary anchors and no
    /// per-view adjustment.
    pub(super) fn commit_native_edit(
        &mut self,
        view: ViewId,
        preflight: PreparedModelTransaction,
        finish: impl FnOnce(&mut Self) -> bool,
    ) -> Result<PositionMap, CoreError> {
        let (map, _) = self.commit_native_transaction(
            view,
            preflight,
            CommandInterpreter::capture_position_anchors,
            |_, _, _| {},
            finish,
        )?;
        Ok(map)
    }

    /// Refresh every view after a committed native edit using the invoking
    /// view's viewport and caret policy.
    fn finish_native_change(
        &mut self,
        view: ViewId,
        map: PositionMap,
        active_intent: ImmediateLayoutIntent,
    ) -> Result<CoreOutcome, CoreError> {
        let composition_changes =
            self.refresh_views_after_native_change(view, &map, active_intent)?;
        Ok(CoreOutcome {
            document_changed: true,
            position_map: Some(map),
            layout_changed: true,
            composition_changes,
            ..CoreOutcome::default()
        })
    }

    /// Publish native model changes to viewport and composition state only
    /// after the prepared document and command images have been installed.
    fn refresh_views_after_native_change(
        &mut self,
        view_id: ViewId,
        map: &PositionMap,
        active_intent: ImmediateLayoutIntent,
    ) -> Result<Vec<ViewCompositionChange>, CoreError> {
        self.cancel_all_active_layout_work();
        self.rebase_deferred_follower_views(map)?;
        self.rebase_viewport_anchors(map)?;
        self.publish_buffer_commands(view_id);
        let current_revision = self.document.revision();
        let mut composition_changes = Vec::new();
        let previous_focus = self.document.focus();
        for (id, view) in &mut self.views {
            self.document.set_focus(view.presentation);
            let recovered = view
                .commands
                .recover_physical_cursor_display(&self.document);
            self.document.set_focus(previous_focus);
            recovered?;
            if let Some(session) = view.composition.take() {
                view.composition_layout = None;
                composition_changes.push(ViewCompositionChange {
                    view: *id,
                    outcome: ViewCompositionOutcome::Invalidated {
                        reason: CompositionCancelReason::ExternalDocumentChange,
                        base_revision: session.base_revision(),
                        current_revision,
                    },
                });
            }
        }
        self.materialize_views_after_document_change(view_id, active_intent);
        Ok(composition_changes)
    }

    /// Publish one source-backed semantic inline-style change as a standalone
    /// undo unit. Selection identity and model capability are validated before
    /// an existing Insert/Replace unit is closed, so rejection is atomic with
    /// respect to both document state and undo grouping.
    fn set_selection_semantic_style(
        &mut self,
        view_id: ViewId,
        expected: LogicalSelectionIdentity,
        style: SemanticInlineStyle,
        enabled: bool,
    ) -> Result<CoreOutcome, CoreError> {
        if expected.kind() == LogicalSelectionKind::Cells {
            if self.list_selection_identity(view_id)? != expected {
                return Err(CoreError::StaleLogicalSelection);
            }
            let selection = self
                .table_selection(view_id)?
                .ok_or(CoreError::StaleLogicalSelection)?;
            return self.apply_table_edit(
                view_id,
                expected.document(),
                expected.revision(),
                crate::document::TableEditIntent::SetCellsSemanticStyle {
                    table: selection.table,
                    rows: selection.rows(),
                    columns: selection.columns(),
                    style,
                    enabled,
                },
            );
        }
        if expected.kind() == LogicalSelectionKind::None {
            if self.list_selection_identity(view_id)? != expected {
                return Err(CoreError::StaleLogicalSelection);
            }
            let values = match style {
                SemanticInlineStyle::Strong => vec![(
                    StyleProperty::CharacterBold,
                    crate::document::StylePropertyValue::Boolean(enabled),
                )],
                SemanticInlineStyle::Emphasis => vec![(
                    StyleProperty::CharacterSlant,
                    crate::document::StylePropertyValue::FontSlant(if enabled {
                        crate::document::FontSlant::Italic
                    } else {
                        crate::document::FontSlant::Upright
                    }),
                )],
                _ => return Err(CoreError::Document(DocumentError::UnsupportedFormatting)),
            };
            let mut candidate = self.views[&view_id].commands.clone();
            candidate.set_typing_properties(&self.document, values)?;
            return self.publish_pending_typing(view_id, candidate);
        }
        let current = self
            .active_linear_selection_identity(view_id)?
            .ok_or(CoreError::StaleLogicalSelection)?;
        if current != expected {
            return Err(CoreError::StaleLogicalSelection);
        }

        let request = || ModelRequest::SetSemanticStyle {
            document: expected.document(),
            revision: expected.revision(),
            range: expected.range(),
            style,
            enabled,
        };
        let preflight = self
            .document
            .prepare_model_request(request())
            .map_err(command_model_transaction_error)?;
        if preflight.is_no_op() {
            return Ok(CoreOutcome::default());
        }

        let before_revision = self.document.revision();
        let expected_map = preflight.text_position_map().clone();
        let before_restoration = self
            .views
            .get(&view_id)
            .expect("view existence checked before native semantic style change")
            .commands
            .capture_history_restoration(&self.document)?;
        let next_commands = self
            .prepare_mapped_commands(&expected_map, CommandInterpreter::capture_position_anchors)?;
        drop(preflight);

        self.finalize_open_edit_group(view_id)?;
        let prepared = self
            .document
            .prepare_model_request(request())
            .map_err(command_model_transaction_error)?;
        debug_assert!(!prepared.is_no_op());
        debug_assert_eq!(prepared.text_position_map(), &expected_map);
        let committed = self
            .document
            .commit_model_transaction(prepared)
            .map_err(command_model_transaction_error)?;
        debug_assert_eq!(committed.before_revision(), before_revision);
        debug_assert_eq!(committed.text_position_map(), &expected_map);
        let changed = committed.after_revision() != committed.before_revision();
        debug_assert!(changed);

        for (id, mut commands) in next_commands {
            if id != view_id {
                commands.recover_physical_cursor_display(&self.document)?;
            }
            self.views
                .get_mut(&id)
                .expect("prepared view remains attached during serial dispatch")
                .commands = commands;
        }
        let after_restoration = self
            .views
            .get(&view_id)
            .expect("invoking view remains attached after semantic style change")
            .commands
            .capture_history_restoration(&self.document)?;
        self.document.attach_history_restoration(
            self.document.history_status().current.node,
            HistoryRestoration::new(before_restoration, after_restoration),
        )?;

        let composition_changes = self.refresh_views_after_native_change(
            view_id,
            &expected_map,
            ImmediateLayoutIntent::PreserveViewport,
        )?;
        Ok(CoreOutcome {
            document_changed: changed,
            position_map: Some(expected_map),
            layout_changed: true,
            composition_changes,
            ..CoreOutcome::default()
        })
    }

    /// Publish a native file-format change as a standalone source transaction.
    ///
    /// Preparation is deliberately performed once before closing any open
    /// Insert/Replace group. A policy rejection, stale identity, or other
    /// preparation failure therefore changes neither the document nor
    /// controller grouping. Once preparation succeeds, the prior owner gets
    /// its exact restoration endpoint. The verified candidate is then rebound
    /// only to the closed group, preserving all source/revision preconditions.
    fn apply_native_model_request(
        &mut self,
        view_id: ViewId,
        request: ModelRequest,
    ) -> Result<CoreOutcome, CoreError> {
        self.with_view_focus(view_id, |core| {
            core.apply_native_model_request_focused(view_id, request)
        })
    }

    fn apply_native_model_request_focused(
        &mut self,
        view_id: ViewId,
        request: ModelRequest,
    ) -> Result<CoreOutcome, CoreError> {
        let pending_typing = match &request {
            ModelRequest::SetInlineProperty {
                property, enabled, ..
            } => self.select_typing_after_character_property(
                view_id,
                *property,
                crate::document::StylePropertyValue::Boolean(*enabled),
            ),
            ModelRequest::SetStrikethrough { enabled, .. } => self
                .select_typing_after_character_property(
                    view_id,
                    StyleProperty::CharacterStrikethrough,
                    crate::document::StylePropertyValue::Boolean(*enabled),
                ),
            _ => None,
        };
        let quote_at_end = match &request {
            ModelRequest::AssignNamedStyle {
                range,
                namespace: StyleNamespace::Block,
                style,
                ..
            }
            | ModelRequest::SetParagraphStyle { range, style, .. }
                if range.is_empty()
                    && style.is_block_quote()
                    && self.list_selection_identity(view_id)?.kind()
                        == LogicalSelectionKind::None =>
            {
                self.document
                    .prepare_quote_after_paragraph(range.start)
                    .map_err(command_model_transaction_error)?
            }
            _ => None,
        };
        let empty_comment = match &request {
            ModelRequest::AssignNamedStyle {
                range,
                namespace: StyleNamespace::Character,
                style,
                ..
            } if range.is_empty() && style.is_comment() => Some(
                self.document
                    .prepare_empty_comment(range.start)
                    .map_err(command_model_transaction_error)?,
            ),
            _ => None,
        };
        let comment_caret = empty_comment.as_ref().map(|(_, caret)| *caret);
        let mut preflight = match empty_comment.map(|(prepared, _)| prepared).or(quote_at_end) {
            Some(prepared) => prepared,
            None => self
                .document
                .prepare_model_request(request.clone())
                .map_err(command_model_transaction_error)?,
        };
        self.document
            .attach_prepared_source_map(&mut preflight)
            .map_err(command_model_transaction_error)?;
        if preflight.is_no_op() {
            self.publish_select_typing(view_id, pending_typing);
            return Ok(CoreOutcome::default());
        }

        let projection_change = matches!(request, ModelRequest::SetViewFormat { .. });
        let insertion_caret = if preflight.insertion_caret.is_some()
            && self.list_selection_identity(view_id)?.kind() == LogicalSelectionKind::None
        {
            preflight.insertion_caret
        } else {
            None
        };
        let capture_anchors = if projection_change {
            CommandInterpreter::capture_format_position_anchors
        } else {
            CommandInterpreter::capture_position_anchors
        };
        let (expected_map, committed) = self.commit_native_transaction(
            view_id,
            preflight,
            capture_anchors,
            |core, id, commands| {
                if let Some(at) = insertion_caret.filter(|_| id == view_id) {
                    commands.set_cursor(&core.document, at);
                }
                if projection_change {
                    commands.retire_table_selection(&core.document);
                    commands.follow_format_line_mode(core.document.format());
                    if let Some(view) = core.views.get_mut(&id) {
                        view.fresh_projection = true;
                    }
                }
            },
            |core| {
                let Some(caret) = comment_caret else {
                    return false;
                };
                core.views
                    .get_mut(&view_id)
                    .expect("prepared view")
                    .commands
                    .finish_native_comment_edit(&mut core.document, caret);
                true
            },
        )?;
        debug_assert_eq!(committed.text_position_map(), &expected_map);
        let changed = committed.after_revision() != committed.before_revision();

        let intent = if comment_caret.is_some() {
            ImmediateLayoutIntent::PreserveViewportAndRevealCaret
        } else {
            ImmediateLayoutIntent::PreserveViewport
        };
        let composition_changes =
            self.refresh_views_after_native_change(view_id, &expected_map, intent)?;
        let warnings = committed.summary().conversion_warnings();
        let command = if warnings.is_empty() {
            None
        } else {
            let mut ex = crate::command::ex_execute::ExOutcome::default();
            ex.frontend_requests = warnings
                .iter()
                .map(|warning| {
                    crate::command::ex_execute::ExFrontendRequest::Info(
                        crate::command::ex_execute::ExInfoRequest::Message(warning.message()),
                    )
                })
                .collect();
            Some(CommandOutput {
                status: CommandStatus::Complete,
                cursor_moved: false,
                document_changed: changed,
                mode_changed: false,
                history_navigation: false,
                ex_outcome: Some(ex),
                clipboard_writes: Vec::new(),
                revealed_search_match: None,
            })
        };
        self.publish_select_typing(view_id, pending_typing);
        Ok(CoreOutcome {
            command,
            document_changed: changed,
            position_map: Some(expected_map),
            layout_changed: true,
            composition_changes,
        })
    }

    fn generated_style_model_request(
        &self,
        document: DocumentId,
        revision: Revision,
        style_sheet_revision: StyleSheetRevision,
        namespace: StyleNamespace,
        style: &StyleId,
        edit: &StyleDefinitionFieldEdit,
    ) -> Result<StyleModelRequest, CoreError> {
        self.validate_style_sheet_identity(document, revision, style_sheet_revision)?;
        let definition_edit = self
            .document
            .projection()
            .style_sheet()
            .prepare_generated_field_edit(namespace, style, edit)
            .map_err(ModelTransactionError::from)
            .map_err(command_model_transaction_error)?;
        Ok(StyleModelRequest::new(
            document,
            revision,
            StyleModelIntent::Configuration(ConfigurationStyleIntent::edit_definition(
                definition_edit,
            )),
        ))
    }

    /// Publish one exact, core-authorized generated-style field edit as a
    /// standalone history unit while preserving every view's logical and
    /// viewport anchors across the style-only revision transition.
    #[allow(clippy::too_many_arguments)]
    fn edit_generated_style(
        &mut self,
        view_id: ViewId,
        document: DocumentId,
        revision: Revision,
        style_sheet_revision: StyleSheetRevision,
        namespace: StyleNamespace,
        style: StyleId,
        edit: StyleDefinitionFieldEdit,
    ) -> Result<CoreOutcome, CoreError> {
        self.edit_generated_style_with_history(
            view_id,
            document,
            revision,
            style_sheet_revision,
            namespace,
            style,
            edit,
            false,
        )
    }

    /// Commit one exact style edit into an explicitly owned live group. Each
    /// successful call is immediately visible in every view, while the
    /// document history composes all successful calls into the group's single
    /// undo node. A rejected or no-op edit leaves the group usable.
    #[allow(clippy::too_many_arguments)]
    pub fn edit_generated_style_in_group(
        &mut self,
        view_id: ViewId,
        group: StyleEditGroup,
        document: DocumentId,
        revision: Revision,
        style_sheet_revision: StyleSheetRevision,
        namespace: StyleNamespace,
        style: StyleId,
        edit: StyleDefinitionFieldEdit,
    ) -> Result<CoreOutcome, CoreError> {
        self.focus_view(view_id);
        self.validate_style_edit_group(view_id, group)?;
        self.edit_generated_style_with_history(
            view_id,
            document,
            revision,
            style_sheet_revision,
            namespace,
            style,
            edit,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn edit_generated_style_with_history(
        &mut self,
        view_id: ViewId,
        document: DocumentId,
        revision: Revision,
        style_sheet_revision: StyleSheetRevision,
        namespace: StyleNamespace,
        style: StyleId,
        edit: StyleDefinitionFieldEdit,
        grouped: bool,
    ) -> Result<CoreOutcome, CoreError> {
        let request = self.generated_style_model_request(
            document,
            revision,
            style_sheet_revision,
            namespace,
            &style,
            &edit,
        )?;
        let preflight = self
            .document
            .prepare_style_request(request)
            .map_err(command_model_transaction_error)?;
        if preflight.is_no_op() {
            return Ok(CoreOutcome::default());
        }

        let expected_map = preflight.text_position_map().clone();
        let before_restoration = if grouped {
            None
        } else {
            Some(
                self.views
                    .get(&view_id)
                    .expect("view existence checked before native style edit")
                    .commands
                    .capture_history_restoration(&self.document)?,
            )
        };
        let next_commands = self
            .prepare_mapped_commands(&expected_map, CommandInterpreter::capture_position_anchors)?;
        let prepared = if grouped {
            preflight
        } else {
            drop(preflight);

            // As with native history and file-format changes, preserve the
            // true owner endpoint of any Insert/Replace group before creating
            // this standalone semantic unit.
            self.finalize_open_edit_group(view_id)?;
            let request = self.generated_style_model_request(
                document,
                revision,
                style_sheet_revision,
                namespace,
                &style,
                &edit,
            )?;
            self.document
                .prepare_style_request(request)
                .map_err(command_model_transaction_error)?
        };
        debug_assert!(!prepared.is_no_op());
        debug_assert_eq!(prepared.text_position_map(), &expected_map);
        let committed = self
            .document
            .commit_model_transaction(prepared)
            .map_err(command_model_transaction_error)?;
        let changed = committed.after_revision() != committed.before_revision();
        debug_assert!(changed);

        for (id, commands) in next_commands {
            self.views
                .get_mut(&id)
                .expect("prepared view remains attached during serial dispatch")
                .commands = commands;
        }
        if let Some(before_restoration) = before_restoration {
            let after_restoration = self
                .views
                .get(&view_id)
                .expect("invoking view remains attached after style edit")
                .commands
                .capture_history_restoration(&self.document)?;
            self.document.attach_history_restoration(
                self.document.history_status().current.node,
                HistoryRestoration::new(before_restoration, after_restoration),
            )?;
        }

        let composition_changes = self.refresh_views_after_native_change(
            view_id,
            &expected_map,
            ImmediateLayoutIntent::PreserveViewport,
        )?;
        Ok(CoreOutcome {
            document_changed: changed,
            position_map: Some(expected_map),
            layout_changed: true,
            composition_changes,
            ..CoreOutcome::default()
        })
    }

    fn navigate_history(
        &mut self,
        view_id: ViewId,
        navigation: HistoryNavigationRequest,
    ) -> Result<CoreOutcome, CoreError> {
        self.document.require_modifiable()?;
        let mut composition_changes = Vec::new();
        if self
            .views
            .get(&view_id)
            .is_some_and(|view| view.composition.is_some())
        {
            let cancelled = self.handle_composition_event(view_id, CompositionEvent::Cancel)?;
            composition_changes.extend(cancelled.composition_changes);
        }

        self.finalize_open_edit_group(view_id)?;
        let available = match navigation {
            HistoryNavigationRequest::Undo => self.document.history_status().can_undo,
            HistoryNavigationRequest::Redo => self.document.history_status().can_redo,
            HistoryNavigationRequest::SelectNode(_) | HistoryNavigationRequest::SelectChange(_) => {
                true
            }
        };
        if !available {
            let message = match navigation {
                HistoryNavigationRequest::Undo => "already at the oldest document state",
                HistoryNavigationRequest::Redo => "no preferred redo state is available",
                HistoryNavigationRequest::SelectNode(_)
                | HistoryNavigationRequest::SelectChange(_) => {
                    unreachable!("exact history selections are validated by the model")
                }
            };
            return Ok(CoreOutcome {
                command: Some(CommandOutput {
                    status: CommandStatus::Error(message.to_owned()),
                    cursor_moved: false,
                    document_changed: false,
                    mode_changed: false,
                    history_navigation: false,
                    ex_outcome: None,
                    clipboard_writes: Vec::new(),
                    revealed_search_match: None,
                }),
                layout_changed: !composition_changes.is_empty(),
                composition_changes,
                ..CoreOutcome::default()
            });
        }

        let before_revision = self.document.revision();
        let history_before = self.document.history_status().current;
        let (old_cursor, old_mode) = {
            let commands = &self
                .views
                .get(&view_id)
                .expect("view existence checked before native history navigation")
                .commands;
            (commands.cursor(), commands.mode())
        };
        let invoking_positions = self.views[&view_id]
            .commands
            .capture_position_anchors(&self.document)?;
        let others = self
            .views
            .keys()
            .copied()
            .filter(|id| *id != view_id)
            .collect::<Vec<_>>();
        let inactive_positions = self.capture_view_anchors(
            others.into_iter(),
            CommandInterpreter::capture_position_anchors,
        )?;
        let request = ModelRequest::NavigateHistory {
            document: self.document.id(),
            revision: before_revision,
            navigation,
        };
        let prepared = self
            .document
            .prepare_model_request(request)
            .map_err(command_model_transaction_error)?;
        self.retire_syntax_baseline_anchors();
        let committed = self
            .document
            .commit_model_transaction(prepared)
            .map_err(command_model_transaction_error)?;
        let changed = committed.after_revision() != committed.before_revision();
        let map = committed.text_position_map().clone();
        let history_after = self.document.history_status().current;
        let restoration = self
            .document
            .history_restoration_between(history_before.node, history_after.node)?
            .expect("a successful history navigation traverses a recorded edge");

        // Prepare every controller image before publishing any of them. A
        // map/restoration invariant failure cannot leave only some views on
        // the newly installed document revision.
        let mut invoking_commands = self
            .views
            .get(&view_id)
            .expect("invoking view remains attached")
            .commands
            .clone();
        // History records restore the cursor and named marks. Rebase the
        // remaining per-view state (notably gv memory and jumps) first, just
        // as for inactive views, so it cannot retain pre-Undo offsets.
        if !invoking_commands.apply_position_map(&invoking_positions, &map)? {
            return Err(CoreError::Position(PositionError::WrongSnapshot {
                expected: before_revision,
                actual: invoking_positions.revision(),
            }));
        }
        invoking_commands.apply_history_restoration(&self.document, &restoration)?;
        invoking_commands.follow_format_line_mode(self.document.format());
        let mut rebased = Vec::with_capacity(inactive_positions.len());
        for (id, anchors) in inactive_positions {
            let mut commands = self
                .views
                .get(&id)
                .expect("captured view remains attached")
                .commands
                .clone();
            let transition = self.view_transition(id, &map, anchors.revision());
            if !commands.apply_position_map(&anchors, &transition)? {
                return Err(CoreError::Position(PositionError::WrongSnapshot {
                    expected: before_revision,
                    actual: anchors.revision(),
                }));
            }
            let previous = self.document.focus();
            self.focus_view(id);
            let recovered = commands.recover_physical_cursor_display(&self.document);
            commands.follow_format_line_mode(self.document.format());
            self.document.set_focus(previous);
            recovered?;
            rebased.push((id, commands));
        }
        self.views
            .get_mut(&view_id)
            .expect("invoking view remains attached")
            .commands = invoking_commands;
        for (id, commands) in rebased {
            self.views
                .get_mut(&id)
                .expect("captured view remains attached")
                .commands = commands;
        }

        // Native history actions bypass ordinary input dispatch. Publish the
        // restored buffer marks too, or the next key/new view reinstalls stale
        // offsets from before Undo (which can now be past the document end).
        self.publish_buffer_commands(view_id);
        self.replay_undo_floor = None;
        self.cancel_all_active_layout_work();
        self.rebase_viewport_anchors(&map)?;
        let revision = self.document.revision();
        for (id, view) in &mut self.views {
            if *id == view_id {
                continue;
            }
            if let Some(session) = view.composition.take() {
                view.composition_layout = None;
                composition_changes.push(ViewCompositionChange {
                    view: *id,
                    outcome: ViewCompositionOutcome::Invalidated {
                        reason: CompositionCancelReason::ExternalDocumentChange,
                        base_revision: session.base_revision(),
                        current_revision: revision,
                    },
                });
            }
        }
        self.materialize_views_after_document_change(
            view_id,
            ImmediateLayoutIntent::PreserveViewport,
        );
        if let Err(error) = self.reveal_history_change(view_id, &map, history_before.node) {
            self.record_presentation_error(view_id, error);
        }
        let commands = &self
            .views
            .get(&view_id)
            .expect("invoking view remains attached")
            .commands;
        Ok(CoreOutcome {
            command: Some(CommandOutput {
                status: CommandStatus::Complete,
                cursor_moved: commands.cursor() != old_cursor,
                document_changed: changed,
                mode_changed: commands.mode() != old_mode,
                history_navigation: true,
                ex_outcome: None,
                clipboard_writes: Vec::new(),
                revealed_search_match: None,
            }),
            document_changed: changed,
            position_map: Some(map),
            layout_changed: true,
            composition_changes,
        })
    }

    fn begin_input_publication(&mut self) -> InputPublicationCheckpoint {
        InputPublicationCheckpoint {
            document: self.document.begin_command_checkpoint(),
            buffer_commands: self.buffer_commands.clone(),
            views: self
                .views
                .iter()
                .map(|(id, view)| {
                    (
                        *id,
                        InputViewCheckpoint {
                            commands: view.commands.clone(),
                            composition: view.composition.clone(),
                            completion: view.completion.clone(),
                            viewport_anchor: view.viewport_anchor,
                            viewport_left: view.layout.viewport_left(),
                            viewport_top: view.layout.viewport_top(),
                            wrap: view.layout.wrap(),
                        },
                    )
                })
                .collect(),
            edit_group_owner: self.edit_group_owner,
            edit_group_restoration: self.edit_group_restoration.clone(),
            style_edit_group: self.style_edit_group.clone(),
            replay_undo_floor: self.replay_undo_floor,
            queued_replay: self.queued_replay.clone(),
        }
    }

    #[cfg(test)]
    fn inject_input_panic(&mut self, event: &CoreEvent, stage: InputPanicStage) {
        if !matches!((event, self.input_panic.as_ref()),
            (CoreEvent::Input(input), Some((expected, requested))) if input == expected && stage == *requested)
        {
            return;
        }
        self.input_panic = None;
        if stage == InputPanicStage::AfterNestedCommand {
            let _abandoned = self.document.begin_command_checkpoint();
            self.document.insert(0, "abandoned").unwrap();
        }
        panic!("injected input publication panic at {stage:?}");
    }

    /// Run a native event that commits before it finishes publishing view and
    /// history state. A later failure must not leave a half-applied edit or
    /// undo, so it rolls back to a checkpoint exactly like failed input.
    fn publish_atomically(
        &mut self,
        view_id: ViewId,
        publish: impl FnOnce(&mut Self) -> Result<CoreOutcome, CoreError>,
    ) -> Result<CoreOutcome, CoreError> {
        let checkpoint = self.begin_input_publication();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| publish(self)))
            .unwrap_or(Err(CoreError::InputPanic));
        match &result {
            Ok(_) => self.document.commit_command_checkpoint(checkpoint.document),
            Err(error) => self.rollback_input_publication(
                view_id,
                checkpoint,
                true,
                *error == CoreError::InputPanic,
            ),
        }
        result
    }

    fn rollback_input_publication(
        &mut self,
        invoking: ViewId,
        checkpoint: InputPublicationCheckpoint,
        failed: bool,
        interrupted: bool,
    ) {
        if interrupted {
            self.document
                .rollback_interrupted_command_checkpoint(checkpoint.document);
        } else {
            self.document
                .rollback_command_checkpoint(checkpoint.document);
        }
        self.buffer_commands = checkpoint.buffer_commands;
        self.edit_group_owner = checkpoint.edit_group_owner;
        self.edit_group_restoration = checkpoint.edit_group_restoration;
        self.style_edit_group = checkpoint.style_edit_group;
        self.replay_undo_floor = checkpoint.replay_undo_floor;
        self.queued_replay = checkpoint.queued_replay;
        for (id, saved) in checkpoint.views {
            let view = self
                .views
                .get_mut(&id)
                .expect("input does not detach views");
            if id == invoking && !interrupted {
                if failed {
                    view.commands.restore_failed_command(saved.commands);
                } else {
                    view.commands
                        .restore_pending_layout_checkpoint(&saved.commands);
                }
            } else {
                view.commands = saved.commands;
            }
            view.composition = saved.composition;
            view.completion = saved.completion;
            view.viewport_anchor = saved.viewport_anchor;
            view.layout.set_wrap(saved.wrap);
            view.layout
                .set_viewport_top(saved.viewport_top)
                .expect("captured finite viewport");
            view.layout
                .set_viewport_left(saved.viewport_left)
                .expect("captured finite viewport");
            // NeedsMoreLayout rolls back an uncommitted input while retaining
            // its unchanged geometry. Keep validated wrap checkpoints so a
            // retry can continue locally; failed-edit revisions or restored
            // configuration changes still retire incompatible checkpoints.
            if interrupted {
                cancel_active_layout_work(view);
                view.composition_layout = None;
                view.layout.discard_tentative_publication();
                view.engine.clear_caches();
                view.long_line_checkpoints = LongLineCheckpointCache::default();
            } else {
                let requirements = inspect_layout_provider(&view.engine);
                view.long_line_checkpoints.discard_stale(
                    &self.document,
                    &view.layout,
                    requirements,
                );
            }
        }
    }

    pub fn handle(&mut self, view_id: ViewId, event: CoreEvent) -> Result<CoreOutcome, CoreError> {
        self.focus_view(view_id);
        self.with_view_focus(view_id, |core| core.handle_focused(view_id, event))
    }

    fn handle_focused(
        &mut self,
        view_id: ViewId,
        event: CoreEvent,
    ) -> Result<CoreOutcome, CoreError> {
        let autocmd_clipboard = match &event {
            CoreEvent::InputWithClipboard { clipboard, .. }
            | CoreEvent::PasteAtPointer { clipboard, .. }
            | CoreEvent::FlushMappingPrefixWithClipboard(clipboard) => Some(clipboard.clone()),
            _ => None,
        };
        let cancelled = if self.replay_undo_floor.is_none()
            && matches!(
                &event,
                CoreEvent::Input(_)
                    | CoreEvent::InputWithClipboard { .. }
                    | CoreEvent::PasteAtPointer { .. }
            ) {
            let token = self
                .pending_scripts
                .get(&view_id)
                .map(|pending| pending.token);
            token
                .map(|token| self.resume_script(view_id, token, false, autocmd_clipboard.clone()))
                .transpose()?
        } else {
            None
        };
        let autocmd_generation = self.autocmd_input_generation;
        let mode_before = self
            .views
            .get(&view_id)
            .filter(|view| !view.commands.has_staged_script_action())
            .map(|view| view.commands.mode());
        let explicit_navigation = matches!(
            &event,
            CoreEvent::SetViewportOrigin { .. }
                | CoreEvent::PlaceCursor { .. }
                | CoreEvent::BeginPointerGesture { .. }
                | CoreEvent::SelectPointerWord { .. }
                | CoreEvent::SelectPointerRow { .. }
                | CoreEvent::SelectAll { .. }
                | CoreEvent::GoToLine { .. }
                | CoreEvent::RevealSelection
        );
        // List actions can fail while resolving hidden source syntax. Their
        // checkpoint must precede retiring completion and closing style groups.
        let result = if matches!(
            &event,
            CoreEvent::SetListStyle { .. } | CoreEvent::ToggleCheckbox { .. }
        ) {
            self.publish_atomically(view_id, |core| {
                core.handle_without_search_presentation(view_id, event)
            })
        } else {
            self.handle_without_search_presentation(view_id, event)
        };
        let mut outcome = match result {
            Err(
                CoreError::Document(DocumentError::NotModifiable)
                | CoreError::ModelTransaction(ModelTransactionError::Document(
                    DocumentError::NotModifiable,
                )),
            ) => CoreOutcome {
                command: Some(CommandOutput::not_modifiable()),
                ..CoreOutcome::default()
            },
            result => result?,
        };
        if explicit_navigation {
            self.views
                .get_mut(&view_id)
                .expect("validated view")
                .diff_edit_viewport = None;
        }
        if let Some(cancelled) = cancelled {
            let mut accumulator = CoreOutcomeAccumulator::new(cancelled);
            accumulator.merge(outcome)?;
            outcome = accumulator.finish();
        }
        if let Some(language) = autocmds::file_type_change(&outcome) {
            self.set_code_language(language);
        }
        if let Some(before) = mode_before {
            // Child replay inputs already emitted their individual transitions.
            let before = if autocmd_generation != self.autocmd_input_generation {
                self.views[&view_id].commands.mode()
            } else {
                before
            };
            self.fire_input_events(view_id, before, &mut outcome, autocmd_clipboard)?;
        }

        let revealed_match = outcome
            .command
            .as_ref()
            .and_then(|command| command.revealed_search_match.clone())
            .filter(|matched| {
                !outcome.document_changed
                    && matched.document == self.document.id()
                    && matched.revision == self.document.revision()
                    && matched.range.start == self.views[&view_id].commands.cursor()
            });
        // Search is disposable presentation work. A failed bounded query or
        // shaper cannot turn a committed edit into a failed command.
        match self.poll_search_with_match(view_id, revealed_match.clone()) {
            Ok(changed) => outcome.layout_changed |= changed,
            Err(error) => self.record_presentation_error(view_id, error),
        }
        let reveal = (|| -> Result<(), CoreError> {
            if let Some(matched) = revealed_match {
                let range = matched.range;
                if self.views[&view_id]
                    .layout
                    .snapshot()
                    .is_some_and(|snapshot| snapshot.has_horizontal_materialization())
                {
                    // A fitting match can extend beyond the centered viewport
                    // into a gap in an old sparse band. Cover one viewport width
                    // on either side of the cursor before classifying the match.
                    let view = self.views.get_mut(&view_id).expect("validated view");
                    viewport::reveal_search_match(&mut view.layout, range.start..range.start)?;
                    let layout = &view.layout;
                    let (left, top, width) = (
                        layout.viewport_left(),
                        layout.viewport_top(),
                        layout.width(),
                    );
                    if layout.snapshot().is_some_and(|snapshot| {
                        !snapshot.covers_horizontal_viewport(left - width / 2.0, width * 2.0)
                    }) {
                        self.materialize_requested_viewport(view_id, left, top)?;
                    }
                }
                let view = self.views.get_mut(&view_id).expect("validated view");
                viewport::reveal_search_match(&mut view.layout, range)?;
                update_viewport_anchor(&self.document, view);
                outcome.layout_changed = true;
            }
            self.materialize_revealed_horizontal_viewport(view_id)
        })();
        if let Err(error) = reveal {
            self.record_presentation_error(view_id, error);
        }
        Ok(outcome)
    }

    fn handle_without_search_presentation(
        &mut self,
        view_id: ViewId,
        event: CoreEvent,
    ) -> Result<CoreOutcome, CoreError> {
        if !self.views.contains_key(&view_id) {
            return Err(CoreError::UnknownView(view_id));
        }
        if let CoreEvent::PasteAtPointer {
            document,
            revision,
            offset,
            ..
        } = &event
        {
            if *document != self.document.id() {
                return Err(DocumentError::WrongDocument.into());
            }
            if *revision != self.document.revision() {
                return Err(DocumentError::WrongSnapshot {
                    expected: self.document.revision(),
                    actual: *revision,
                }
                .into());
            }
            self.document.text_point(*offset)?;
        }
        // Reject this native edit before retiring its completion preview or
        // closing an existing edit group; failures leave view state unchanged.
        if let CoreEvent::InsertListParagraph { expected } = &event {
            if self.list_selection_identity(view_id)? != *expected {
                return Err(CoreError::StaleLogicalSelection);
            }
            if !self.can_insert_list_paragraph(view_id)? {
                return Err(CoreError::Document(DocumentError::UnsupportedFormatting));
            }
        }
        if let CoreEvent::SetListStyle { expected, style } = &event {
            if self.list_selection_identity(view_id)? != *expected {
                return Err(CoreError::StaleLogicalSelection);
            }
            self.document.require_modifiable()?;
            if *style == Some(crate::document::ListStyle::Task)
                && !self.can_set_task_list(view_id)?
            {
                return Err(CoreError::Document(DocumentError::UnsupportedFormatting));
            }
        }
        if matches!(&event, CoreEvent::ToggleCheckbox { .. })
            && self.views[&view_id].composition.is_some()
        {
            return Err(CoreError::Document(DocumentError::UnsupportedFormatting));
        }
        self.retire_stale_completion(view_id)?;
        if self.views[&view_id].completion.is_some() {
            if let CoreEvent::Composition(CompositionEvent::Begin(target)) = &event {
                return self.begin_composition_after_completion(view_id, target.clone());
            }
            if !matches!(
                &event,
                CoreEvent::Input(_)
                    | CoreEvent::InputWithClipboard { .. }
                    | CoreEvent::PasteAtPointer { .. }
                    | CoreEvent::Resize { .. }
                    | CoreEvent::SetScale(_)
                    | CoreEvent::SetWrap(_)
                    | CoreEvent::SetViewportOrigin { .. }
                    | CoreEvent::RevealSelection
            ) {
                self.discard_completion(view_id);
            }
        }
        // An explicit style gesture admits only its dedicated grouped-edit and
        // end APIs. Any ordinary coordinator event is an unambiguous boundary:
        // close the successful prefix, consume the token, then process the
        // event. Frontends may therefore recover from a lost end notification
        // without risking later commands joining the style undo unit.
        if !matches!(&event, CoreEvent::PasteAtPointer { .. }) {
            self.finalize_style_edit_group()?;
        }
        let event = match event {
            CoreEvent::FlushMappingPrefix | CoreEvent::FlushMappingPrefixWithClipboard(_) => {
                let clipboard = match event {
                    CoreEvent::FlushMappingPrefixWithClipboard(value) => Some(value),
                    _ => None,
                };
                self.install_buffer_commands(view_id);
                let plan = self
                    .views
                    .get_mut(&view_id)
                    .expect("validated view")
                    .commands
                    .flush_mapping(&mut self.document);
                let initial = CoreOutcome {
                    command: Some(crate::command::mappings::empty_mapping_output()),
                    ..CoreOutcome::default()
                };
                let Some(plan) = plan else {
                    return Ok(initial);
                };
                return self.run_compound_replay(
                    view_id,
                    clipboard,
                    initial,
                    ReplayPlan::Mapping(plan),
                );
            }
            CoreEvent::ReadFile {
                document,
                revision,
                after,
                bytes,
            } => {
                return self.complete_read_file(view_id, document, revision, after, &bytes);
            }
            CoreEvent::EditCommandLine(request) => {
                self.install_buffer_commands(view_id);
                let command = self
                    .views
                    .get_mut(&view_id)
                    .expect("view checked")
                    .commands
                    .edit_command_line(&self.document, request)?;
                self.publish_buffer_commands(view_id);
                return Ok(CoreOutcome {
                    command: Some(command),
                    ..CoreOutcome::default()
                });
            }
            CoreEvent::SetInlineProperty {
                expected,
                property,
                enabled,
            } => {
                if self.list_selection_identity(view_id)? != expected {
                    return Err(CoreError::StaleLogicalSelection);
                }
                if let Some(selection) = self.table_selection(view_id)? {
                    return self.apply_table_edit(
                        view_id,
                        expected.document(),
                        expected.revision(),
                        crate::document::TableEditIntent::SetCellsInlineProperty {
                            table: selection.table,
                            rows: selection.rows(),
                            columns: selection.columns(),
                            property,
                            enabled,
                        },
                    );
                }
                if expected.kind() == LogicalSelectionKind::None {
                    let mut candidate = self.views[&view_id].commands.clone();
                    candidate.set_typing_properties(
                        &self.document,
                        vec![(
                            property,
                            crate::document::StylePropertyValue::Boolean(enabled),
                        )],
                    )?;
                    return self.publish_pending_typing(view_id, candidate);
                }
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::SetInlineProperty {
                        document: expected.document(),
                        revision: expected.revision(),
                        range: expected.range(),
                        property,
                        enabled,
                    },
                );
            }
            CoreEvent::SetStrikethrough { expected, enabled } => {
                if self.list_selection_identity(view_id)? != expected {
                    return Err(CoreError::StaleLogicalSelection);
                }
                if let Some(selection) = self.table_selection(view_id)? {
                    return self.apply_table_edit(
                        view_id,
                        expected.document(),
                        expected.revision(),
                        crate::document::TableEditIntent::SetCellsStrikethrough {
                            table: selection.table,
                            rows: selection.rows(),
                            columns: selection.columns(),
                            enabled,
                        },
                    );
                }
                if expected.kind() == LogicalSelectionKind::None {
                    let mut candidate = self.views[&view_id].commands.clone();
                    candidate.set_typing_properties(
                        &self.document,
                        vec![(
                            StyleProperty::CharacterStrikethrough,
                            crate::document::StylePropertyValue::Boolean(enabled),
                        )],
                    )?;
                    return self.publish_pending_typing(view_id, candidate);
                }
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::SetStrikethrough {
                        document: expected.document(),
                        revision: expected.revision(),
                        range: expected.range(),
                        enabled,
                    },
                );
            }
            CoreEvent::Composition(event) => {
                return self.handle_composition_event(view_id, event);
            }
            CoreEvent::PlaceCursor {
                document_revision,
                text_offset,
                affinity,
                extend_selection,
            } => {
                return self.place_cursor(
                    view_id,
                    document_revision,
                    text_offset,
                    affinity,
                    extend_selection,
                    false,
                    false,
                    None,
                );
            }
            CoreEvent::BeginPointerGesture {
                document_revision,
                text_offset,
                affinity,
            } => {
                return self.place_cursor(
                    view_id,
                    document_revision,
                    text_offset,
                    affinity,
                    false,
                    false,
                    true,
                    None,
                );
            }
            CoreEvent::SelectPointerWord {
                document_revision,
                text_offset,
                affinity,
                extend_selection,
            } => {
                return self.place_cursor(
                    view_id,
                    document_revision,
                    text_offset,
                    affinity,
                    extend_selection,
                    true,
                    false,
                    None,
                );
            }
            CoreEvent::SelectPointerRow {
                document_revision,
                layout_revision,
                y,
                extend_selection,
            } => {
                let range =
                    self.pointer_row_range(view_id, document_revision, layout_revision, y)?;
                return self.place_cursor(
                    view_id,
                    document_revision,
                    range.start,
                    BoundaryAffinity::Downstream,
                    extend_selection,
                    false,
                    false,
                    Some(range),
                );
            }
            CoreEvent::SelectAll { document, revision } => {
                return self.select_all(view_id, document, revision);
            }
            CoreEvent::GoToLine {
                document,
                revision,
                line,
            } => {
                return self.go_to_line(view_id, document, revision, line);
            }
            CoreEvent::NavigateHistory(navigation) => {
                return self.publish_atomically(view_id, |core| {
                    core.navigate_history(view_id, navigation)
                });
            }
            CoreEvent::SetFileFormat {
                document,
                revision,
                target,
            } => {
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::SetFileFormat {
                        document,
                        revision,
                        target,
                    },
                );
            }
            CoreEvent::SetDocumentMode {
                document,
                revision,
                mode,
            } => {
                return self.set_document_mode(view_id, document, revision, mode);
            }
            CoreEvent::SetEncoding {
                document,
                revision,
                target,
            } => {
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::SetEncoding {
                        document,
                        revision,
                        target,
                    },
                );
            }
            CoreEvent::TableEdit {
                document,
                revision,
                intent,
            } => {
                return self.publish_atomically(view_id, |core| {
                    core.apply_table_edit(view_id, document, revision, intent)
                });
            }
            CoreEvent::ToggleCheckbox {
                document,
                revision,
                at,
                block_id,
            } => {
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::ToggleCheckbox {
                        document,
                        revision,
                        at,
                        block_id,
                    },
                );
            }
            CoreEvent::TableSelectionEdit { expected, action } => {
                return self.publish_atomically(view_id, |core| {
                    core.apply_table_selection_edit(view_id, expected, action)
                });
            }
            CoreEvent::IndentList { expected, unindent } => {
                if self.list_selection_identity(view_id)? != expected {
                    return Err(CoreError::StaleLogicalSelection);
                }
                self.reject_table_block_formatting(&expected)?;
                if let Some(lines) = self.document.preview_code_lines(&expected.range())? {
                    // Code shifts its literal indentation by the view's 'shiftwidth'.
                    let commands = &self
                        .views
                        .get(&view_id)
                        .ok_or(CoreError::UnknownView(view_id))?
                        .commands;
                    let edits = self.document.preview_code_shift_edits(
                        &lines,
                        commands.indentation_options(),
                        |old| commands.shifted_indent_columns(old, 1, !unindent),
                    )?;
                    if edits.is_empty() {
                        return Ok(CoreOutcome::default());
                    }
                    return self.apply_native_model_request(
                        view_id,
                        ModelRequest::ApplyTextEdits {
                            document: expected.document(),
                            revision: expected.revision(),
                            edits,
                        },
                    );
                }
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::IndentList {
                        document: expected.document(),
                        revision: expected.revision(),
                        range: expected.range(),
                        unindent,
                    },
                );
            }
            CoreEvent::SetListStyle { expected, style } => {
                if self.list_selection_identity(view_id)? != expected {
                    return Err(CoreError::StaleLogicalSelection);
                }
                self.reject_table_block_formatting(&expected)?;
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::SetListStyle {
                        document: expected.document(),
                        revision: expected.revision(),
                        range: expected.range(),
                        style,
                    },
                );
            }
            CoreEvent::SetBlockQuote { expected, enabled } => {
                if self.list_selection_identity(view_id)? != expected {
                    return Err(CoreError::StaleLogicalSelection);
                }
                self.reject_table_block_formatting(&expected)?;
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::SetBlockQuote {
                        document: expected.document(),
                        revision: expected.revision(),
                        range: expected.range(),
                        enabled,
                    },
                );
            }
            CoreEvent::SetAlert { expected, kind } => {
                if self.list_selection_identity(view_id)? != expected {
                    return Err(CoreError::StaleLogicalSelection);
                }
                self.reject_table_block_formatting(&expected)?;
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::SetAlert {
                        document: expected.document(),
                        revision: expected.revision(),
                        range: expected.range(),
                        kind,
                    },
                );
            }
            CoreEvent::SetParagraphStyle { expected, style } => {
                if self.list_selection_identity(view_id)? != expected {
                    return Err(CoreError::StaleLogicalSelection);
                }
                self.reject_table_block_formatting(&expected)?;
                return self.apply_native_model_request(
                    view_id,
                    ModelRequest::SetParagraphStyle {
                        document: expected.document(),
                        revision: expected.revision(),
                        range: expected.range(),
                        style,
                    },
                );
            }
            CoreEvent::AssignNamedStyle {
                expected,
                style_sheet_revision,
                namespace,
                style,
            } => {
                if expected.kind() == LogicalSelectionKind::Cells {
                    if self.list_selection_identity(view_id)? != expected {
                        return Err(CoreError::StaleLogicalSelection);
                    }
                    self.validate_style_sheet_identity(
                        expected.document(),
                        expected.revision(),
                        style_sheet_revision,
                    )?;
                    if namespace != StyleNamespace::Character {
                        return Err(DocumentError::UnsupportedTableEdit(
                            "Table cells retain their structural paragraph style.",
                        )
                        .into());
                    }
                    let selection = self
                        .table_selection(view_id)?
                        .ok_or(CoreError::StaleLogicalSelection)?;
                    return self.apply_table_edit(
                        view_id,
                        expected.document(),
                        expected.revision(),
                        crate::document::TableEditIntent::AssignCellsNamedStyle {
                            table: selection.table,
                            rows: selection.rows(),
                            columns: selection.columns(),
                            style,
                        },
                    );
                }
                if namespace != StyleNamespace::Character {
                    self.reject_table_block_formatting(&expected)?;
                }
                let actual = if namespace == StyleNamespace::Character
                    && expected.kind() != LogicalSelectionKind::None
                {
                    self.active_linear_selection_identity(view_id)?
                        .ok_or(CoreError::StaleLogicalSelection)?
                } else {
                    self.list_selection_identity(view_id)?
                };
                if actual != expected {
                    return Err(CoreError::StaleLogicalSelection);
                }
                self.validate_style_sheet_identity(
                    expected.document(),
                    expected.revision(),
                    style_sheet_revision,
                )?;
                if namespace == StyleNamespace::Character
                    && expected.range().is_empty()
                    && !style.is_comment()
                {
                    self.document.validate_typing_named_style_at(
                        self.views[&view_id].commands.cursor(),
                        if self.views[&view_id].commands.mode() == Mode::Normal {
                            BoundaryAffinity::Downstream
                        } else {
                            self.views[&view_id].commands.insertion_boundary_affinity()
                        },
                        &style,
                    )?;
                    let mut candidate = self.views[&view_id].commands.clone();
                    // A collapsed native selection remains in its selection
                    // mode, but chooses future typing just like an ordinary caret.
                    if expected.kind() == LogicalSelectionKind::None {
                        candidate.set_typing_named_style(&self.document, style)?;
                    } else {
                        candidate.install_typing_style(Some(style), Vec::new());
                    }
                    return self.publish_pending_typing(view_id, candidate);
                }
                let pending_choice = (namespace == StyleNamespace::Character
                    && self
                        .views
                        .get(&view_id)
                        .expect("view checked")
                        .commands
                        .is_text_selection())
                .then(|| style.clone());
                let outcome = self.apply_native_model_request(
                    view_id,
                    ModelRequest::AssignNamedStyle {
                        document: expected.document(),
                        revision: expected.revision(),
                        range: expected.range(),
                        namespace,
                        style,
                    },
                )?;
                if let Some(style) = pending_choice {
                    // Select replacement deletes the selected source scopes
                    // before inserting. Retain the explicit choice so the new
                    // text cannot inherit the unselected adjacent character.
                    self.views
                        .get_mut(&view_id)
                        .expect("view checked")
                        .commands
                        .install_typing_style(Some(style), Vec::new());
                }
                return Ok(outcome);
            }
            CoreEvent::SetSelectionSemanticStyle {
                expected,
                style,
                enabled,
            } => {
                let value = match style {
                    SemanticInlineStyle::Strong => Some((
                        StyleProperty::CharacterBold,
                        crate::document::StylePropertyValue::Boolean(enabled),
                    )),
                    SemanticInlineStyle::Emphasis => Some((
                        StyleProperty::CharacterSlant,
                        crate::document::StylePropertyValue::FontSlant(if enabled {
                            crate::document::FontSlant::Italic
                        } else {
                            crate::document::FontSlant::Upright
                        }),
                    )),
                    _ => None,
                };
                let pending_typing = value.and_then(|(property, value)| {
                    self.select_typing_after_character_property(view_id, property, value)
                });
                let outcome =
                    self.set_selection_semantic_style(view_id, expected, style, enabled)?;
                self.publish_select_typing(view_id, pending_typing);
                return Ok(outcome);
            }
            CoreEvent::EditGeneratedStyle {
                document,
                revision,
                style_sheet_revision,
                namespace,
                style,
                edit,
            } => {
                return self.edit_generated_style(
                    view_id,
                    document,
                    revision,
                    style_sheet_revision,
                    namespace,
                    style,
                    edit,
                );
            }
            event => event,
        };
        let (event, clipboard_context) = match event {
            CoreEvent::InputWithClipboard { input, clipboard } => {
                (CoreEvent::Input(input), Some(clipboard))
            }
            event => (event, None),
        };
        if let CoreEvent::Input(input) = &event {
            if let Some(outcome) =
                self.handle_completion_input(view_id, input, clipboard_context.as_ref())?
            {
                return Ok(outcome);
            }
        }
        if let CoreEvent::Input(input) = &event {
            if self
                .views
                .get(&view_id)
                .is_some_and(|view| view.composition.is_some())
            {
                let continues_with_history = matches!(
                    (
                        self.views
                            .get(&view_id)
                            .expect("view existence checked above")
                            .commands
                            .mode(),
                        input,
                    ),
                    (
                        Mode::Normal,
                        InputEvent::Key(Key::Char('u') | Key::Ctrl('r' | 'R'))
                    )
                );
                let mut cancellation = self.cancel_composition_for_input(view_id, input)?;
                if !continues_with_history {
                    return Ok(cancellation);
                }
                let continued_event = clipboard_context.map_or_else(
                    || event.clone(),
                    |clipboard| CoreEvent::InputWithClipboard {
                        input: input.clone(),
                        clipboard,
                    },
                );
                let mut continued = self.handle(view_id, continued_event)?;
                cancellation
                    .composition_changes
                    .append(&mut continued.composition_changes);
                continued.composition_changes = cancellation.composition_changes;
                continued.layout_changed = true;
                return Ok(continued);
            }
        }
        let mut emitted_replay = None;
        let pointer_paste = matches!(&event, CoreEvent::PasteAtPointer { .. });
        let checkpoint = (pointer_paste
            || matches!(
                &event,
                CoreEvent::Input(_) | CoreEvent::InsertListParagraph { .. }
            ))
        .then(|| self.begin_input_publication());
        let mut result = if checkpoint.is_some() {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                #[cfg(test)]
                let panic_event = event.clone();
                #[cfg(test)]
                self.inject_input_panic(&panic_event, InputPanicStage::BeforeDispatch);
                let result = self.dispatch_core_event(
                    view_id,
                    event,
                    &clipboard_context,
                    &mut emitted_replay,
                );
                #[cfg(test)]
                self.inject_input_panic(&panic_event, InputPanicStage::AfterDispatch);
                #[cfg(test)]
                self.inject_input_panic(&panic_event, InputPanicStage::AfterNestedCommand);
                result
            }))
            .unwrap_or(Err(CoreError::InputPanic))
        } else {
            self.dispatch_core_event(view_id, event, &clipboard_context, &mut emitted_replay)
        };
        if let Some(checkpoint) = checkpoint {
            match &mut result {
                Ok(outcome)
                    if outcome.command.as_ref().is_some_and(|command| {
                        matches!(command.status, CommandStatus::NeedsMoreLayout(_))
                            || pointer_paste
                                && (command.status != CommandStatus::Complete
                                    || !command.cursor_moved)
                    }) =>
                {
                    self.rollback_input_publication(view_id, checkpoint, false, false);
                    if pointer_paste {
                        outcome.composition_changes.clear();
                    }
                }
                Ok(_) => self.document.commit_command_checkpoint(checkpoint.document),
                Err(error) => self.rollback_input_publication(
                    view_id,
                    checkpoint,
                    !pointer_paste,
                    *error == CoreError::InputPanic,
                ),
            }
        }
        let outcome = result?;
        let Some(plan) = emitted_replay else {
            return Ok(outcome);
        };
        if let ReplayPlan::ContinueAfterPublication(input) = plan {
            // Numeric literal input can finish with a visual motion, and a
            // confirmed :global prepares its next invocation's displayed rows.
            // Publish the first edit so the rest resolves in the new layout.
            // It is still the same physical key and must not be recorded twice
            // or introduce a compound-replay undo boundary.
            let mut accumulator = CoreOutcomeAccumulator::new(outcome);
            let recording_was_suppressed = self
                .views
                .get_mut(&view_id)
                .expect("input view remains attached")
                .commands
                .set_macro_recording_suppressed(true);
            let continued = self.dispatch_replay_input(view_id, input, clipboard_context.as_ref());
            self.views
                .get_mut(&view_id)
                .expect("input view remains attached")
                .commands
                .set_macro_recording_suppressed(recording_was_suppressed);
            accumulator.merge(continued)?;
            return Ok(accumulator.finish());
        }
        if self.replay_undo_floor.is_some() {
            debug_assert!(self.queued_replay.is_none());
            self.queued_replay = Some(plan);
            return Ok(outcome);
        }
        self.run_compound_replay(view_id, clipboard_context, outcome, plan)
    }

    /// One event remains tentative through controller rebasing and history
    /// restoration capture. Compound replay calls this boundary for each event,
    /// so an error never discards the successful prefix of a macro.
    fn dispatch_core_event(
        &mut self,
        view_id: ViewId,
        event: CoreEvent,
        clipboard_context: &Option<ClipboardCommandContext>,
        emitted_replay: &mut Option<ReplayPlan>,
    ) -> Result<CoreOutcome, CoreError> {
        if matches!(&event, CoreEvent::PasteAtPointer { .. }) {
            self.finalize_style_edit_group()?;
        }
        let parked = if matches!(
            &event,
            CoreEvent::Input(_)
                | CoreEvent::InsertListParagraph { .. }
                | CoreEvent::PasteAtPointer { .. }
        ) {
            self.install_buffer_commands(view_id);
            self.prepare_input_edit_group(view_id)
        } else {
            None
        };
        let result =
            self.dispatch_grouped_core_event(view_id, event, clipboard_context, emitted_replay);
        // A failed event is rolled back to its checkpoint afterwards, which
        // restores the parked unit's open state either way.
        self.restore_parked_edit_group(parked);
        result
    }

    fn dispatch_grouped_core_event(
        &mut self,
        view_id: ViewId,
        event: CoreEvent,
        clipboard_context: &Option<ClipboardCommandContext>,
        emitted_replay: &mut Option<ReplayPlan>,
    ) -> Result<CoreOutcome, CoreError> {
        let changes_text = matches!(
            &event,
            CoreEvent::Input(_)
                | CoreEvent::InsertListParagraph { .. }
                | CoreEvent::PasteAtPointer { .. }
        );
        let history_before = changes_text.then(|| self.document.history_status().current);
        let edit_group_depth_before = self.document.edit_group_depth();
        let edit_group_generation_before = self.document.edit_group_generation();
        let active_position_state = if changes_text {
            let view = self
                .views
                .get(&view_id)
                .expect("view existence checked above");
            Some((
                view.commands.clone(),
                view.commands.capture_position_anchors(&self.document)?,
            ))
        } else {
            None
        };
        let invoking_restoration_before =
            active_position_state.as_ref().map(|(commands, anchors)| {
                commands
                    .substitute_confirmation_history(&self.document)
                    .cloned()
                    .unwrap_or_else(|| anchors.history_snapshot())
            });
        let inactive_positions = if changes_text {
            let others = self
                .views
                .keys()
                .copied()
                .filter(|id| *id != view_id)
                .collect::<Vec<_>>();
            self.capture_view_anchors(
                others.into_iter(),
                CommandInterpreter::capture_position_anchors,
            )?
        } else {
            Vec::new()
        };
        let outcome: Result<CoreOutcome, CoreError> = match event {
            CoreEvent::ReadFile { .. } => unreachable!("read completion handled before dispatch"),
            CoreEvent::EditCommandLine(_) => {
                unreachable!("prompt edits handled before document/layout dispatch")
            }
            CoreEvent::Resize { width, height } => {
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("view existence checked above");
                let same_size = width == view.layout.width() && height == view.layout.height();
                if !same_size {
                    update_viewport_anchor(&self.document, view);
                }
                let requirements = inspect_layout_provider(&view.engine);
                let current =
                    current_snapshot_for_layout(&self.document, &view.layout, requirements);
                if same_size && current.is_some() {
                    // AppKit can lay out its unchanged surface after every key.
                    // A current viewport needs neither another shaping pass nor
                    // cancellation of useful intrinsic-width refinement.
                    Ok(CoreOutcome::default())
                } else {
                    let caret = (view.commands.cursor(), view.commands.boundary_affinity());
                    let horizontal_focus = view
                        .layout
                        .snapshot()
                        .filter(|snapshot| {
                            snapshot.document_id == self.document.id()
                                && snapshot.document_revision == self.document.revision()
                        })
                        .and_then(|snapshot| {
                            snapshot.logical_endpoint_geometry(caret.0, caret.1).ok()
                        })
                        .filter(|geometry| {
                            geometry.rect.x >= view.layout.viewport_left()
                                && geometry.rect.x
                                    <= view.layout.viewport_left() + view.layout.width()
                                && geometry.rect.y + geometry.rect.height
                                    >= view.layout.viewport_top()
                                && geometry.rect.y
                                    <= view.layout.viewport_top() + view.layout.height()
                        })
                        .map(|geometry| (caret.0, Some(geometry.rect.x)));
                    // A scrolled view showing the document end stays pinned to
                    // it. A fitting document instead retains its top origin.
                    // Both requests preserve an explicit horizontal caret focus;
                    // source anchors inside giant table cells need not remain
                    // covered after their provisional columns are refined.
                    let text_len = self.document.projection().text_tree().byte_len();
                    // An acknowledged image publication uses the same-size
                    // Resize entry point only to replace stale render geometry.
                    // Growing an image must preserve the visible row's top,
                    // even if its old placeholder happened to fit at EOF.
                    let image_resource_refresh = same_size
                        && view.layout.height_metrics_match(
                            requirements.measurement_environment_id,
                            requirements.metrics_generation,
                        )
                        && view.layout.snapshot().is_some_and(|snapshot| {
                            snapshot.metrics_generation != requirements.metrics_generation
                        });
                    let top = view.layout.viewport_top();
                    let at_end = !image_resource_refresh
                        && view.layout.snapshot().is_some_and(|snapshot| {
                            snapshot.document_id == self.document.id()
                                && snapshot.document_revision == self.document.revision()
                                && snapshot
                                    .rows
                                    .last()
                                    .is_some_and(|row| row.text_range.end == text_len)
                                && snapshot.coverage.vertical_range().is_some_and(|coverage| {
                                    view.layout.viewport_top() + view.layout.height()
                                        >= coverage.end - 0.5
                                })
                        });
                    let (left, before) = (
                        view.layout.viewport_left(),
                        view.layout.configuration_generation(),
                    );
                    // The shorter pane's last row can be on screen anywhere
                    // in the shared track. Resize against the pair's extent.
                    let resize_origin = if view.layout.has_shared_scroll_range() {
                        let at_shared_end = top > 0.0
                            && view
                                .layout
                                .maximum_viewport_top()
                                .is_some_and(|maximum| (maximum - top).abs() <= 0.5);
                        Some(if at_shared_end { f32::MAX } else { top })
                    } else {
                        at_end.then_some(if top == 0.0 { 0.0 } else { f32::MAX })
                    };
                    view.layout.resize(width, height);
                    if view.layout.configuration_generation() != before {
                        cancel_active_layout_work(view);
                    }
                    if let Some(origin) = resize_origin {
                        self.materialize_requested_viewport_with_focus(
                            view_id,
                            left,
                            origin,
                            horizontal_focus,
                        )?;
                        if horizontal_focus.is_some() {
                            let view = self.views.get_mut(&view_id).expect("validated view");
                            if let Some(geometry) = view.layout.snapshot().and_then(|snapshot| {
                                snapshot.logical_endpoint_geometry(caret.0, caret.1).ok()
                            }) {
                                let left = view.layout.reveal_viewport_left(
                                    geometry.rect.x
                                        ..geometry.rect.x
                                            + geometry
                                                .rect
                                                .width
                                                .max(crate::layout::CARET_REVEAL_WIDTH),
                                    geometry.rect.x,
                                );
                                view.layout.set_viewport_left(left)?;
                                update_viewport_anchor(&self.document, view);
                            }
                        }
                    } else {
                        self.materialize_immediate_viewport_with_focus(
                            view_id,
                            ImmediateLayoutIntent::PreserveViewport,
                            horizontal_focus.is_some(),
                        )?;
                    }
                    self.rematerialize_active_composition(view_id, true)?;
                    Ok(CoreOutcome {
                        layout_changed: true,
                        ..CoreOutcome::default()
                    })
                }
            }
            CoreEvent::SetScale(scale) => {
                let changed = {
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("view existence checked above");
                    let before = view.layout.configuration_generation();
                    view.layout.set_scale(scale)?;
                    let changed = view.layout.configuration_generation() != before;
                    if changed {
                        update_viewport_anchor(&self.document, view);
                        cancel_active_layout_work(view);
                    }
                    changed
                };
                if changed {
                    self.materialize_immediate_viewport(
                        view_id,
                        ImmediateLayoutIntent::PreserveViewport,
                    )?;
                    self.rematerialize_active_composition(view_id, true)?;
                }
                Ok(CoreOutcome {
                    layout_changed: changed,
                    ..CoreOutcome::default()
                })
            }
            CoreEvent::SetFindPattern(pattern) => {
                if pattern.is_empty() {
                    return Err(CoreError::NoVisualSelection);
                }
                self.install_buffer_commands(view_id);
                let accepted = self
                    .views
                    .get_mut(&view_id)
                    .expect("view existence checked above")
                    .commands
                    .set_literal_search_pattern(&pattern);
                if !accepted {
                    return Err(CoreError::NoVisualSelection);
                }
                self.publish_buffer_commands(view_id);
                Ok(CoreOutcome::default())
            }
            CoreEvent::RevealSelection => {
                let mode = self
                    .views
                    .get(&view_id)
                    .expect("view existence checked above")
                    .commands
                    .mode();
                if !matches!(
                    mode,
                    Mode::VisualCharacter | Mode::VisualLine | Mode::VisualBlock
                ) {
                    return Err(CoreError::NoVisualSelection);
                }
                let (before_top, before_left, before_layout) = {
                    let layout = &self
                        .views
                        .get(&view_id)
                        .expect("view existence checked above")
                        .layout;
                    (
                        layout.viewport_top(),
                        layout.viewport_left(),
                        layout.snapshot().map(|snapshot| snapshot.revision),
                    )
                };
                self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::RevealCaret)?;
                let layout = &self
                    .views
                    .get(&view_id)
                    .expect("view remains attached after selection reveal")
                    .layout;
                Ok(CoreOutcome {
                    layout_changed: layout.viewport_top() != before_top
                        || layout.viewport_left() != before_left
                        || layout.snapshot().map(|snapshot| snapshot.revision) != before_layout,
                    ..CoreOutcome::default()
                })
            }
            CoreEvent::SetMarkdownAutodetect(enabled) => {
                self.views
                    .get_mut(&view_id)
                    .expect("view checked")
                    .commands
                    .set_markdown_autodetect(enabled);
                Ok(CoreOutcome::default())
            }
            CoreEvent::SetSmartHome(enabled) => {
                self.views
                    .get_mut(&view_id)
                    .expect("view checked")
                    .commands
                    .set_smart_home(enabled);
                Ok(CoreOutcome::default())
            }
            CoreEvent::SetSmartQuotes(enabled) => {
                self.views
                    .get_mut(&view_id)
                    .expect("view checked")
                    .commands
                    .set_smart_quotes(enabled);
                Ok(CoreOutcome::default())
            }
            CoreEvent::SetLineMode(mode) => {
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("view existence checked above");
                view.commands.set_line_mode(&self.document, mode)?;
                Ok(CoreOutcome::default())
            }
            CoreEvent::SetWrap(wrap) => {
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("view existence checked above");
                if wrap != view.layout.wrap() {
                    update_viewport_anchor(&self.document, view);
                }
                let before = view.layout.configuration_generation();
                view.layout.set_wrap(wrap);
                view.commands.set_layout_options(view.layout.wrap());
                if view.layout.configuration_generation() != before {
                    cancel_active_layout_work(view);
                }
                self.materialize_immediate_viewport(
                    view_id,
                    ImmediateLayoutIntent::PreserveViewport,
                )?;
                self.rematerialize_active_composition(view_id, true)?;
                Ok(CoreOutcome {
                    layout_changed: true,
                    ..CoreOutcome::default()
                })
            }
            CoreEvent::SetViewportOrigin { left, top } => {
                // Validate every requested component before checking coverage
                // or mutating either coordinate. Vertical layout is staged so
                // a combined event remains atomic on every later failure.
                if !left.is_finite() || top.is_some_and(|top| !top.is_finite()) {
                    return Err(CoreError::Layout(LayoutError::InvalidGeometry));
                }
                let (previous_left, previous_top, previous_layout_revision) = {
                    let view = self
                        .views
                        .get(&view_id)
                        .expect("view existence checked above");
                    (
                        view.layout.viewport_left(),
                        view.layout.viewport_top(),
                        view.layout.snapshot().map(|snapshot| snapshot.revision),
                    )
                };
                if let Some(top) = top {
                    self.materialize_requested_viewport(view_id, left, top)?;
                    let layout = &mut self.views.get_mut(&view_id).expect("validated view").layout;
                    layout.diff_scroll_request =
                        layout.has_shared_scroll_range().then_some(top.max(0.0));
                } else {
                    let sparse = self.views[&view_id]
                        .layout
                        .snapshot()
                        .is_some_and(|snapshot| snapshot.has_horizontal_materialization());
                    if sparse {
                        self.materialize_requested_viewport(view_id, left, previous_top)?;
                    } else {
                        self.views
                            .get_mut(&view_id)
                            .expect("view existence checked above")
                            .layout
                            .set_viewport_left(left)?;
                    }
                }
                self.rematerialize_active_composition(view_id, false)?;
                let view = self
                    .views
                    .get_mut(&view_id)
                    .expect("view existence checked above");
                Ok(CoreOutcome {
                    layout_changed: view.layout.viewport_left() != previous_left
                        || view.layout.viewport_top() != previous_top
                        || view.layout.snapshot().map(|snapshot| snapshot.revision)
                            != previous_layout_revision,
                    ..CoreOutcome::default()
                })
            }
            event @ (CoreEvent::Input(_)
            | CoreEvent::InsertListParagraph { .. }
            | CoreEvent::PasteAtPointer { .. }) => {
                let (input, pointer_paste) = match event {
                    CoreEvent::Input(input) => (Some(input), None),
                    CoreEvent::PasteAtPointer {
                        offset,
                        affinity,
                        clipboard,
                        ..
                    } => (None, Some(((offset, affinity), clipboard))),
                    _ => (None, None),
                };
                let mut composition_changes = Vec::new();
                if pointer_paste.is_some() {
                    self.discard_completion(view_id);
                    if self.views[&view_id].composition.is_some() {
                        composition_changes = self
                            .handle_composition_event(view_id, CompositionEvent::Cancel)?
                            .composition_changes;
                    }
                }
                let was_visual_block = self.views[&view_id]
                    .commands
                    .active_visual_block_endpoint_offsets()
                    .is_some();
                let (requires_layout, layout_intent, target_geometry_only) = {
                    let target_view = self
                        .views
                        .get(&view_id)
                        .expect("view existence checked above");
                    let requires_layout =
                        input.as_ref().is_some_and(|input| {
                            target_view.commands.requires_layout_for_input(
                                &self.document,
                                input,
                                clipboard_context.as_ref(),
                            )
                        }) || pointer_paste.as_ref().is_some_and(|(_, clipboard)| {
                            target_view
                                .commands
                                .pointer_paste_requires_layout(&self.document, clipboard)
                        });
                    let intent = if pointer_paste.is_some()
                        || input.as_ref().is_some_and(|input| {
                            target_view.commands.layout_input_preserves_viewport(input)
                        }) {
                        ImmediateLayoutIntent::PreserveViewport
                    } else {
                        ImmediateLayoutIntent::RevealCaret
                    };
                    (
                        requires_layout,
                        intent,
                        input.as_ref().is_some_and(|input| {
                            target_view.commands.is_ex_address_layout_input(input)
                                || target_view
                                    .commands
                                    .is_counted_viewport_alignment_input(input)
                        }),
                    )
                };
                let layout_is_stale = if requires_layout {
                    self.ensure_command_layout(view_id, layout_intent, target_geometry_only)?
                } else {
                    false
                };
                self.retire_syntax_baseline_anchors();
                let target_view = self
                    .views
                    .get_mut(&view_id)
                    .expect("view existence checked above");
                update_viewport_anchor(&self.document, target_view);
                if pointer_paste.is_some()
                    || matches!(
                        input,
                        Some(InputEvent::Key(
                            crate::command::Key::PasteClipboard
                                | crate::command::Key::PasteClipboardMatchingStyle
                        ))
                    )
                {
                    if let Some(viewport) = &mut target_view.viewport_anchor {
                        // A paste at the first visible boundary should grow
                        // down the page, like incremental typing. Other views
                        // still follow their existing text after insertion.
                        viewport.anchor = self.document.text_anchor(
                            self.document.text_point(viewport.anchor.offset())?,
                            Association::BeforeInsertion,
                            viewport.anchor.affinity(),
                            viewport.anchor.deletion_recovery(),
                        )?;
                    }
                }
                let before = self.document.revision();
                let old_viewport_top = target_view.layout.viewport_top();
                let (command_result, committed_position_map) =
                    self.document
                        .capture_position_maps(|document| -> Result<_, CoreError> {
                            let mut context = if requires_layout {
                                let snapshot = target_view
                                    .layout
                                    .snapshot()
                                    .expect("required layout was just made exact");
                                let viewport = Viewport::new(
                                    target_view.layout.viewport_top(),
                                    target_view.layout.height(),
                                )?;
                                Some(
                                    LayoutCommandContext::new(
                                        snapshot,
                                        target_view.layout.wrap(),
                                        viewport,
                                    )
                                    .with_viewport_left(target_view.layout.viewport_left()),
                                )
                            } else {
                                None
                            };
                            let step = if let Some(input) = input {
                                target_view.commands.handle_for_core(
                                    document,
                                    input,
                                    context.as_mut(),
                                    clipboard_context.as_ref(),
                                )?
                            } else if let Some((point, clipboard)) = &pointer_paste {
                                target_view.commands.paste_at_pointer_for_core(
                                    document,
                                    context.as_ref(),
                                    *point,
                                    clipboard,
                                )?
                            } else {
                                target_view
                                    .commands
                                    .insert_list_paragraph_for_core(document)?
                            };
                            Ok(match context {
                                Some(context) => (
                                    step,
                                    context.viewport().top,
                                    context.viewport_command(),
                                    context.requested_viewport_left(),
                                ),
                                None => (step, old_viewport_top, false, None),
                            })
                        });
                // Always finish the capture before propagating a controller
                // error. A failed model operation contributes no transition;
                // a compound command which deliberately retains earlier
                // commits still leaves a complete exact map available to the
                // coordinator once its error policy is published.
                let (step, viewport_top, viewport_command, requested_left) = command_result?;
                let CommandStep {
                    output: command,
                    replay,
                } = step;
                *emitted_replay = replay;
                if matches!(command.status, CommandStatus::NeedsMoreLayout(_)) {
                    debug_assert_eq!(self.document.revision(), before);
                    if let Some((checkpoint, _)) = active_position_state.as_ref() {
                        target_view
                            .commands
                            .restore_pending_layout_checkpoint(checkpoint);
                    }
                    target_view.layout.set_viewport_top(old_viewport_top)?;
                    return Ok(CoreOutcome {
                        command: Some(command),
                        layout_changed: layout_is_stale,
                        ..CoreOutcome::default()
                    });
                }
                target_view.layout.set_viewport_top(viewport_top)?;
                let mut option_layout_changed = false;
                let mut buffer_whitespace_changed = false;
                if let Some(ex) = command.ex_outcome.as_ref() {
                    for effect in &ex.option_effects {
                        match (&effect.name, &effect.new_value) {
                            (_, ExOptionValue::VisibleWhitespace(_)) => {
                                option_layout_changed = true;
                            }
                            (_, ExOptionValue::Indentation(value)) => {
                                if let ExOptionValue::Indentation(old) = &effect.old_value {
                                    buffer_whitespace_changed |=
                                        old.effective().tabstop != value.effective().tabstop;
                                    option_layout_changed |= buffer_whitespace_changed;
                                }
                            }
                            (ExOptionName::Wrap, ExOptionValue::Boolean(value)) => {
                                let changed = target_view.layout.wrap() != *value;
                                option_layout_changed |= changed;
                                if changed {
                                    cancel_active_layout_work(target_view);
                                }
                                target_view.layout.set_wrap(*value);
                            }
                            _ => {}
                        }
                    }
                }
                let changed = self.document.revision() != before;
                // Ordinary edits keep the viewport's text anchor. Pinning the
                // editing baseline would turn intentional paragraph/font changes
                // into scrolling of otherwise unchanged surrounding content.
                let cursor_moved = command.cursor_moved;
                if !changed
                    && (cursor_moved || viewport_command || command.revealed_search_match.is_some())
                {
                    target_view.diff_edit_viewport = None;
                }
                let history_navigation = command.history_navigation;
                // Search prompts temporarily change mode while retaining the
                // rectangle and its exact layout. Release dense geometry only
                // when the command actually discards that selection.
                let command_requests_relayout =
                    was_visual_block && target_view.commands.visual_block().is_none();
                let command_requests_reveal = command.revealed_search_match.is_some()
                    || (!viewport_command || changed) && (changed || cursor_moved);
                let command_presentation_intent = if command_requests_reveal && changed {
                    ImmediateLayoutIntent::PreserveViewportAndRevealCaret
                } else if command_requests_reveal {
                    ImmediateLayoutIntent::RevealCaret
                } else {
                    ImmediateLayoutIntent::PreserveViewport
                };
                let viewport_changed = target_view.layout.viewport_top() != old_viewport_top;
                let mut remains_in_edit =
                    target_view.commands.holds_input_edit_group(&self.document);
                if let Some(floor) = self.replay_undo_floor {
                    debug_assert!(
                        history_navigation || self.document.edit_group_depth() >= floor,
                        "compound replay closed its coordinator-owned undo group"
                    );
                } else if remains_in_edit {
                    self.edit_group_owner = Some(view_id);
                } else if self.edit_group_owner == Some(view_id) {
                    self.document.close_edit_group();
                    self.edit_group_owner = None;
                }
                let mut outcome = CoreOutcome {
                    command: Some(command),
                    document_changed: changed,
                    composition_changes,
                    layout_changed: layout_is_stale
                        || changed
                        || option_layout_changed
                        || command_requests_relayout
                        || command_requests_reveal
                        || viewport_changed,
                    ..CoreOutcome::default()
                };
                let mut rebased = Vec::with_capacity(inactive_positions.len());
                let mut change_offset = None;
                let mut affected_range = None;
                if changed {
                    // The source publication is the invalidation point for
                    // every attached view, not only the invoking one.
                    self.cancel_all_active_layout_work();
                    let revision = self.document.revision();
                    if committed_position_map.document() != self.document.id()
                        || committed_position_map.source_revision() != before
                        || committed_position_map.target_revision() != revision
                    {
                        return Err(CoreError::Position(PositionError::WrongSnapshot {
                            expected: revision,
                            actual: committed_position_map.target_revision(),
                        }));
                    }
                    let map = committed_position_map;
                    outcome.position_map = Some(map.clone());
                    if map.domain() == crate::document::PositionDomain::FormattedText {
                        let mut ranges = map.replacements().map(|(_, new)| new);
                        if let Some(first) = ranges.next() {
                            affected_range = Some(ranges.fold(first, |all, next| {
                                all.start.min(next.start)..all.end.max(next.end)
                            }));
                        }
                    }
                    if !history_navigation
                        && map.domain() == crate::document::PositionDomain::FormattedText
                    {
                        change_offset = map.replacements().last().map(|(_, new)| new.start);
                    }
                    if let Some((checkpoint, anchors)) = active_position_state {
                        let commands = &mut self
                            .views
                            .get_mut(&view_id)
                            .expect("invoking view remains attached during serial dispatch")
                            .commands;
                        if !commands.rebase_unchanged_persistent_positions(
                            &self.document,
                            &checkpoint,
                            &anchors,
                            &map,
                            cursor_moved,
                        )? {
                            return Err(CoreError::Position(PositionError::WrongSnapshot {
                                expected: before,
                                actual: anchors.revision(),
                            }));
                        }
                    }
                    for (id, anchors) in inactive_positions {
                        let mut commands = self
                            .views
                            .get(&id)
                            .expect("captured view remains attached during serial dispatch")
                            .commands
                            .clone();
                        let transition = self.view_transition(id, &map, anchors.revision());
                        if !commands.apply_position_map(&anchors, &transition)? {
                            // Captures and the map are both prepared against
                            // `before`; a mismatch means the serial coordinator
                            // invariant was violated. Do not partially publish
                            // any of the prepared controller states.
                            return Err(CoreError::Position(PositionError::WrongSnapshot {
                                expected: before,
                                actual: anchors.revision(),
                            }));
                        }
                        let previous = self.document.focus();
                        self.focus_view(id);
                        let recovered = commands
                            .recover_physical_cursor_display(&self.document)
                            .and_then(|_| {
                                commands
                                    .capture_position_anchors(&self.document)
                                    .map(|_| ())
                            })
                            .and_then(|()| {
                                commands.recover_physical_cursor_display(&self.document)
                            });
                        commands.follow_format_line_mode(self.document.format());
                        self.document.set_focus(previous);
                        recovered?;
                        rebased.push((id, commands));
                    }
                    let history_after = self.document.history_status().current;
                    if history_navigation {
                        let restoration = self
                            .document
                            .history_restoration_between(
                                history_before
                                    .expect("input events capture their starting history node")
                                    .node,
                                history_after.node,
                            )?
                            .expect("a successful history navigation traverses a recorded edge");
                        self.views
                            .get_mut(&view_id)
                            .expect("invoking view remains attached during serial dispatch")
                            .commands
                            .apply_history_restoration(&self.document, &restoration)?;
                        let format = self.document.format();
                        self.views
                            .get_mut(&view_id)
                            .expect("invoking view remains attached during serial dispatch")
                            .commands
                            .follow_format_line_mode(format);
                        // A one-shot Normal command entered through Insert
                        // Ctrl-O may have reopened its edit group before the
                        // coordinator installs the history-owned state. Undo
                        // and redo always finalize that transient group and
                        // leave the invoking view in Normal mode.
                        self.document.close_edit_group();
                        self.edit_group_owner = None;
                        self.edit_group_restoration = None;
                        // A successful history transaction closes the current
                        // compound edit group in the model. Leave no stale
                        // floor behind; the replay driver opens a fresh
                        // restoration segment only after this outcome has
                        // been completely published.
                        self.replay_undo_floor = None;
                        remains_in_edit = false;
                    } else {
                        let generation_after = self.document.edit_group_generation();
                        let before_restoration = self
                            .edit_group_restoration
                            .as_ref()
                            .filter(|open| {
                                edit_group_depth_before > 0
                                    && open.generation == edit_group_generation_before
                                    && generation_after == edit_group_generation_before
                            })
                            .map(|open| open.before.clone())
                            .unwrap_or_else(|| {
                                invoking_restoration_before
                                    .clone()
                                    .expect("input events capture invoking restoration state")
                            });
                        let after_restoration = self
                            .views
                            .get(&view_id)
                            .expect("invoking view remains attached during serial dispatch")
                            .commands
                            .capture_history_restoration(&self.document)?;
                        self.document.attach_history_restoration(
                            history_after.node,
                            HistoryRestoration::new(before_restoration, after_restoration),
                        )?;
                    }
                    self.rebase_viewport_anchors(&map)?;
                }
                if !changed && !remains_in_edit {
                    if let Some(open) = self.edit_group_restoration.as_ref() {
                        let current = self.document.history_status().current;
                        if current != open.parent {
                            let after = self
                                .views
                                .get(&view_id)
                                .expect("invoking view remains attached during serial dispatch")
                                .commands
                                .capture_history_restoration(&self.document)?;
                            self.document.attach_history_restoration(
                                current.node,
                                HistoryRestoration::new(open.before.clone(), after),
                            )?;
                        }
                    }
                }
                if remains_in_edit {
                    let generation = self.document.edit_group_generation();
                    let retains_current_origin = self
                        .edit_group_restoration
                        .as_ref()
                        .is_some_and(|open| open.generation == generation);
                    if !retains_current_origin {
                        let group_began_from_this_event = edit_group_depth_before == 0
                            && generation == edit_group_generation_before.saturating_add(1);
                        let resumed_after_normal_once = remains_in_edit
                            && group_began_from_this_event
                            && self
                                .views
                                .get(&view_id)
                                .expect("invoking view remains attached during serial dispatch")
                                .commands
                                .reopened_group_after_insert_normal_once();
                        let (before, parent) = if resumed_after_normal_once {
                            // Ctrl-O's Normal command has already finished;
                            // `finish_insert_normal_once` opened a fresh edit
                            // group for subsequent typed text. Its restoration
                            // baseline is the post-command revision/cursor,
                            // never the snapshot from before the Normal
                            // command (which may be an older source revision).
                            (
                                self.views
                                    .get(&view_id)
                                    .expect("invoking view remains attached during serial dispatch")
                                    .commands
                                    .capture_history_restoration(&self.document)?,
                                self.document.history_status().current,
                            )
                        } else if self.edit_group_restoration.is_none()
                            && (generation == edit_group_generation_before
                                || group_began_from_this_event)
                        {
                            (
                                invoking_restoration_before
                                    .clone()
                                    .expect("input events capture invoking restoration state"),
                                history_before
                                    .expect("input events capture their starting history node"),
                            )
                        } else {
                            (
                                self.views
                                    .get(&view_id)
                                    .expect("invoking view remains attached during serial dispatch")
                                    .commands
                                    .capture_history_restoration(&self.document)?,
                                self.document.history_status().current,
                            )
                        };
                        self.edit_group_restoration = Some(OpenGroupRestoration {
                            generation,
                            parent,
                            before,
                        });
                    }
                } else if self.replay_undo_floor.is_none() {
                    self.edit_group_restoration = None;
                }
                // All fallible controller/history publication checks have
                // succeeded. Presentation sessions can now be invalidated.
                for (id, commands) in rebased {
                    self.views
                        .get_mut(&id)
                        .expect("prepared view remains attached during serial dispatch")
                        .commands = commands;
                }
                // Offsets of the acting projection, translated into each view's.
                let acting_kind = self.document.kind_for(self.views[&view_id].presentation);
                let previous_focus = self.document.focus();
                if let Some(range) = affected_range {
                    let semantic_marks = (!history_navigation)
                        .then(|| {
                            self.views[&view_id]
                                .commands
                                .affected_change_marks(&self.document)
                        })
                        .flatten();
                    let continuing = edit_group_depth_before > 0
                        && self.document.edit_group_generation() == edit_group_generation_before
                        && matches!(
                            self.views[&view_id].commands.mode(),
                            Mode::Insert | Mode::Replace
                        );
                    for view in self.views.values_mut() {
                        let kind = self.document.kind_for(view.presentation);
                        let translate =
                            |offset| self.document.translate_offset(acting_kind, kind, offset);
                        let (Some(start), Some(end)) =
                            (translate(range.start), translate(range.end))
                        else {
                            continue;
                        };
                        let semantic_marks = semantic_marks.as_ref().and_then(|range| {
                            Some(crate::command::AffectedMarks {
                                start: translate(range.start)?,
                                end: translate(range.end)?,
                            })
                        });
                        self.document.set_focus(view.presentation);
                        view.commands.note_affected_range(
                            &self.document,
                            start.min(end)..start.max(end),
                            continuing,
                            !history_navigation,
                        );
                        if let Some(range) = semantic_marks {
                            view.commands.publish_affected_change_marks(range);
                        }
                    }
                    self.document.set_focus(previous_focus);
                }
                if let Some(offset) = change_offset {
                    // Every view of the buffer shares the change list (`g;`).
                    // Typing that continues an open edit group stays one unit.
                    let generation = self.document.edit_group_generation();
                    let new_unit = !(edit_group_depth_before > 0
                        && generation == edit_group_generation_before);
                    for (id, view) in &mut self.views {
                        let kind = self.document.kind_for(view.presentation);
                        let Some(offset) =
                            self.document.translate_offset(acting_kind, kind, offset)
                        else {
                            continue;
                        };
                        self.document.set_focus(view.presentation);
                        view.commands.note_change(
                            &self.document,
                            offset,
                            *id == view_id,
                            generation,
                            new_unit,
                        );
                    }
                    self.document.set_focus(previous_focus);
                }
                if changed {
                    for (id, view) in &mut self.views {
                        if *id == view_id {
                            continue;
                        }
                        if let Some(session) = view.composition.take() {
                            view.composition_layout = None;
                            outcome.composition_changes.push(ViewCompositionChange {
                                view: *id,
                                outcome: ViewCompositionOutcome::Invalidated {
                                    reason: CompositionCancelReason::ExternalDocumentChange,
                                    base_revision: session.base_revision(),
                                    current_revision: self.document.revision(),
                                },
                            });
                        }
                    }
                }
                self.publish_buffer_commands(view_id);
                if let Some(left) = requested_left {
                    // Horizontal `z` commands own the new origin; materialize
                    // sparse long-line geometry for it like explicit scrolling.
                    let top = self.views[&view_id].layout.viewport_top();
                    let previous = self.views[&view_id].layout.viewport_left();
                    match self.materialize_requested_viewport(view_id, left, top) {
                        Ok(()) => {
                            outcome.layout_changed |=
                                self.views[&view_id].layout.viewport_left() != previous
                        }
                        Err(error) => self.record_presentation_error(view_id, error),
                    }
                }
                if buffer_whitespace_changed && !changed {
                    for id in self
                        .views
                        .keys()
                        .copied()
                        .filter(|id| *id != view_id)
                        .collect::<Vec<_>>()
                    {
                        let result = self
                            .materialize_immediate_viewport(
                                id,
                                ImmediateLayoutIntent::PreserveViewport,
                            )
                            .and_then(|_| self.rematerialize_active_composition(id, false));
                        if let Err(error) = result {
                            self.record_presentation_error(id, error);
                        }
                    }
                }
                let presentation_result = if changed {
                    self.materialize_views_after_document_change(
                        view_id,
                        if history_navigation {
                            ImmediateLayoutIntent::PreserveViewport
                        } else {
                            command_presentation_intent
                        },
                    );
                    if history_navigation {
                        self.reveal_history_change(
                            view_id,
                            outcome
                                .position_map
                                .as_ref()
                                .expect("changed history has a position map"),
                            history_before
                                .expect("history input captures its starting node")
                                .node,
                        )
                    } else {
                        Ok(())
                    }
                } else if option_layout_changed || command_requests_relayout {
                    self.materialize_immediate_viewport(view_id, command_presentation_intent)
                } else if command_requests_reveal
                    && self.open_collapsed_at_caret(view_id).unwrap_or(false)
                {
                    // The caret moved onto collapsed context, which is now shown.
                    self.materialize_immediate_viewport(view_id, ImmediateLayoutIntent::RevealCaret)
                } else if command_requests_reveal {
                    let reveal = {
                        let view = self
                            .views
                            .get_mut(&view_id)
                            .expect("invoking view remains attached during serial dispatch");
                        viewport::reveal_caret_row(&self.document, view)
                    };
                    match reveal {
                        Ok(()) => {
                            let view = self
                                .views
                                .get_mut(&view_id)
                                .expect("invoking view remains attached during serial dispatch");
                            update_viewport_anchor(&self.document, view);
                            Ok(())
                        }
                        Err(LayoutError::OutsideMaterializedCoverage) => self
                            .materialize_immediate_viewport(
                                view_id,
                                ImmediateLayoutIntent::RevealCaret,
                            ),
                        Err(error) => Err(CoreError::Layout(error)),
                    }
                } else if target_geometry_only
                    && !viewport_command
                    && self.views[&view_id]
                        .layout
                        .snapshot()
                        .is_some_and(|snapshot| {
                            snapshot.missing_viewport_edges(
                                old_viewport_top,
                                self.views[&view_id].layout.height(),
                            ) != (false, false)
                        })
                {
                    self.materialize_immediate_viewport(
                        view_id,
                        ImmediateLayoutIntent::PreserveViewport,
                    )
                } else {
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("invoking view remains attached during serial dispatch");
                    update_viewport_anchor(&self.document, view);
                    Ok(())
                };
                if let Err(error) = presentation_result {
                    // Model/controller publication is complete. Retain the
                    // previous immutable snapshot and surface only a view
                    // presentation diagnostic, matching the existing commit
                    // failure policy.
                    self.record_presentation_error(view_id, error);
                }
                Ok(outcome)
            }
            CoreEvent::Composition(_) => {
                unreachable!("composition events return before ordinary dispatch")
            }
            CoreEvent::PlaceCursor { .. }
            | CoreEvent::BeginPointerGesture { .. }
            | CoreEvent::SelectPointerWord { .. }
            | CoreEvent::SelectPointerRow { .. } => {
                unreachable!("pointer placements return before ordinary dispatch")
            }
            CoreEvent::SelectAll { .. } => {
                unreachable!("native whole-document selection returns before ordinary dispatch")
            }
            CoreEvent::GoToLine { .. } => {
                unreachable!("native line navigation returns before ordinary dispatch")
            }
            CoreEvent::NavigateHistory(_) => {
                unreachable!("native history navigation returns before ordinary dispatch")
            }
            CoreEvent::SetInlineProperty { .. }
            | CoreEvent::SetStrikethrough { .. }
            | CoreEvent::SetFileFormat { .. }
            | CoreEvent::SetDocumentMode { .. }
            | CoreEvent::SetEncoding { .. }
            | CoreEvent::SetListStyle { .. }
            | CoreEvent::SetBlockQuote { .. }
            | CoreEvent::SetAlert { .. }
            | CoreEvent::TableEdit { .. }
            | CoreEvent::ToggleCheckbox { .. }
            | CoreEvent::TableSelectionEdit { .. }
            | CoreEvent::IndentList { .. }
            | CoreEvent::SetParagraphStyle { .. }
            | CoreEvent::AssignNamedStyle { .. } => {
                unreachable!("native file-format changes return before ordinary dispatch")
            }
            CoreEvent::SetSelectionSemanticStyle { .. } => {
                unreachable!("native semantic-style changes return before ordinary dispatch")
            }
            CoreEvent::EditGeneratedStyle { .. } => {
                unreachable!("native style edits return before ordinary dispatch")
            }
            CoreEvent::FlushMappingPrefix | CoreEvent::FlushMappingPrefixWithClipboard(_) => {
                unreachable!("mapping flush handled before dispatch")
            }
            CoreEvent::InputWithClipboard { .. } => {
                unreachable!("clipboard input is normalized before ordinary dispatch")
            }
        };
        outcome
    }

    /// Open one undo/restoration segment of a synchronous compound replay.
    /// History navigation ends the current model group, after which the
    /// replay driver calls this again before dispatching later events.
    fn begin_replay_undo_segment(&mut self, view_id: ViewId) -> Result<(), CoreError> {
        debug_assert!(self.replay_undo_floor.is_none());
        debug_assert!(self.edit_group_restoration.is_none());
        let before = self
            .views
            .get(&view_id)
            .expect("replay view remains attached")
            .commands
            .capture_history_restoration(&self.document)?;
        let parent = self.document.history_status().current;
        self.document.begin_edit_group();
        let floor = self.document.edit_group_depth();
        let generation = self.document.edit_group_generation();
        self.edit_group_restoration = Some(OpenGroupRestoration {
            generation,
            parent,
            before,
        });
        self.replay_undo_floor = Some(floor);
        Ok(())
    }

    /// Publish the final restoration for the current replay segment and close
    /// only the coordinator-owned group nesting. A successful undo/redo has
    /// already closed and cleared its segment before control returns here.
    fn finish_replay_undo_segment(&mut self, view_id: ViewId) -> Result<(), CoreError> {
        let open = self.edit_group_restoration.take();
        let floor = self.replay_undo_floor.take();
        let restoration_result = (|| -> Result<(), CoreError> {
            let Some(open) = open else {
                return Ok(());
            };
            let current = self.document.history_status().current;
            if current == open.parent {
                return Ok(());
            }
            let after = self
                .views
                .get(&view_id)
                .expect("replay view remains attached")
                .commands
                .capture_history_restoration(&self.document)?;
            self.document.attach_history_restoration(
                current.node,
                HistoryRestoration::new(open.before, after),
            )?;
            Ok(())
        })();
        if let Some(floor) = floor {
            debug_assert!(
                self.document.edit_group_depth() >= floor,
                "an active replay segment owns an open model group"
            );
            if self.document.edit_group_depth() >= floor {
                self.document.restore_edit_group_depth(floor);
                self.document.end_edit_group();
            }
        }
        self.edit_group_owner = None;
        restoration_result
    }

    fn run_compound_replay(
        &mut self,
        view_id: ViewId,
        clipboard: Option<ClipboardCommandContext>,
        initial: CoreOutcome,
        initial_plan: ReplayPlan,
    ) -> Result<CoreOutcome, CoreError> {
        self.run_compound_replay_state(view_id, clipboard, initial, Some(initial_plan), None)
    }

    fn run_compound_replay_state(
        &mut self,
        view_id: ViewId,
        clipboard: Option<ClipboardCommandContext>,
        initial: CoreOutcome,
        initial_plan: Option<ReplayPlan>,
        pending: Option<scripting::PendingReplay>,
    ) -> Result<CoreOutcome, CoreError> {
        let mapping_replay = pending.as_ref().map_or_else(
            || matches!(&initial_plan, Some(ReplayPlan::Mapping(_))),
            |pending| pending.mapping_replay,
        );
        let editing = matches!(
            self.views[&view_id].commands.mode(),
            Mode::Insert | Mode::Replace
        );
        if mapping_replay
            && editing
            && self.edit_group_owner == Some(view_id)
            && self.document.edit_group_depth() > 0
        {
            // An Insert mapping belongs to the existing typing undo group.
            // Reserve a nesting level above the replay floor for Escape to
            // close without consuming the coordinator-owned group.
            self.edit_group_owner = None;
            self.replay_undo_floor = Some(self.document.edit_group_depth());
            self.document.begin_edit_group();
        } else {
            if self.edit_group_owner.take().is_some() {
                self.document.close_edit_group();
            }
            self.edit_group_restoration = None;
            self.begin_replay_undo_segment(view_id)?;
            if mapping_replay && editing {
                self.document.begin_edit_group();
            }
        }

        let mut accumulator = CoreOutcomeAccumulator::new(initial);
        let mut terminal_status = None;
        let mut suspended_for_host = false;
        let (
            mut frames,
            mut dispatched_events,
            mut global_error,
            mut global_started,
            mut completed_global_targets,
        ) = match pending {
            Some(pending) => (
                pending.frames,
                pending.dispatched_events,
                pending.global_error,
                pending.global_started,
                pending.completed_global_targets,
            ),
            None => (Vec::new(), 0, None, None, 0),
        };
        if let Some(initial_plan) = initial_plan {
            if self
                .views
                .get_mut(&view_id)
                .expect("replay view remains attached")
                .commands
                .begin_replay_frame()
            {
                if matches!(&initial_plan, ReplayPlan::ExNormal(plan) if plan.global) {
                    self.views
                        .get_mut(&view_id)
                        .unwrap()
                        .commands
                        .global_replay_depth += 1;
                }
                frames.push(replay_frame(initial_plan, &self.views[&view_id].commands));
            } else {
                terminal_status = Some(CommandStatus::Error(format!(
                    "compound replay recursion limit ({COMPOUND_REPLAY_LIMIT}) reached"
                )));
            }
        }

        let previous_autocmd_guard = self.firing_autocmds;
        let previous_macro = self.views[&view_id].commands.executing_macro;
        let previous_register = self.views[&view_id].commands.script_register_context;
        let run_result = (|| -> Result<(), CoreError> {
            while terminal_status.is_none() && !frames.is_empty() {
                // Cleanup inputs (notably :normal's implicit Escape) can
                // emit automatic event frames just like ordinary replay keys.
                if let Some(nested) = self.queued_replay.take() {
                    if frames.len() >= COMPOUND_REPLAY_LIMIT
                        || !self
                            .views
                            .get_mut(&view_id)
                            .expect("replay view")
                            .commands
                            .begin_replay_frame()
                    {
                        terminal_status = Some(CommandStatus::Error(format!(
                            "compound replay recursion limit ({COMPOUND_REPLAY_LIMIT}) reached"
                        )));
                        continue;
                    }
                    frames.push(replay_frame(nested, &self.views[&view_id].commands));
                }
                self.firing_autocmds = previous_autocmd_guard || frames.iter().any(|frame| matches!(frame, ReplayFrame::Script(script) if script.suppress_input_events));
                let commands = &mut self.views.get_mut(&view_id).expect("replay view").commands;
                if let Some(register) = commands
                    .script_requested_register()
                    .or(commands.script_register_context)
                {
                    // An explicit register chosen by a RHS remains current
                    // when a nested mapping returns to its caller.
                    for frame in &mut frames {
                        if let ReplayFrame::Mapping { plan, .. } = frame {
                            plan.register = Some(register);
                        }
                    }
                }
                commands.executing_macro = frames
                    .iter()
                    .rev()
                    .find_map(|frame| match frame {
                        ReplayFrame::Macro { plan, .. } => Some(plan.register),
                        _ => None,
                    })
                    .or(previous_macro);
                commands.script_register_context = frames
                    .iter()
                    .rev()
                    .find_map(|frame| match frame {
                        ReplayFrame::Mapping { plan, .. } => plan.register,
                        _ => None,
                    })
                    .or(previous_register);
                let bound_target;
                let action = loop {
                    let Some(frame) = frames.last_mut() else {
                        break ReplayAction::PopFrame;
                    };
                    match frame {
                        ReplayFrame::Mapping { plan, event } => {
                            if *event >= plan.events.len() {
                                break ReplayAction::PopFrame;
                            }
                            let (next, remap) = plan.events[*event].clone();
                            *event += 1;
                            break ReplayAction::Input {
                                event: next,
                                ex_normal: false,
                                remap,
                            };
                        }
                        ReplayFrame::Macro {
                            plan,
                            iteration,
                            event,
                        } => {
                            if *iteration >= plan.iterations {
                                break ReplayAction::PopFrame;
                            }
                            if *event >= plan.events.len() {
                                *event = 0;
                                *iteration += 1;
                                continue;
                            }
                            let next = plan.events[*event].clone();
                            *event += 1;
                            break ReplayAction::Input {
                                event: next,
                                ex_normal: false,
                                remap: true,
                            };
                        }
                        ReplayFrame::ExNormal {
                            plan,
                            target,
                            event,
                            line_started,
                        } => {
                            if *target >= plan.targets.len() {
                                break ReplayAction::PopFrame;
                            }
                            if !*line_started {
                                let Some(bound) = plan.bound_target(&self.document, *target)?
                                else {
                                    *target += 1;
                                    continue;
                                };
                                *line_started = true;
                                *event = 0;
                                bound_target = bound;
                                break ReplayAction::BeginExNormalLine(&bound_target);
                            }
                            if *event < plan.events.len() {
                                let next = plan.events[*event].clone();
                                *event += 1;
                                break ReplayAction::Input {
                                    event: next,
                                    ex_normal: true,
                                    remap: !plan.literal,
                                };
                            }
                            break ReplayAction::FinishExNormalLine;
                        }
                        ReplayFrame::Script(frame) => {
                            break if frame.finished {
                                ReplayAction::PopFrame
                            } else {
                                ReplayAction::RunScript
                            };
                        }
                    }
                };

                match action {
                    ReplayAction::RunScript => {
                        match self.run_script_frame(view_id, clipboard.as_ref(), &mut frames, &mut accumulator, &mut dispatched_events)? {
                            scripting::ScriptStep::AwaitingHost => {
                                suspended_for_host = true;
                                break;
                            }
                            scripting::ScriptStep::Finished(None) => {}
                            scripting::ScriptStep::Finished(Some(status)) => {
                                if let Some(global) = frames.iter().rposition(|frame| matches!(frame, ReplayFrame::ExNormal { plan, .. } if plan.global)) {
                                    global_error.get_or_insert(status);
                                    while frames.len() > global + 1 {
                                        self.release_replay_frame(view_id, frames.pop());
                                        self.views.get_mut(&view_id).unwrap().commands.end_replay_frame();
                                    }
                                    if let ReplayFrame::ExNormal { plan, event, .. } = &mut frames[global] { *event = plan.events.len(); }
                                    accumulator.command_mut().status = CommandStatus::Complete;
                                } else {
                                    terminal_status = Some(status);
                                }
                            }
                            scripting::ScriptStep::Suspended(nested) => {
                                if frames.len() >= COMPOUND_REPLAY_LIMIT
                                    || !self.views.get_mut(&view_id).expect("replay view remains attached").commands.begin_replay_frame()
                                {
                                    terminal_status = Some(CommandStatus::Error(format!(
                                        "compound replay recursion limit ({COMPOUND_REPLAY_LIMIT}) reached"
                                    )));
                                    continue;
                                }
                                if matches!(&nested, ReplayPlan::ExNormal(plan) if plan.global) {
                                    self.views.get_mut(&view_id).unwrap().commands.global_replay_depth += 1;
                                }
                                frames.push(replay_frame(nested, &self.views[&view_id].commands));
                            }
                        }
                    }
                    ReplayAction::PopFrame => {
                        let popped = frames.pop();
                        if matches!(&popped, Some(ReplayFrame::Mapping { plan, .. }) if plan.restore_select)
                        {
                            self.views
                                .get_mut(&view_id)
                                .unwrap()
                                .commands
                                .finish_select_mapping();
                        }
                        if matches!(&popped, Some(ReplayFrame::ExNormal { plan, .. }) if plan.global)
                        {
                            self.views
                                .get_mut(&view_id)
                                .unwrap()
                                .commands
                                .global_replay_depth -= 1;
                            if !frames.iter().any(|frame| matches!(frame, ReplayFrame::ExNormal { plan, .. } if plan.global)) {
                                global_started = None;
                                completed_global_targets = 0;
                            }
                        }
                        if popped.is_some() {
                            self.views
                                .get_mut(&view_id)
                                .expect("replay view remains attached")
                                .commands
                                .end_replay_frame();
                        }
                        if matches!(popped, Some(ReplayFrame::ExNormal { .. }))
                            && matches!(
                                accumulator.command_mut().status,
                                CommandStatus::Pending | CommandStatus::Cancelled
                            )
                        {
                            accumulator.command_mut().status = CommandStatus::Complete;
                        }
                    }
                    ReplayAction::BeginExNormalLine(&target) => {
                        if frames.iter().any(|frame| matches!(frame, ReplayFrame::ExNormal { plan, .. } if plan.global)) {
                            global_started.get_or_insert_with(std::time::Instant::now);
                        } else {
                            global_started = None;
                            completed_global_targets = 0;
                        }
                        let Some(position) = ex_normal_target_position(&self.document, target)
                        else {
                            if let Some(ReplayFrame::ExNormal {
                                plan,
                                target,
                                line_started,
                                ..
                            }) = frames.last_mut()
                            {
                                plan.targets[*target] = None;
                                *target += 1;
                                *line_started = false;
                            }
                            continue;
                        };
                        let (old_cursor, old_mode) = {
                            let commands = &self
                                .views
                                .get(&view_id)
                                .expect("replay view remains attached")
                                .commands;
                            (commands.cursor(), commands.mode())
                        };
                        self.views
                            .get_mut(&view_id)
                            .expect("replay view remains attached")
                            .commands
                            .prepare_ex_normal_target(&self.document, target, position);
                        accumulator.command_mut().cursor_moved |= old_cursor != position;
                        accumulator.command_mut().mode_changed |= old_mode != Mode::Normal;
                        self.publish_buffer_commands(view_id);
                        accumulator.layout_changed = true;
                        if let Err(error) = self.materialize_immediate_viewport(
                            view_id,
                            ImmediateLayoutIntent::RevealCaret,
                        ) {
                            self.record_presentation_error(view_id, error);
                        }
                    }
                    ReplayAction::FinishExNormalLine => {
                        let needs_abort = self
                            .views
                            .get(&view_id)
                            .expect("replay view remains attached")
                            .commands
                            .replay_needs_abort();
                        if needs_abort {
                            let cleanup = self.dispatch_replay_input(
                                view_id,
                                InputEvent::Key(Key::Escape),
                                clipboard.as_ref(),
                            );
                            let cleanup_status = cleanup
                                .command
                                .as_ref()
                                .map(|command| command.status.clone());
                            accumulator.merge(cleanup)?;
                            if cleanup_status
                                .as_ref()
                                .is_some_and(command_status_stops_compound)
                            {
                                terminal_status = cleanup_status;
                                continue;
                            }
                        }
                        if matches!(
                            accumulator.command_mut().status,
                            CommandStatus::Pending | CommandStatus::Cancelled
                        ) {
                            accumulator.command_mut().status = CommandStatus::Complete;
                        }
                        if let Some(ReplayFrame::ExNormal {
                            plan,
                            target,
                            event,
                            line_started,
                            ..
                        }) = frames.last_mut()
                        {
                            *target += 1;
                            *event = 0;
                            *line_started = false;
                            if plan.global {
                                completed_global_targets += 1;
                                if *target < plan.targets.len()
                                    && global_started.is_some_and(|started| {
                                        started.elapsed() >= self.global_replay_time_limit
                                    })
                                {
                                    terminal_status =
                                        Some(crate::command::ex_global::work_budget_status(
                                            completed_global_targets,
                                        ));
                                }
                            }
                        }
                    }
                    ReplayAction::Input {
                        event,
                        ex_normal,
                        remap,
                    } => {
                        if dispatched_events >= self.compound_replay_event_limit {
                            terminal_status = Some(CommandStatus::CountError(
                                CountError::ReplayEventBudgetExceeded {
                                    count: dispatched_events.saturating_add(1),
                                    events_per_iteration: 1,
                                    limit: self.compound_replay_event_limit,
                                },
                            ));
                            continue;
                        }
                        dispatched_events += 1;
                        if ex_normal
                            && self
                                .views
                                .get(&view_id)
                                .expect("replay view remains attached")
                                .commands
                                .rejects_ex_normal_macro_recording(&event)
                        {
                            terminal_status = self.fail_into_script(
                                view_id,
                                clipboard.as_ref(),
                                &mut frames,
                                &mut accumulator,
                                CommandStatus::Unsupported(
                                    ":normal macro recording is not supported".into(),
                                ),
                            )?;
                            continue;
                        }

                        let old_suppressed = self
                            .views
                            .get_mut(&view_id)
                            .expect("replay view")
                            .commands
                            .set_mapping_suppressed(!remap);
                        let outcome =
                            self.dispatch_replay_input(view_id, event, clipboard.as_ref());
                        self.views
                            .get_mut(&view_id)
                            .expect("replay view")
                            .commands
                            .set_mapping_suppressed(old_suppressed);
                        let status = outcome
                            .command
                            .as_ref()
                            .map(|command| command.status.clone())
                            .unwrap_or(CommandStatus::Complete);
                        let history_navigation = outcome
                            .command
                            .as_ref()
                            .is_some_and(|command| command.history_navigation);
                        let host_action = outcome.command.as_ref().is_some_and(|command| {
                            command.ex_outcome.as_ref().is_some_and(|ex| {
                                ex.frontend_requests
                                    .iter()
                                    .any(|request| matches!(request, ExFrontendRequest::File(_)))
                            })
                        });
                        let map = outcome.position_map.clone();
                        accumulator.merge(outcome)?;
                        if let Some(map) = map.as_ref() {
                            if let Err(error) =
                                rebase_replay_ex_normal_targets(&self.document, &mut frames, map)
                            {
                                terminal_status = Some(CommandStatus::Error(format!(
                                    ":normal could not rebase its remaining range: {error}"
                                )));
                                continue;
                            }
                        }
                        if command_status_stops_compound(&status) {
                            if let Some(global) = frames.iter().rposition(|frame| matches!(frame, ReplayFrame::ExNormal { plan, .. } if plan.global)) {
                                // A failed line does not discard successful global
                                // edits or skip later selected identities.
                                global_error.get_or_insert(status);
                                while frames.len() > global + 1 {
                                    self.release_replay_frame(view_id, frames.pop());
                                    self.views.get_mut(&view_id).unwrap().commands.end_replay_frame();
                                }
                                if let ReplayFrame::ExNormal { plan, event, .. } = &mut frames[global] { *event = plan.events.len(); }
                                accumulator.command_mut().status = CommandStatus::Complete;
                                self.queued_replay = None;
                            } else {
                                terminal_status = self.fail_into_script(view_id, clipboard.as_ref(), &mut frames, &mut accumulator, status)?;
                            }
                            continue;
                        }
                        if host_action {
                            if frames
                                .iter()
                                .any(|frame| matches!(frame, ReplayFrame::Script(_)))
                            {
                                suspended_for_host = true;
                                break;
                            }
                            let mapping_finished = mapping_replay && frames.iter().all(|frame| {
                                matches!(frame, ReplayFrame::Mapping { plan, event } if *event == plan.events.len())
                            });
                            terminal_status = Some(if mapping_finished {
                                status
                            } else {
                                CommandStatus::Unsupported(
                                    "compound replay stopped at a host action".into(),
                                )
                            });
                            continue;
                        }
                        if history_navigation {
                            // The model closed the old segment before moving
                            // through history. Start the next replay segment
                            // only after its exact map, controller
                            // restoration, Ex outcome, and presentation state
                            // have all been merged and published.
                            self.begin_replay_undo_segment(view_id)?;
                        }
                        if let Some(nested) = self.queued_replay.take() {
                            if frames.len() >= COMPOUND_REPLAY_LIMIT
                                || !self
                                    .views
                                    .get_mut(&view_id)
                                    .expect("replay view remains attached")
                                    .commands
                                    .begin_replay_frame()
                            {
                                terminal_status = Some(CommandStatus::Error(format!(
                                    "compound replay recursion limit ({COMPOUND_REPLAY_LIMIT}) reached"
                                )));
                                continue;
                            }
                            if matches!(&nested, ReplayPlan::ExNormal(plan) if plan.global) {
                                self.views
                                    .get_mut(&view_id)
                                    .unwrap()
                                    .commands
                                    .global_replay_depth += 1;
                            }
                            frames.push(replay_frame(nested, &self.views[&view_id].commands));
                        }
                    }
                }
            }

            if terminal_status.is_some()
                && self
                    .views
                    .get(&view_id)
                    .expect("replay view remains attached")
                    .commands
                    .replay_needs_abort()
            {
                let cleanup = self.dispatch_replay_input(
                    view_id,
                    InputEvent::Key(Key::Escape),
                    clipboard.as_ref(),
                );
                accumulator.merge(cleanup)?;
            }
            Ok(())
        })();

        self.firing_autocmds = previous_autocmd_guard;
        self.views
            .get_mut(&view_id)
            .expect("replay view")
            .commands
            .executing_macro = previous_macro;
        self.views
            .get_mut(&view_id)
            .expect("replay view")
            .commands
            .script_register_context = previous_register;

        if suspended_for_host && run_result.is_ok() {
            // Never keep a mutable transaction open across a native callback.
            // Each completed prefix remains committed if the host cancels.
            self.finish_replay_undo_segment(view_id)?;
            let token = scripting::allocate_continuation_token()
                .ok_or(CoreError::StaleScriptContinuation)?;
            self.pending_scripts.insert(
                view_id,
                scripting::PendingReplay {
                    token,
                    frames,
                    dispatched_events,
                    mapping_replay,
                    global_error,
                    global_started,
                    completed_global_targets,
                },
            );
            accumulator
                .command_mut()
                .ex_outcome
                .get_or_insert_with(ExOutcome::default)
                .frontend_requests
                .push(ExFrontendRequest::ScriptContinuation(token));
            self.publish_buffer_commands(view_id);
            return Ok(accumulator.finish());
        }

        while let Some(frame) = frames.pop() {
            if matches!(&frame, ReplayFrame::Mapping { plan, .. } if plan.restore_select) {
                self.views
                    .get_mut(&view_id)
                    .unwrap()
                    .commands
                    .finish_select_mapping();
            }
            if let ReplayFrame::Script(script) = &frame {
                self.release_script_frame(view_id, script);
            }
            if matches!(&frame, ReplayFrame::ExNormal { plan, .. } if plan.global) {
                self.views
                    .get_mut(&view_id)
                    .unwrap()
                    .commands
                    .global_replay_depth -= 1;
            }
            self.views
                .get_mut(&view_id)
                .expect("replay view remains attached")
                .commands
                .end_replay_frame();
        }
        self.queued_replay = None;

        // Capture the final controller state before finalizing the current
        // replay segment. A replay with history navigation may have finalized
        // earlier segments already; each segment retains its own restoration
        // endpoints and undo grouping.
        let mapping_continues_edit = mapping_replay
            && matches!(
                self.views[&view_id].commands.mode(),
                Mode::Insert | Mode::Replace
            );
        let restoration_result = if mapping_continues_edit {
            if let Some(floor) = self.replay_undo_floor.take() {
                self.document.restore_edit_group_depth(floor);
            }
            self.edit_group_owner = Some(view_id);
            Ok(())
        } else {
            self.finish_replay_undo_segment(view_id)
        };

        if let Some(status) = terminal_status.or(global_error) {
            accumulator.command_mut().status = status;
        }
        // A synchronous native callback can run while an earlier script owns
        // suspended replay frames. Its eventual resume/cancel owns completion.
        if !self.pending_scripts.contains_key(&view_id) {
            self.views
                .get_mut(&view_id)
                .expect("replay view remains attached")
                .commands
                .finish_deferred_insert_normal_once(&mut self.document, accumulator.command_mut());
        }
        let resumes_edit = self
            .views
            .get(&view_id)
            .is_some_and(|view| matches!(view.commands.mode(), Mode::Insert | Mode::Replace));
        if resumes_edit && !mapping_continues_edit {
            self.edit_group_owner = Some(view_id);
            let generation = self.document.edit_group_generation();
            let before = self
                .views
                .get(&view_id)
                .expect("replay view remains attached")
                .commands
                .capture_history_restoration(&self.document)?;
            self.edit_group_restoration = Some(OpenGroupRestoration {
                generation,
                parent: self.document.history_status().current,
                before,
            });
        }
        self.publish_buffer_commands(view_id);
        restoration_result?;
        run_result?;
        Ok(accumulator.finish())
    }

    fn dispatch_replay_input(
        &mut self,
        view_id: ViewId,
        input: InputEvent,
        clipboard: Option<&ClipboardCommandContext>,
    ) -> CoreOutcome {
        const MAX_LAYOUT_RETRIES: usize = 16;
        let mut last_requested = None;
        for _ in 0..MAX_LAYOUT_RETRIES {
            self.queued_replay = None;
            let event = clipboard.map_or_else(
                || CoreEvent::Input(input.clone()),
                |clipboard| CoreEvent::InputWithClipboard {
                    input: input.clone(),
                    clipboard: clipboard.clone(),
                },
            );
            let mut outcome = match self.handle(view_id, event) {
                Ok(outcome) => outcome,
                Err(error) => {
                    return replay_error_outcome(format!(
                        "compound replay stopped after its successful prefix: {error:?}"
                    ));
                }
            };
            let demand = match outcome.command.as_ref().map(|command| &command.status) {
                Some(CommandStatus::NeedsMoreLayout(
                    LayoutMotionError::OutsideMaterializedCoverage(demand),
                )) => demand.clone(),
                _ => return outcome,
            };
            outcome.layout_changed = true;
            let requested = demand.requested_hard_lines();
            let request_identity = self.input_layout_request_identity(view_id, &demand, requested);
            if last_requested.as_ref() == Some(&request_identity) {
                if let Some(command) = outcome.command.as_mut() {
                    command.status = CommandStatus::Error(
                        "compound replay layout demand did not expand coverage".into(),
                    );
                }
                return outcome;
            }
            last_requested = Some(request_identity);
            if let Err(error) = self.satisfy_replay_layout_demand(view_id, &demand) {
                if let Some(command) = outcome.command.as_mut() {
                    command.status = CommandStatus::Error(format!(
                        "compound replay could not satisfy layout demand: {error:?}"
                    ));
                }
                return outcome;
            }
        }
        replay_error_outcome("compound replay layout retry limit reached".into())
    }

    fn satisfy_replay_layout_demand(
        &mut self,
        view_id: ViewId,
        demand: &LayoutDemand,
    ) -> Result<(), CoreError> {
        let Some(requested) = self.input_layout_region(view_id, demand)? else {
            return Err(LayoutMotionError::OutsideMaterializedCoverage(demand.clone()).into());
        };
        self.satisfy_input_layout_demand(view_id, demand, requested)
    }

    fn cancel_composition_for_input(
        &mut self,
        view_id: ViewId,
        input: &InputEvent,
    ) -> Result<CoreOutcome, CoreError> {
        let view = self
            .views
            .get(&view_id)
            .expect("view existence checked by handle");
        let reason = match (view.commands.mode(), input) {
            (Mode::Normal, InputEvent::Key(Key::Char('u'))) => CompositionCancelReason::Undo,
            (Mode::Normal, InputEvent::Key(Key::Ctrl('r' | 'R'))) => CompositionCancelReason::Redo,
            _ => CompositionCancelReason::OrdinaryInput,
        };
        let session = view
            .composition
            .as_ref()
            .expect("active composition checked by handle")
            .clone();
        let restoration = session.cancel(&self.document)?;
        self.views
            .get_mut(&view_id)
            .expect("view remains attached during serial dispatch")
            .composition = None;
        self.views
            .get_mut(&view_id)
            .expect("view remains attached during serial dispatch")
            .composition_layout = None;
        Ok(CoreOutcome {
            layout_changed: true,
            composition_changes: vec![ViewCompositionChange {
                view: view_id,
                outcome: ViewCompositionOutcome::Cancelled {
                    reason,
                    restoration,
                },
            }],
            ..CoreOutcome::default()
        })
    }

    fn handle_composition_event(
        &mut self,
        view_id: ViewId,
        event: CompositionEvent,
    ) -> Result<CoreOutcome, CoreError> {
        match event {
            CompositionEvent::Begin(target) => {
                if self
                    .views
                    .get(&view_id)
                    .expect("view existence checked by handle")
                    .composition
                    .is_some()
                {
                    return Err(CoreError::Composition(CompositionError::AlreadyActive));
                }
                // A whole grid is replaced as text. For a partial rectangle
                // only the anchor cell hosts the transient IME overlay.
                let target = if let Some(selection) = self.table_selection(view_id)? {
                    CompositionSession::begin(&self.document, target)?;
                    let table = self
                        .document
                        .projection()
                        .table_by_id(selection.table)
                        .ok_or(CoreError::StaleLogicalSelection)?;
                    let range = if selection.covers_table(table) {
                        table.range.clone()
                    } else {
                        self.table_endpoint_ranges(view_id, &selection, table)?.0
                    };
                    CompositionTarget::at_offsets(&self.document, range)?
                } else {
                    target
                };
                let session = CompositionSession::begin(&self.document, target)?;
                let overlay = session.overlay(&self.document)?;
                if self.edit_group_owner.take().is_some() {
                    // An IME commit is an independent native text-input
                    // boundary, so it cannot join a preceding Insert unit.
                    self.document.close_edit_group();
                }
                self.edit_group_restoration = None;
                self.views
                    .get_mut(&view_id)
                    .expect("view remains attached during serial dispatch")
                    .composition = Some(session);
                if let Err(error) = self.materialize_composition_layout(view_id, true) {
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("view remains attached after composition layout failure");
                    view.composition = None;
                    view.composition_layout = None;
                    return Err(error);
                }
                Ok(CoreOutcome {
                    layout_changed: true,
                    composition_changes: vec![ViewCompositionChange {
                        view: view_id,
                        outcome: ViewCompositionOutcome::Began(overlay),
                    }],
                    ..CoreOutcome::default()
                })
            }
            CompositionEvent::Update(update) => {
                let (previous_session, previous_layout, overlay) = {
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("view existence checked by handle");
                    let previous_session = view
                        .composition
                        .as_ref()
                        .ok_or(CoreError::Composition(CompositionError::NoActiveSession))?
                        .clone();
                    let previous_layout = view.composition_layout.clone();
                    let overlay = view
                        .composition
                        .as_mut()
                        .expect("active session was just validated")
                        .update(&self.document, update)?;
                    (previous_session, previous_layout, overlay)
                };
                if let Err(error) = self.materialize_composition_layout(view_id, true) {
                    let view = self
                        .views
                        .get_mut(&view_id)
                        .expect("view remains attached after composition layout failure");
                    view.composition = Some(previous_session);
                    view.composition_layout = previous_layout;
                    return Err(error);
                }
                Ok(CoreOutcome {
                    layout_changed: true,
                    composition_changes: vec![ViewCompositionChange {
                        view: view_id,
                        outcome: ViewCompositionOutcome::Updated(overlay),
                    }],
                    ..CoreOutcome::default()
                })
            }
            CompositionEvent::Cancel => {
                let session = self
                    .views
                    .get(&view_id)
                    .expect("view existence checked by handle")
                    .composition
                    .as_ref()
                    .ok_or(CoreError::Composition(CompositionError::NoActiveSession))?
                    .clone();
                let restoration = session.cancel(&self.document)?;
                self.views
                    .get_mut(&view_id)
                    .expect("view remains attached during serial dispatch")
                    .composition = None;
                self.views
                    .get_mut(&view_id)
                    .expect("view remains attached during serial dispatch")
                    .composition_layout = None;
                Ok(CoreOutcome {
                    layout_changed: true,
                    composition_changes: vec![ViewCompositionChange {
                        view: view_id,
                        outcome: ViewCompositionOutcome::Cancelled {
                            reason: CompositionCancelReason::Explicit,
                            restoration,
                        },
                    }],
                    ..CoreOutcome::default()
                })
            }
            CompositionEvent::Commit => self.commit_composition(view_id),
        }
    }

    fn commit_composition(&mut self, view_id: ViewId) -> Result<CoreOutcome, CoreError> {
        self.install_buffer_commands(view_id);
        let session = self
            .views
            .get(&view_id)
            .expect("view existence checked by handle")
            .composition
            .as_ref()
            .ok_or(CoreError::Composition(CompositionError::NoActiveSession))?
            .clone();
        if self.edit_group_owner.take().is_some() {
            // Begin normally closes this already. Another view may since have
            // opened an empty Insert group without changing the revision. It
            // must be closed before model preparation captures its publication
            // preconditions.
            self.document.close_edit_group();
        }
        self.edit_group_restoration = None;
        let invoking_commands = &self
            .views
            .get(&view_id)
            .expect("composition view remains attached")
            .commands;
        let table_commit = invoking_commands.table_selection(&self.document).is_some();
        let select_commit = (!table_commit)
            .then(|| invoking_commands.select_composition_commit(&self.document))
            .flatten();
        let typing_properties = invoking_commands.typing_properties().to_vec();
        let typing_named = invoking_commands.typing_named_style().cloned();
        let typing_link_disabled = invoking_commands.typing_link_disabled();
        let typing_inherited = self
            .document
            .replacement_typing_context(session.replacement_range())?
            .or_else(|| invoking_commands.typing_inherited_context().cloned());
        let request =
            session.prepare_commit_with_input_policy(&self.document, invoking_commands)?;
        let replaced_empty_range = request.edit().range.is_empty();
        let inserted_text = request.edit().replacement.clone();
        let caret_offset = request.caret_offset();
        let markdown_exit = request.markdown_exit();
        let source_insertion = request.source_insertion();
        let before = request.prepared_model_transaction().before_revision();
        let planned_after = request.prepared_model_transaction().after_revision();
        let changed = planned_after != before;
        let exact_position_map = request
            .prepared_model_transaction()
            .text_position_map()
            .clone();
        let anchors = self.capture_view_anchors(
            self.views.keys().copied().collect::<Vec<_>>().into_iter(),
            CommandInterpreter::capture_position_anchors,
        )?;
        // Views of another live lineage follow it after the commit.
        let (anchors, deferred): (Vec<_>, Vec<_>) = anchors
            .into_iter()
            .partition(|(_, captured)| captured.revision() == exact_position_map.source_revision());
        self.deferred_follower_anchors = deferred;

        // Clone and validate every controller mapping before the authoritative
        // source pointer moves. The prepared map is the same owned map returned
        // by the committed transaction; commit consumes rather than recomputes
        // it, so no broad before/after diff participates in this path.
        let mut next_commands = self
            .views
            .iter()
            .map(|(id, view)| (*id, view.commands.clone()))
            .collect::<BTreeMap<_, _>>();
        if changed {
            for (id, captured) in &anchors {
                let commands = next_commands
                    .get_mut(id)
                    .expect("captured view remains attached during serial dispatch");
                if !commands.apply_position_map(captured, &exact_position_map)? {
                    return Err(CoreError::Position(PositionError::WrongSnapshot {
                        expected: before,
                        actual: captured.revision(),
                    }));
                }
            }
        }

        self.retire_syntax_baseline_anchors();
        let (commit, committed_model) = request.apply_with_model_transaction(&mut self.document)?;
        let revision = committed_model.after_revision();
        debug_assert_eq!(committed_model.before_revision(), before);
        debug_assert_eq!(revision, planned_after);
        debug_assert_eq!(committed_model.text_position_map(), &exact_position_map);
        debug_assert_eq!(self.document.revision(), revision);
        if changed {
            self.cancel_all_active_layout_work();
        }
        let target_commands = next_commands
            .get_mut(&view_id)
            .expect("target view remains attached during serial dispatch");
        target_commands
            .note_external_text_commit(
                &self.document,
                caret_offset,
                replaced_empty_range,
                &inserted_text,
                session.marked_text(),
            )
            .expect("composition preparation validated the committed caret boundary");
        if let Some(select_commit) = select_commit {
            target_commands.finish_select_composition_commit(
                &mut self.document,
                select_commit,
                caret_offset,
                &inserted_text,
            );
        }
        if table_commit {
            target_commands.finish_native_table_edit(&mut self.document, caret_offset, true);
        }
        // Replacing a native selection enters Insert and opens its ordinary
        // typing group. The composition itself is already an isolated model
        // transaction: close that empty group so the next composition or typed
        // input cannot accidentally amend its history node. Ordinary input
        // will open and register its own group through prepare_input_edit_group.
        self.document.close_edit_group();
        target_commands.restore_typing_style(typing_named, typing_properties, typing_inherited);
        target_commands.restore_typing_link_disabled(typing_link_disabled);
        if let Some((authored_start, source_caret)) = source_insertion {
            target_commands.accept_external_source_insertion(
                &self.document,
                authored_start,
                source_caret,
            );
        }
        target_commands
            .note_markdown_typing_exit(&self.document, markdown_exit)
            .expect("Markdown preparation validated the committed syntax boundary");
        for (id, commands) in next_commands {
            self.views
                .get_mut(&id)
                .expect("prepared view remains attached during serial dispatch")
                .commands = commands;
        }
        self.rebase_deferred_follower_views(&exact_position_map)?;
        if changed {
            self.rebase_viewport_anchors(&exact_position_map)?;
        }
        self.publish_buffer_commands(view_id);

        let mut composition_changes = vec![ViewCompositionChange {
            view: view_id,
            outcome: ViewCompositionOutcome::Committed(commit),
        }];
        self.views
            .get_mut(&view_id)
            .expect("target view remains attached during serial dispatch")
            .composition = None;
        self.views
            .get_mut(&view_id)
            .expect("target view remains attached during serial dispatch")
            .composition_layout = None;
        if changed {
            for (id, view) in &mut self.views {
                if *id == view_id {
                    continue;
                }
                if let Some(other) = view.composition.take() {
                    view.composition_layout = None;
                    composition_changes.push(ViewCompositionChange {
                        view: *id,
                        outcome: ViewCompositionOutcome::Invalidated {
                            reason: CompositionCancelReason::ExternalDocumentChange,
                            base_revision: other.base_revision(),
                            current_revision: revision,
                        },
                    });
                }
            }
            // Composition source/controller publication is complete before
            // shaping. A provider failure leaves the old snapshot installed
            // and is observable through `ViewLayout::last_error`; it must not
            // make the committed composition appear to have rolled back.
            self.materialize_views_after_document_change(
                view_id,
                ImmediateLayoutIntent::PreserveViewportAndRevealCaret,
            );
        }

        Ok(CoreOutcome {
            document_changed: changed,
            position_map: changed.then_some(exact_position_map),
            layout_changed: true,
            composition_changes,
            ..CoreOutcome::default()
        })
    }
}

fn ranges_touch(left: &std::ops::Range<usize>, right: &std::ops::Range<usize>) -> bool {
    left.start <= right.end && right.start <= left.end
}

fn union_ranges(
    left: std::ops::Range<usize>,
    right: &std::ops::Range<usize>,
) -> std::ops::Range<usize> {
    left.start.min(right.start)..left.end.max(right.end)
}

fn map_base_range_to_overlay(
    overlay: &CompositionOverlay,
    range: &std::ops::Range<usize>,
) -> Result<std::ops::Range<usize>, LayoutError> {
    let start = overlay
        .overlay_offset_for_base_boundary(range.start, Association::AfterInsertion)
        .ok_or(LayoutError::InvalidTextOffset(range.start))?;
    let end = overlay
        .overlay_offset_for_base_boundary(range.end, Association::AfterInsertion)
        .ok_or(LayoutError::InvalidTextOffset(range.end))?;
    Ok(start..end)
}

fn composition_layout_styles(
    mut styles: DocumentLayoutStyles,
    overlay: &CompositionOverlay,
    affinity: BoundaryAffinity,
) -> Result<DocumentLayoutStyles, LayoutError> {
    let replaced = overlay.replacement_range();
    let inserted = overlay.marked_range();
    let old_text_len = overlay.base_utf8_len();

    let shaping =
        resolved_composition_shaping_style(&styles, replaced.start, old_text_len, affinity);
    let paint = resolved_composition_paint(&styles, replaced.start, old_text_len, affinity);
    styles.shaping_runs = splice_shaping_runs(styles.shaping_runs, &replaced, &inserted, shaping)?;
    styles.paint_runs = splice_paint_runs(styles.paint_runs, &replaced, &inserted, paint)?;
    styles.align_composition_runs(overlay.layout_text());
    if let Some(search) = &mut styles.search_paint_overlay {
        search.remap_ranges(|range| map_base_range_to_overlay(overlay, &range).ok());
    }
    styles.inline_images = styles
        .inline_images
        .into_iter()
        .filter(|image| {
            !(image.text_range.start < replaced.end && replaced.start < image.text_range.end)
        })
        .map(|mut image| {
            // An image remains one object. Adjacent marked text belongs
            // outside it, including insertion exactly at its trailing edge.
            let start = overlay
                .overlay_offset_for_base_boundary(
                    image.text_range.start,
                    Association::AfterInsertion,
                )
                .ok_or(LayoutError::InvalidTextOffset(image.text_range.start))?;
            let end = overlay
                .overlay_offset_for_base_boundary(
                    image.text_range.end,
                    Association::BeforeInsertion,
                )
                .ok_or(LayoutError::InvalidTextOffset(image.text_range.end))?;
            image.text_range = start..end;
            Ok(image)
        })
        .collect::<Result<_, LayoutError>>()?;
    styles.paragraphs = splice_paragraph_styles(styles.paragraphs, &replaced, &inserted, affinity)?;
    Ok(styles)
}

fn resolved_composition_shaping_style(
    styles: &DocumentLayoutStyles,
    offset: usize,
    text_len: usize,
    affinity: BoundaryAffinity,
) -> crate::layout::ResolvedTextStyle {
    adjacent_run(&styles.shaping_runs, offset, text_len, affinity, |run| {
        &run.text_range
    })
    .map(|run| run.style.clone())
    .or_else(|| {
        adjacent_run(
            &styles.paragraphs,
            offset,
            text_len,
            affinity,
            |paragraph| &paragraph.text_range,
        )
        .map(|paragraph| paragraph.default_shaping_style.clone())
    })
    .unwrap_or_else(|| styles.default_shaping_style.clone())
}

fn resolved_composition_paint(
    styles: &DocumentLayoutStyles,
    offset: usize,
    text_len: usize,
    affinity: BoundaryAffinity,
) -> crate::layout::ResolvedTextPaint {
    adjacent_run(&styles.paint_runs, offset, text_len, affinity, |run| {
        &run.text_range
    })
    .map(|run| run.paint.clone())
    .unwrap_or_else(|| styles.default_paint.clone())
}

fn adjacent_run<T>(
    values: &[T],
    offset: usize,
    text_len: usize,
    affinity: BoundaryAffinity,
    range: impl Fn(&T) -> &std::ops::Range<usize>,
) -> Option<&T> {
    let downstream = || {
        values
            .iter()
            .find(|value| range(value).start <= offset && offset < range(value).end)
    };
    let upstream = || {
        values
            .iter()
            .rev()
            .find(|value| range(value).start < offset && offset <= range(value).end)
    };
    match affinity {
        BoundaryAffinity::Downstream => downstream().or_else(upstream),
        BoundaryAffinity::Upstream => upstream().or_else(downstream),
    }
    .or_else(|| if text_len == 0 { values.first() } else { None })
}

fn mapped_suffix_offset(
    offset: usize,
    replaced_end: usize,
    inserted_end: usize,
) -> Result<usize, LayoutError> {
    inserted_end
        .checked_add(offset.saturating_sub(replaced_end))
        .ok_or(LayoutError::InvalidTextOffset(offset))
}

fn splice_shaping_runs(
    runs: Vec<ShapeStyleRun>,
    replaced: &std::ops::Range<usize>,
    inserted: &std::ops::Range<usize>,
    inserted_style: crate::layout::ResolvedTextStyle,
) -> Result<Vec<ShapeStyleRun>, LayoutError> {
    let mut output = Vec::with_capacity(runs.len() + 1);
    for run in runs {
        let before_end = run.text_range.end.min(replaced.start);
        if run.text_range.start < before_end {
            output.push(ShapeStyleRun {
                text_range: run.text_range.start..before_end,
                style: run.style.clone(),
            });
        }
        let after_start = run.text_range.start.max(replaced.end);
        if after_start < run.text_range.end {
            output.push(ShapeStyleRun {
                text_range: mapped_suffix_offset(after_start, replaced.end, inserted.end)?
                    ..mapped_suffix_offset(run.text_range.end, replaced.end, inserted.end)?,
                style: run.style,
            });
        }
    }
    if !inserted.is_empty() {
        output.push(ShapeStyleRun {
            text_range: inserted.clone(),
            style: inserted_style,
        });
    }
    output.sort_by_key(|run| run.text_range.start);
    merge_shaping_runs(output)
}

fn merge_shaping_runs(runs: Vec<ShapeStyleRun>) -> Result<Vec<ShapeStyleRun>, LayoutError> {
    let mut merged: Vec<ShapeStyleRun> = Vec::with_capacity(runs.len());
    for run in runs {
        if let Some(previous) = merged.last_mut() {
            if run.text_range.start < previous.text_range.end {
                return Err(LayoutError::InvalidStyleRun {
                    index: merged.len(),
                    reason: "composition style runs overlap",
                });
            }
            if previous.text_range.end == run.text_range.start && previous.style == run.style {
                previous.text_range.end = run.text_range.end;
                continue;
            }
        }
        merged.push(run);
    }
    Ok(merged)
}

fn splice_paint_runs(
    runs: Vec<PaintStyleRun>,
    replaced: &std::ops::Range<usize>,
    inserted: &std::ops::Range<usize>,
    inserted_paint: crate::layout::ResolvedTextPaint,
) -> Result<Vec<PaintStyleRun>, LayoutError> {
    let mut output = Vec::with_capacity(runs.len() + 1);
    for run in runs {
        let before_end = run.text_range.end.min(replaced.start);
        if run.text_range.start < before_end {
            output.push(PaintStyleRun {
                text_range: run.text_range.start..before_end,
                paint: run.paint.clone(),
            });
        }
        let after_start = run.text_range.start.max(replaced.end);
        if after_start < run.text_range.end {
            output.push(PaintStyleRun {
                text_range: mapped_suffix_offset(after_start, replaced.end, inserted.end)?
                    ..mapped_suffix_offset(run.text_range.end, replaced.end, inserted.end)?,
                paint: run.paint,
            });
        }
    }
    if !inserted.is_empty() {
        output.push(PaintStyleRun {
            text_range: inserted.clone(),
            paint: inserted_paint,
        });
    }
    output.sort_by_key(|run| run.text_range.start);
    let mut merged: Vec<PaintStyleRun> = Vec::with_capacity(output.len());
    for run in output {
        if let Some(previous) = merged.last_mut() {
            if run.text_range.start < previous.text_range.end {
                return Err(LayoutError::InvalidStyleRun {
                    index: merged.len(),
                    reason: "composition paint runs overlap",
                });
            }
            if previous.text_range.end == run.text_range.start && previous.paint == run.paint {
                previous.text_range.end = run.text_range.end;
                continue;
            }
        }
        merged.push(run);
    }
    Ok(merged)
}

fn splice_paragraph_styles(
    paragraphs: Vec<ParagraphLayoutStyle>,
    replaced: &std::ops::Range<usize>,
    inserted: &std::ops::Range<usize>,
    affinity: BoundaryAffinity,
) -> Result<Vec<ParagraphLayoutStyle>, LayoutError> {
    let chosen = adjacent_run(
        &paragraphs,
        replaced.start,
        paragraphs.last().map_or(0, |value| value.text_range.end),
        affinity,
        |paragraph| &paragraph.text_range,
    )
    .map(|paragraph| paragraph.block_id);
    let mut output = Vec::with_capacity(paragraphs.len());
    for mut paragraph in paragraphs {
        let is_chosen = chosen == Some(paragraph.block_id);
        let range = paragraph.text_range.clone();
        let mapped = if range.end <= replaced.start && !is_chosen {
            range
        } else if range.start >= replaced.end && !is_chosen {
            mapped_suffix_offset(range.start, replaced.end, inserted.end)?
                ..mapped_suffix_offset(range.end, replaced.end, inserted.end)?
        } else {
            let start = range.start.min(replaced.start);
            let end = if range.end <= replaced.end {
                inserted.end
            } else {
                mapped_suffix_offset(range.end, replaced.end, inserted.end)?
            }
            .max(inserted.end);
            start..end
        };
        paragraph.list_marker_range = match paragraph.list_marker_range {
            Some(marker) if marker.end <= replaced.start => Some(marker),
            Some(marker) if marker.start >= replaced.end => Some(
                mapped_suffix_offset(marker.start, replaced.end, inserted.end)?
                    ..mapped_suffix_offset(marker.end, replaced.end, inserted.end)?,
            ),
            _ => None,
        };
        paragraph.text_range = mapped;
        output.push(paragraph);
    }
    output.sort_by_key(|paragraph| paragraph.text_range.start);
    Ok(output)
}

fn replay_frame(plan: ReplayPlan, commands: &CommandInterpreter) -> ReplayFrame {
    match plan {
        ReplayPlan::Script(plan) => ReplayFrame::Script(Box::new(scripting::ScriptFrame::new(
            plan,
            commands.script_state().clone(),
        ))),
        ReplayPlan::ContinueAfterPublication(_) => {
            unreachable!("continued input runs before compound replay")
        }
        ReplayPlan::Mapping(plan) => ReplayFrame::Mapping { plan, event: 0 },
        ReplayPlan::Macro(plan) => ReplayFrame::Macro {
            plan,
            iteration: 0,
            event: 0,
        },
        ReplayPlan::ExNormal(plan) => ReplayFrame::ExNormal {
            plan,
            target: 0,
            event: 0,
            line_started: false,
        },
    }
}

fn rebase_replay_ex_normal_targets(
    document: &Document,
    frames: &mut [ReplayFrame],
    map: &PositionMap,
) -> Result<(), PositionError> {
    for frame in frames {
        let ReplayFrame::ExNormal {
            plan,
            target,
            line_started,
            ..
        } = frame
        else {
            continue;
        };
        if plan.global {
            let composed = plan
                .global_map
                .as_ref()
                .map_or_else(|| Ok(map.clone()), |previous| previous.then(map))?;
            plan.global_map = Some(Box::new(composed));
            continue;
        }
        let start = if *line_started {
            target.saturating_add(1)
        } else {
            *target
        };
        if start < plan.targets.len() {
            rebase_ex_normal_targets(document, &mut plan.targets[start..], map)?;
        }
    }
    Ok(())
}

fn replay_error_outcome(message: String) -> CoreOutcome {
    CoreOutcome {
        command: Some(CommandOutput::unsupported(message)),
        ..CoreOutcome::default()
    }
}

fn cancel_active_layout_work<P: TextMeasurementProvider>(view: &mut View<P>) -> bool {
    let mut cancelled = false;
    for slot in [
        &mut view.active_layout_work,
        &mut view.active_prelayout_work,
    ] {
        if let Some(active) = slot.take() {
            active.cancellation.cancel();
            cancelled = true;
        }
    }
    cancelled
}

fn cancel_obsolete_layout_work<P: TextMeasurementProvider>(
    view: &mut View<P>,
    document_revision: Revision,
    requirements: LayoutProviderRequirements,
) -> bool {
    let layout = &view.layout;
    let mut cancelled = false;
    for slot in [
        &mut view.active_layout_work,
        &mut view.active_prelayout_work,
    ] {
        if slot.as_ref().is_some_and(|active| {
            active.is_obsolete(
                document_revision,
                layout,
                requirements.measurement_environment_id,
                requirements.metrics_generation,
            )
        }) {
            slot.take()
                .expect("obsolete job exists")
                .cancellation
                .cancel();
            cancelled = true;
        }
    }
    cancelled
}

fn refresh_observed_metrics<P: TextMeasurementProvider>(view: &mut View<P>) -> bool {
    let metrics_generation = inspect_layout_provider(&view.engine).metrics_generation;
    if metrics_generation == view.observed_metrics_generation {
        return false;
    }
    cancel_active_layout_work(view);
    view.layout.invalidate_text_metrics();
    view.observed_metrics_generation = metrics_generation;
    true
}

fn current_snapshot_for_layout<'a>(
    document: &Document,
    layout: &'a ViewLayout,
    requirements: LayoutProviderRequirements,
) -> Option<&'a crate::layout::LayoutSnapshot> {
    layout.snapshot().filter(|snapshot| {
        snapshot.document_id == document.id()
            && snapshot.document_revision == document.revision()
            && snapshot.configuration_generation == layout.configuration_generation()
            && snapshot.measurement_environment_id == requirements.measurement_environment_id
            && snapshot.metrics_generation == requirements.metrics_generation
    })
}

fn layout_origin_has_exact_geometry(
    snapshot: Option<&crate::layout::LayoutSnapshot>,
    viewport_height: f32,
    top: f32,
) -> bool {
    let Some(snapshot) = snapshot else {
        return false;
    };
    match &snapshot.coverage {
        LayoutCoverage::FullDocument { .. } => true,
        LayoutCoverage::PartialHardLines {
            prefix_is_exact, ..
        } => {
            *prefix_is_exact
                && snapshot.missing_viewport_edges(top, viewport_height) == (false, false)
        }
    }
}

fn restore_viewport_anchor<P: TextMeasurementProvider>(
    view: &mut View<P>,
) -> Result<(), LayoutError> {
    let Some(anchor) = view.viewport_anchor else {
        return Ok(());
    };
    let requested_top = {
        let Some(snapshot) = view.layout.snapshot() else {
            return Ok(());
        };
        let row = &snapshot.rows[viewport::anchor_row_index(snapshot, anchor)?];
        anchor.viewport_top(row)
    };
    view.layout.set_viewport_top(requested_top)?;
    if anchor.reference == ViewportAnchorReference::Baseline {
        viewport::reveal_anchored_row(view, anchor)?;
    }
    Ok(())
}

fn viewport_extension_needed<P: TextMeasurementProvider>(view: &View<P>) -> (bool, bool) {
    viewport_layout_extension_needed(&view.layout)
}

fn viewport_layout_extension_needed(layout: &ViewLayout) -> (bool, bool) {
    let Some(snapshot) = layout.snapshot() else {
        return (true, true);
    };
    snapshot.missing_viewport_edges(layout.viewport_top(), layout.height())
}

fn update_viewport_anchor<P: TextMeasurementProvider>(document: &Document, view: &mut View<P>) {
    let Some(snapshot) = view.layout.snapshot() else {
        view.viewport_anchor = None;
        return;
    };
    if snapshot.document_id != document.id() || snapshot.document_revision != document.revision() {
        return;
    }
    let viewport_top = view.layout.viewport_top();
    let Some(row) = snapshot
        .rows
        .iter()
        .find(|row| row.y + row.height() > viewport_top)
        .or_else(|| snapshot.rows.last())
    else {
        view.viewport_anchor = None;
        return;
    };
    let Ok(point) = document.text_point(row.text_range.start) else {
        view.viewport_anchor = None;
        return;
    };
    let Ok(anchor) = document.text_anchor(
        point,
        Association::AfterInsertion,
        BoundaryAffinity::Downstream,
        DeletionRecovery::PreferFollowingThenPreceding,
    ) else {
        view.viewport_anchor = None;
        return;
    };
    view.viewport_anchor = Some(ViewportTextAnchor {
        anchor,
        offset_from_reference: viewport_top - row.y,
        reference: ViewportAnchorReference::RowTop,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::composition::CompositionUpdate;
    use crate::command::layout_motion::LayoutDemandEdge;
    use crate::command::{CommandStatus, Key, Mode};
    use crate::document::{Encoding, Format, Revision};
    use crate::layout::{
        BoundaryAffinity, HardLineLayoutRegion, LayoutCoverage, MeasurementError,
        MetricsGeneration, MockTextMeasurementProvider, ProviderThreading, RenderRunPolicy,
        ShapeRequest, ShapedFragment,
    };
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Clone, Debug)]
    struct ControlledFailureProvider {
        inner: MockTextMeasurementProvider,
        decline_font_retry: bool,
        fail_next: Arc<AtomicBool>,
        invalidate_during_shape: Arc<AtomicBool>,
        metric_changes_after_shape: Arc<AtomicUsize>,
        shape_calls: Arc<AtomicUsize>,
        generation: Arc<AtomicU64>,
    }

    impl ControlledFailureProvider {
        fn new() -> (Self, Arc<AtomicBool>) {
            let (provider, fail_next, _, _) = Self::new_counted();
            (provider, fail_next)
        }

        fn new_counted() -> (Self, Arc<AtomicBool>, Arc<AtomicUsize>, Arc<AtomicU64>) {
            let fail_next = Arc::new(AtomicBool::new(false));
            let shape_calls = Arc::new(AtomicUsize::new(0));
            let generation = Arc::new(AtomicU64::new(1));
            (
                Self {
                    inner: MockTextMeasurementProvider::new(),
                    decline_font_retry: false,
                    fail_next: Arc::clone(&fail_next),
                    invalidate_during_shape: Arc::new(AtomicBool::new(false)),
                    metric_changes_after_shape: Arc::new(AtomicUsize::new(0)),
                    shape_calls: Arc::clone(&shape_calls),
                    generation: Arc::clone(&generation),
                },
                fail_next,
                shape_calls,
                generation,
            )
        }
    }

    impl TextMeasurementProvider for ControlledFailureProvider {
        fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
            self.inner.measurement_environment_id()
        }

        fn metrics_generation(&self) -> MetricsGeneration {
            MetricsGeneration(self.generation.load(Ordering::Acquire))
        }

        fn render_run_policy(&self) -> Option<RenderRunPolicy> {
            self.inner.render_run_policy()
        }

        fn shape_batch(
            &mut self,
            requests: &[ShapeRequest<'_>],
        ) -> Result<Vec<ShapedFragment>, MeasurementError> {
            self.shape_calls.fetch_add(1, Ordering::AcqRel);
            if self.invalidate_during_shape.swap(false, Ordering::AcqRel) {
                self.generation.fetch_add(1, Ordering::AcqRel);
                return Err(MeasurementError::Provider(
                    "font registration during shaping".into(),
                ));
            }
            // These atomicity tests model a failed request with no viable
            // default-font recovery, rather than a single transient failure.
            if self.decline_font_retry {
                self.decline_font_retry = false;
                return Err(MeasurementError::Provider(
                    "injected post-commit failure".into(),
                ));
            }
            if self.fail_next.swap(false, Ordering::AcqRel) {
                self.decline_font_retry = true;
                return Err(MeasurementError::Provider(
                    "injected post-commit failure".to_owned(),
                ));
            }
            let generation = self.metrics_generation();
            self.inner.set_metrics_generation(generation);
            let result = self.inner.shape_batch(requests);
            if self
                .metric_changes_after_shape
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
            result
        }
    }

    #[derive(Clone, Debug)]
    struct InstrumentedCoordinatorProvider {
        inner: MockTextMeasurementProvider,
        shaped_bytes: Arc<AtomicUsize>,
        shape_calls: Arc<AtomicUsize>,
        generation: Arc<AtomicU64>,
        threading: ProviderThreading,
        metric_scale: f32,
        maximum_request_bytes: usize,
    }

    impl InstrumentedCoordinatorProvider {
        fn new(
            threading: ProviderThreading,
        ) -> (Self, Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<AtomicU64>) {
            let shaped_bytes = Arc::new(AtomicUsize::new(0));
            let shape_calls = Arc::new(AtomicUsize::new(0));
            let generation = Arc::new(AtomicU64::new(1));
            (
                Self {
                    inner: MockTextMeasurementProvider::new(),
                    shaped_bytes: Arc::clone(&shaped_bytes),
                    shape_calls: Arc::clone(&shape_calls),
                    generation: Arc::clone(&generation),
                    threading,
                    metric_scale: 1.0,
                    maximum_request_bytes: 0,
                },
                shaped_bytes,
                shape_calls,
                generation,
            )
        }

        fn with_metric_scale(mut self, metric_scale: f32) -> Self {
            self.metric_scale = metric_scale;
            self
        }
    }

    impl TextMeasurementProvider for InstrumentedCoordinatorProvider {
        fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
            self.inner.measurement_environment_id()
        }

        fn metrics_generation(&self) -> MetricsGeneration {
            MetricsGeneration(self.generation.load(Ordering::Acquire))
        }

        fn render_run_policy(&self) -> Option<RenderRunPolicy> {
            self.inner.render_run_policy()
        }

        fn threading(&self) -> ProviderThreading {
            self.threading
        }

        fn shape_batch(
            &mut self,
            requests: &[ShapeRequest<'_>],
        ) -> Result<Vec<ShapedFragment>, MeasurementError> {
            self.maximum_request_bytes = self.maximum_request_bytes.max(
                requests
                    .iter()
                    .map(|request| {
                        request.text.len()
                            + request.context_before.len()
                            + request.context_after.len()
                    })
                    .max()
                    .unwrap_or(0),
            );
            self.shape_calls.fetch_add(1, Ordering::AcqRel);
            self.shaped_bytes.fetch_add(
                requests
                    .iter()
                    .map(|request| {
                        request.text.len()
                            + request.context_before.len()
                            + request.context_after.len()
                    })
                    .sum::<usize>(),
                Ordering::AcqRel,
            );
            let generation = self.metrics_generation();
            self.inner.set_metrics_generation(generation);
            let mut responses = self.inner.shape_batch(requests)?;
            if self.metric_scale != 1.0 {
                for response in &mut responses {
                    response.default_metrics.ascent *= self.metric_scale;
                    response.default_metrics.descent *= self.metric_scale;
                    response.default_metrics.leading *= self.metric_scale;
                    for cluster in &mut response.clusters {
                        cluster.metrics.ascent *= self.metric_scale;
                        cluster.metrics.descent *= self.metric_scale;
                        cluster.metrics.leading *= self.metric_scale;
                    }
                }
            }
            Ok(responses)
        }
    }

    fn key(character: char) -> CoreEvent {
        CoreEvent::Input(InputEvent::Key(Key::Char(character)))
    }

    fn text(value: &str) -> CoreEvent {
        CoreEvent::Input(InputEvent::Text(value.to_owned()))
    }

    fn begin_composition<P: TextMeasurementProvider>(
        core: &Core<P>,
        range: std::ops::Range<usize>,
    ) -> CoreEvent {
        CoreEvent::Composition(CompositionEvent::Begin(
            crate::command::composition::CompositionTarget::at_offsets(core.document(), range)
                .unwrap(),
        ))
    }

    #[test]
    fn a_view_receives_an_initial_exact_layout() {
        let mut core = Core::new(Document::new("hello world"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let layout = core.layout(view).unwrap();
        let snapshot = layout.snapshot().expect("initial layout");
        assert_eq!(snapshot.document_revision, core.document().revision());
        assert!(!snapshot.rows.is_empty());
        assert!(matches!(
            snapshot.coverage,
            LayoutCoverage::PartialHardLines { .. }
        ));
    }

    #[test]
    fn immediate_viewport_focus_uses_semantic_hard_lines_with_literal_lf_content() {
        let first_line = "x\n".repeat(100) + "z";
        let source = format!("{first_line}\rtail");
        let document = Document::from_bytes_with_file_format(
            source.into_bytes(),
            Encoding::Utf8,
            Format::PlainText,
            crate::document::FileFormat::Mac,
        )
        .unwrap();
        assert_eq!(document.line_count(), 2);
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 20_000.0, 48.0);
        let focus = first_line.len() - 1;
        {
            let document = &core.document;
            let view = core.views.get_mut(&view).unwrap();
            assert!(view.commands.set_cursor(document, focus));
        }

        core.materialize_immediate_viewport(view, ImmediateLayoutIntent::RevealCaret)
            .unwrap();
        let snapshot = core.layout(view).unwrap().snapshot().unwrap();
        assert!(snapshot.coverage.hard_lines().contains(&0));
        assert!(snapshot
            .rows
            .iter()
            .any(|row| row.hard_line_index == 0 && row.hard_line_range == (0..first_line.len())));
        assert!(snapshot
            .caret_point(focus, BoundaryAffinity::Downstream)
            .is_ok());
    }

    #[test]
    fn insert_undo_and_redo_flow_through_one_coordinator() {
        let mut core = Core::new(Document::new(""));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);

        core.handle(view, key('i')).unwrap();
        let inserted = core.handle(view, text("héllo")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert!(inserted.document_changed);
        let position_map = inserted
            .position_map
            .as_ref()
            .expect("a committed input publishes its exact position map");
        assert_eq!(position_map.source_revision(), Revision(0));
        assert_eq!(position_map.target_revision(), core.document().revision());
        assert_eq!(core.document().owned_text(), "héllo");
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
        assert_eq!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .document_revision,
            core.document().revision()
        );

        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "");
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().owned_text(), "héllo");
    }

    #[test]
    fn views_share_the_buffer_but_keep_cursor_and_layout_state_local() {
        let mut core = Core::new(Document::new("abc"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 80.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 240.0, 100.0);

        core.handle(first, key('l')).unwrap();
        assert_eq!(core.command_state(first).unwrap().cursor(), 1);
        assert_eq!(core.command_state(second).unwrap().cursor(), 0);
        assert_ne!(
            core.layout(first).unwrap().width(),
            core.layout(second).unwrap().width()
        );

        core.handle(first, key('i')).unwrap();
        core.handle(first, text("X")).unwrap();
        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "aXbc");
        assert_eq!(
            core.layout(second)
                .unwrap()
                .snapshot()
                .unwrap()
                .document_revision,
            core.document().revision(),
            "a shared edit rematerializes each visible view against the new revision"
        );
    }

    #[test]
    fn inactive_visual_block_rebases_across_an_insertion_before_it() {
        let mut core = Core::new(Document::new("head\nabcd\nefgh\nijkl"));
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        {
            let document = &core.document;
            assert!(core
                .views
                .get_mut(&reader)
                .unwrap()
                .commands
                .set_cursor(document, 5));
        }

        for event in [
            CoreEvent::Input(InputEvent::Key(Key::Ctrl('v'))),
            key('l'),
            key('j'),
        ] {
            core.handle(reader, event).unwrap();
        }
        assert_eq!(
            core.command_state(reader).unwrap().mode(),
            Mode::VisualBlock
        );

        core.handle(writer, key('i')).unwrap();
        core.handle(writer, text("XX")).unwrap();
        core.handle(writer, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        let reader_state = core.command_state(reader).unwrap();
        assert_eq!(reader_state.mode(), Mode::VisualBlock);
        assert!(reader_state.visual_block().is_some());
        assert_eq!(reader_state.visual_block_rebind_error(), None);
        core.handle(reader, key('y')).unwrap();
        let register = core
            .command_state(reader)
            .unwrap()
            .register('0')
            .expect("Visual Block yank publishes register zero");
        assert_eq!(register.kind, crate::command::RegisterKind::Blockwise);
        assert_eq!(register.text, "ab\nef");
        assert_eq!(core.document().owned_text(), "XXhead\nabcd\nefgh\nijkl");
    }

    #[test]
    fn inactive_visual_block_rebases_an_edit_inside_its_rectangle() {
        let mut core = Core::new(Document::new("abcd\nefgh\nijkl"));
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        for event in [
            CoreEvent::Input(InputEvent::Key(Key::Ctrl('v'))),
            key('l'),
            key('j'),
        ] {
            core.handle(reader, event).unwrap();
        }
        {
            let document = &core.document;
            assert!(core
                .views
                .get_mut(&writer)
                .unwrap()
                .commands
                .set_cursor(document, 1));
        }
        core.handle(writer, key('i')).unwrap();
        core.handle(writer, text("Z")).unwrap();
        core.handle(writer, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        assert_eq!(
            core.command_state(reader).unwrap().mode(),
            Mode::VisualBlock
        );
        assert!(core.command_state(reader).unwrap().visual_block().is_some());
        let deleted = core.handle(reader, key('d')).unwrap();
        assert!(deleted.document_changed);
        assert_eq!(core.document().owned_text(), "bcd\ngh\nijkl");
        let register = core
            .command_state(reader)
            .unwrap()
            .register('1')
            .expect("Visual Block delete publishes register one");
        assert_eq!(register.kind, crate::command::RegisterKind::Blockwise);
        assert_eq!(register.text, "aZ\nef");
    }

    #[test]
    fn resize_rebinds_a_wrapped_proportional_visual_block_before_editing() {
        let source = "iiii WWWW one two three four five";
        let mut core = Core::new(Document::new(source));
        let view = core.add_view(MockTextMeasurementProvider::new(), 45.0, 100.0);
        assert!(core.layout(view).unwrap().snapshot().unwrap().rows.len() >= 3);
        for event in [
            CoreEvent::Input(InputEvent::Key(Key::Ctrl('v'))),
            key('l'),
            key('2'),
            key('j'),
        ] {
            core.handle(view, event).unwrap();
        }

        core.handle(
            view,
            CoreEvent::Resize {
                width: 70.0,
                height: 100.0,
            },
        )
        .unwrap();
        let state = core.command_state(view).unwrap();
        assert_eq!(state.mode(), Mode::VisualBlock);
        assert_eq!(state.visual_block_rebind_error(), None);
        let selection = state
            .visual_block()
            .expect("resize installs freshly rebound block geometry");
        let snapshot = core.layout(view).unwrap().snapshot().unwrap();
        assert_eq!(selection.anchor.layout_revision, snapshot.revision);
        assert_eq!(selection.active.layout_revision, snapshot.revision);
        let resolved = crate::command::visual_block::resolve_block_selection(
            selection,
            snapshot,
            &core.document().hard_line_snapshot(),
        )
        .unwrap();
        let mut expected_document = core.document().owned_text();
        let expected_register = resolved
            .rows
            .iter()
            .map(|row| {
                row.ranges
                    .iter()
                    .map(|range| &expected_document[range.clone()])
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for segment in resolved.range_set.segments.iter().rev() {
            expected_document.replace_range(segment.range.clone(), "");
        }

        let deleted = core.handle(view, key('d')).unwrap();
        assert!(deleted.document_changed);
        assert_eq!(core.document().owned_text(), expected_document);
        let register = core
            .command_state(view)
            .unwrap()
            .register('1')
            .expect("the rebound rectangle is deleted blockwise");
        assert_eq!(register.kind, crate::command::RegisterKind::Blockwise);
        assert_eq!(register.text, expected_register);
    }

    #[test]
    fn registers_and_dot_repeat_are_shared_across_views() {
        let mut core = Core::new(Document::new("abc"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(first, key('y')).unwrap();
        core.handle(first, key('l')).unwrap();
        assert_eq!(
            core.command_state(second)
                .unwrap()
                .register('"')
                .unwrap()
                .text,
            "a"
        );
        core.handle(second, key('p')).unwrap();
        assert_eq!(core.document().owned_text(), "aabc");

        let mut core = Core::new(Document::new("one two"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in ['c', 'w', 'X'] {
            core.handle(first, key(character)).unwrap();
        }
        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(second, key('w')).unwrap();
        core.handle(second, key('.')).unwrap();
        assert_eq!(core.document().owned_text(), "X X");
    }

    #[test]
    fn marks_are_shared_rebased_once_and_compound_assignments_stay_current() {
        let mut core = Core::new(Document::new("abc"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        for character in ['l', 'm', 'a'] {
            core.handle(first, key(character)).unwrap();
        }
        core.handle(second, key('`')).unwrap();
        core.handle(second, key('a')).unwrap();
        assert_eq!(core.command_state(second).unwrap().cursor(), 1);
        let first_jump = core
            .handle(first, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        assert!(matches!(
            first_jump.command.unwrap().status,
            CommandStatus::Error(ref message) if message.contains("jump list")
        ));
        core.handle(second, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        assert_eq!(
            core.command_state(second).unwrap().cursor(),
            0,
            "the jump made in the second view is absent from the first"
        );

        core.handle(first, key('0')).unwrap();
        core.handle(second, key('0')).unwrap();
        core.handle(second, key('i')).unwrap();
        core.handle(second, text("X")).unwrap();
        core.handle(second, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(first, key('0')).unwrap();
        core.handle(first, key('`')).unwrap();
        core.handle(first, key('a')).unwrap();
        assert_eq!(
            core.command_state(first).unwrap().cursor(),
            2,
            "the shared mark follows the original b through exactly one map"
        );

        // Record an edit followed by a mark assignment. During macro replay,
        // that assignment is already expressed in the outer command's target
        // snapshot and must not be mapped a second time.
        let mut core = Core::new(Document::new("abc"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for event in [
            key('q'),
            key('a'),
            key('i'),
            text("X"),
            CoreEvent::Input(InputEvent::Key(Key::Escape)),
            key('l'),
            key('m'),
            key('a'),
            key('q'),
        ] {
            core.handle(first, event).unwrap();
        }
        core.handle(first, key('u')).unwrap();
        core.handle(second, key('l')).unwrap();
        core.handle(second, key('@')).unwrap();
        core.handle(second, key('a')).unwrap();
        assert_eq!(core.document().owned_text(), "aXbc");
        core.handle(first, key('0')).unwrap();
        core.handle(first, key('`')).unwrap();
        core.handle(first, key('a')).unwrap();
        assert_eq!(core.command_state(first).unwrap().cursor(), 2);
    }

    #[test]
    fn search_and_substitute_histories_are_shared_across_views() {
        let mut core = Core::new(Document::new("one two one"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        for character in "/one".chars() {
            core.handle(first, key(character)).unwrap();
        }
        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        assert_eq!(core.command_state(first).unwrap().cursor(), 8);
        core.handle(second, key('/')).unwrap();
        core.handle(second, CoreEvent::Input(InputEvent::Key(Key::Up)))
            .unwrap();
        assert_eq!(
            core.command_state(second).unwrap().command_line(),
            Some("one")
        );
        core.handle(second, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(second, key('n')).unwrap();
        assert_eq!(core.command_state(second).unwrap().cursor(), 8);
        core.handle(second, key('N')).unwrap();
        assert_eq!(core.command_state(second).unwrap().cursor(), 0);

        let mut core = Core::new(Document::new("a\na"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in ":s/a/A/".chars() {
            core.handle(first, key(character)).unwrap();
        }
        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "A\na");

        core.handle(second, key(':')).unwrap();
        core.handle(second, CoreEvent::Input(InputEvent::Key(Key::Up)))
            .unwrap();
        assert_eq!(
            core.command_state(second).unwrap().command_line(),
            Some("s/a/A/")
        );
        core.handle(second, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(second, key('j')).unwrap();
        assert_eq!(
            core.command_state(second).unwrap().cursor(),
            2,
            "j reaches the second visual row"
        );
        for character in ":&".chars() {
            core.handle(second, key(character)).unwrap();
        }
        core.handle(second, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "A\nA");

        for character in ":set fileformats=mac".chars() {
            core.handle(first, key(character)).unwrap();
        }
        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        assert_eq!(
            core.command_state(second).unwrap().fileformats_option(),
            &[crate::document::FileFormat::Mac]
        );
    }

    #[test]
    fn composition_rebased_marks_use_buffer_state() {
        let mut core = Core::new(Document::new("abc"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in ['l', 'm', 'a'] {
            core.handle(first, key(character)).unwrap();
        }
        core.handle(second, begin_composition(&core, 0..0)).unwrap();
        core.handle(
            second,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate {
                marked_text: "X".to_owned(),
                selected_range: 1..1,
            })),
        )
        .unwrap();
        core.handle(second, CoreEvent::Composition(CompositionEvent::Commit))
            .unwrap();
        core.handle(first, key('0')).unwrap();
        core.handle(first, key('`')).unwrap();
        core.handle(first, key('a')).unwrap();
        assert_eq!(core.command_state(first).unwrap().cursor(), 2);
    }

    #[test]
    fn composition_commits_use_shared_ordinary_undo_and_redo() {
        let mut core = Core::new(Document::new("abc\ndef"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        for (range, replacement) in [(1..2, "X"), (2..3, "Y")] {
            core.handle(writer, begin_composition(&core, range))
                .unwrap();
            core.handle(
                writer,
                CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate {
                    marked_text: replacement.to_owned(),
                    selected_range: replacement.len()..replacement.len(),
                })),
            )
            .unwrap();
            core.handle(writer, CoreEvent::Composition(CompositionEvent::Commit))
                .unwrap();
        }
        assert_eq!(core.document().owned_text(), "aXY\ndef");

        core.handle(reader, key('j')).unwrap();
        core.handle(reader, key('2')).unwrap();
        core.handle(reader, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc\ndef");
        core.handle(writer, key('2')).unwrap();
        core.handle(writer, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().owned_text(), "aXY\ndef");
    }

    #[test]
    fn failed_input_does_not_publish_partial_buffer_state() {
        let document =
            Document::from_bytes(b"ab".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
        let mut core = Core::new(document);
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        core.handle(first, key('y')).unwrap();
        core.handle(first, key('l')).unwrap();
        core.handle(second, key('R')).unwrap();

        let result = core.handle(second, text("😀"));
        assert!(matches!(
            result,
            Err(CoreError::Document(
                DocumentError::UnrepresentableCharacter {
                    encoding: Encoding::Latin1,
                    ..
                }
            ))
        ));
        assert_eq!(core.document().owned_text(), "ab");
        assert_eq!(
            core.command_state(first)
                .unwrap()
                .register('"')
                .unwrap()
                .text,
            "a"
        );
        assert_eq!(
            core.command_state(second)
                .unwrap()
                .register('"')
                .unwrap()
                .text,
            "a"
        );
    }

    #[test]
    fn macro_registers_are_shared_while_view_interaction_state_stays_local() {
        let mut core = Core::new(Document::new("abcd"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 80.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 240.0, 100.0);

        for character in ['q', 'a', 'x', 'q'] {
            core.handle(first, key(character)).unwrap();
        }
        assert_eq!(core.document().owned_text(), "bcd");
        core.handle(second, key('@')).unwrap();
        core.handle(second, key('a')).unwrap();
        assert_eq!(core.document().owned_text(), "cd");

        core.handle(first, key('v')).unwrap();
        core.handle(first, key('l')).unwrap();
        assert_eq!(
            core.command_state(first).unwrap().mode(),
            Mode::VisualCharacter
        );
        assert_eq!(core.command_state(second).unwrap().mode(), Mode::Normal);
        assert!(core.command_state(first).unwrap().visual_anchor().is_some());
        assert!(core
            .command_state(second)
            .unwrap()
            .visual_anchor()
            .is_none());

        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(first, key(':')).unwrap();
        core.handle(first, text("set")).unwrap();
        assert_eq!(
            core.command_state(first).unwrap().command_line(),
            Some("set")
        );
        assert_eq!(core.command_state(second).unwrap().command_line(), None);

        core.handle(first, CoreEvent::SetWrap(false)).unwrap();
        assert!(!core.layout(first).unwrap().wrap());
        assert!(core.layout(second).unwrap().wrap());
        assert_ne!(
            core.command_state(first).unwrap().cursor(),
            core.command_state(second).unwrap().cursor()
        );
    }

    #[test]
    fn resize_changes_only_the_target_view_layout() {
        let mut core = Core::new(Document::new("one two three four"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let document_revision = core.document().revision();
        let old_layout_revision = core.layout(view).unwrap().snapshot().unwrap().revision;

        let outcome = core
            .handle(
                view,
                CoreEvent::Resize {
                    width: 40.0,
                    height: 100.0,
                },
            )
            .unwrap();
        assert!(!outcome.document_changed);
        assert!(outcome.layout_changed);
        assert_eq!(core.document().revision(), document_revision);
        assert_ne!(
            core.layout(view).unwrap().snapshot().unwrap().revision,
            old_layout_revision
        );
    }

    #[test]
    fn native_file_format_is_shared_standalone_history_and_preserves_group_owner() {
        let document = Document::from_bytes_with_file_format(
            b"a\nb".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Unix,
        )
        .unwrap();
        let mut core = Core::new(document);
        let owner = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        let invoker = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(owner, key('i')).unwrap();
        core.handle(owner, text("x")).unwrap();
        let text_revision = core.document().revision();
        assert_eq!(core.edit_group_owner, Some(owner));

        let outcome = core
            .handle(
                invoker,
                CoreEvent::SetFileFormat {
                    document: core.document().id(),
                    revision: text_revision,
                    target: FileFormat::Dos,
                },
            )
            .unwrap();
        assert!(outcome.document_changed);
        assert!(outcome.position_map.is_some());
        assert_eq!(core.document().file_format(), FileFormat::Dos);
        assert_eq!(core.document().source_bytes(), b"xa\r\nb");
        assert_eq!(core.document().history_status().node_count, 3);
        assert_eq!(core.edit_group_owner, None);
        assert_eq!(core.command_state(owner).unwrap().mode(), Mode::Insert);

        core.handle(
            owner,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().file_format(), FileFormat::Unix);
        assert_eq!(core.document().owned_text(), "xa\nb");
        core.handle(
            owner,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().owned_text(), "a\nb");
        assert_eq!(core.command_state(owner).unwrap().cursor(), 0);
    }

    #[test]
    fn markdown_semantic_style_query_and_event_are_exact_and_undoable() {
        let document = Document::from_bytes_with_file_format(
            b"alpha beta".to_vec(),
            Encoding::Utf8,
            Format::Markdown,
            FileFormat::Unix,
        )
        .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);
        core.handle(view, key('v')).unwrap();
        core.handle(view, key('4')).unwrap();
        core.handle(view, key('l')).unwrap();

        let before = core
            .selection_semantic_style_presentation(view, SemanticInlineStyle::Strong)
            .unwrap();
        assert_eq!(before.selection_kind(), LogicalSelectionKind::Character);
        assert_eq!(before.state(), SemanticStyleState::Off);
        assert!(before.can_set());
        assert!(!before.can_clear());
        let selection = before.selection().unwrap().clone();
        assert_eq!(selection.range(), 0..5);
        let history_before = core.document().history_status().node_count;
        let first_layout = core.layout(view).unwrap().snapshot().unwrap().revision;

        let outcome = core
            .handle(
                view,
                CoreEvent::SetSelectionSemanticStyle {
                    expected: selection,
                    style: SemanticInlineStyle::Strong,
                    enabled: true,
                },
            )
            .unwrap();
        assert!(outcome.document_changed);
        assert!(outcome.layout_changed);
        assert_eq!(core.document().owned_text(), "alpha beta");
        assert_eq!(core.document().source_bytes(), b"**alpha** beta");
        assert_eq!(
            core.document().history_status().node_count,
            history_before + 1
        );
        assert_eq!(
            core.command_state(view).unwrap().mode(),
            Mode::VisualCharacter
        );
        assert_eq!(
            core.selection_semantic_style_presentation(view, SemanticInlineStyle::Strong)
                .unwrap()
                .state(),
            SemanticStyleState::On
        );
        assert_ne!(
            core.layout(view).unwrap().snapshot().unwrap().revision,
            first_layout
        );

        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), b"alpha beta");
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), b"**alpha** beta");
    }

    #[test]
    fn semantic_style_rejects_stale_or_non_linear_selection_without_mutation() {
        let document = Document::from_bytes_with_file_format(
            b"**bold** plain".to_vec(),
            Encoding::Utf8,
            Format::Markdown,
            FileFormat::Unix,
        )
        .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);
        core.handle(view, key('v')).unwrap();
        core.handle(view, key('3')).unwrap();
        core.handle(view, key('l')).unwrap();
        let exact = core
            .selection_semantic_style_presentation(view, SemanticInlineStyle::Strong)
            .unwrap();
        assert_eq!(exact.state(), SemanticStyleState::On);
        assert!(exact.can_clear());
        let stale = exact.selection().unwrap().clone();
        core.handle(view, key('l')).unwrap();
        let source = core.document().source_bytes();
        let revision = core.document().revision();
        assert_eq!(
            core.handle(
                view,
                CoreEvent::SetSelectionSemanticStyle {
                    expected: stale,
                    style: SemanticInlineStyle::Strong,
                    enabled: false,
                },
            ),
            Err(CoreError::StaleLogicalSelection)
        );
        assert_eq!(core.document().source_bytes(), source);
        assert_eq!(core.document().revision(), revision);

        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('v'))))
            .unwrap();
        let block = core
            .selection_semantic_style_presentation(view, SemanticInlineStyle::Strong)
            .unwrap();
        assert_eq!(block.selection_kind(), LogicalSelectionKind::Block);
        assert!(block.selection().is_none());
        assert!(!block.can_set());
        assert!(!block.can_clear());
    }

    #[test]
    fn semantic_style_presentation_reports_plain_disabled_and_markdown_mixed() {
        let mut plain = Core::new(Document::new("plain"));
        let plain_view = plain.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);
        plain.handle(plain_view, key('v')).unwrap();
        plain.handle(plain_view, key('4')).unwrap();
        plain.handle(plain_view, key('l')).unwrap();
        let unsupported = plain
            .selection_semantic_style_presentation(plain_view, SemanticInlineStyle::Strong)
            .unwrap();
        assert_eq!(unsupported.state(), SemanticStyleState::Off);
        assert!(!unsupported.can_set());
        assert!(!unsupported.can_clear());

        let document = Document::from_bytes_with_file_format(
            b"**bold** plain".to_vec(),
            Encoding::Utf8,
            Format::Markdown,
            FileFormat::Unix,
        )
        .unwrap();
        let mut markdown = Core::new(document);
        let markdown_view = markdown.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);
        markdown.handle(markdown_view, key('v')).unwrap();
        markdown.handle(markdown_view, key('9')).unwrap();
        markdown.handle(markdown_view, key('l')).unwrap();
        let mixed = markdown
            .selection_semantic_style_presentation(markdown_view, SemanticInlineStyle::Strong)
            .unwrap();
        assert_eq!(mixed.state(), SemanticStyleState::Mixed);
        assert!(mixed.can_set());
        assert!(!mixed.can_clear());
        let expected = markdown.list_selection_identity(markdown_view).unwrap();
        markdown
            .handle(
                markdown_view,
                CoreEvent::SetSelectionSemanticStyle {
                    expected,
                    style: SemanticInlineStyle::Strong,
                    enabled: true,
                },
            )
            .unwrap();
        assert_eq!(markdown.document().owned_text(), "bold plain");
        assert_eq!(
            markdown
                .selection_semantic_style_presentation(markdown_view, SemanticInlineStyle::Strong)
                .unwrap()
                .state(),
            SemanticStyleState::On
        );
    }

    #[test]
    fn rejected_native_file_format_is_atomic_and_leaves_open_group_intact() {
        let document = Document::from_bytes_with_file_format(
            b"a\rb\n".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Unix,
        )
        .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("x")).unwrap();
        let revision = core.document().revision();
        let source = core.document().source_bytes();
        let group_depth = core.document().edit_group_depth();

        let error = core
            .handle(
                view,
                CoreEvent::SetFileFormat {
                    document: core.document().id(),
                    revision,
                    target: FileFormat::Mac,
                },
            )
            .unwrap_err();
        assert_eq!(
            error,
            CoreError::Document(DocumentError::LineEndingConversionWouldReinterpretContent)
        );
        assert_eq!(core.document().revision(), revision);
        assert_eq!(core.document().source_bytes(), source);
        assert_eq!(core.document().edit_group_depth(), group_depth);
        assert_eq!(core.edit_group_owner, Some(view));
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);

        let stale = core
            .handle(
                view,
                CoreEvent::SetFileFormat {
                    document: core.document().id(),
                    revision: Revision(revision.0.saturating_sub(1)),
                    target: FileFormat::Dos,
                },
            )
            .unwrap_err();
        assert!(matches!(
            stale,
            CoreError::Document(DocumentError::WrongSnapshot { .. })
        ));
        assert_eq!(core.document().edit_group_depth(), group_depth);
    }

    #[test]
    fn horizontal_origin_is_independent_presentation_state_and_preserves_active_work() {
        let (provider, _, shape_calls, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let mut core = Core::new(Document::new("WWWWWWWWWWWWWWWW\nindependent"));
        let first = core.add_view(provider.clone(), 40.0, 48.0);
        let second = core.add_view(provider, 40.0, 48.0);
        core.handle(first, CoreEvent::SetWrap(false)).unwrap();
        core.handle(second, CoreEvent::SetWrap(false)).unwrap();

        let before_snapshot = core
            .layout(first)
            .unwrap()
            .snapshot()
            .expect("nowrap layout")
            .clone();
        let before_configuration = core.layout(first).unwrap().configuration_generation();
        let before_calls = shape_calls.load(Ordering::Acquire);
        let cancellation = LayoutCancellationToken::new();
        let request = core
            .prepare_view_layout_job(
                first,
                LayoutJobPriority::Background,
                LayoutJobRegion::HardLines(HardLineLayoutRegion::new(0..1).unwrap()),
                cancellation.clone(),
            )
            .unwrap();
        let active_job = request.job_id();

        let outcome = core
            .handle(
                first,
                CoreEvent::SetViewportOrigin {
                    left: 50.0,
                    top: None,
                },
            )
            .unwrap();

        assert!(outcome.layout_changed);
        assert_eq!(core.viewport_state(first).unwrap().left(), 50.0);
        assert_eq!(core.viewport_state(second).unwrap().left(), 0.0);
        assert_eq!(
            core.layout(first).unwrap().configuration_generation(),
            before_configuration
        );
        assert_eq!(
            core.layout(first).unwrap().snapshot().unwrap(),
            &before_snapshot,
            "scroll is not part of immutable document-coordinate geometry"
        );
        assert_eq!(shape_calls.load(Ordering::Acquire), before_calls);
        assert!(!cancellation.is_cancelled());
        assert_eq!(
            core.views
                .get(&first)
                .and_then(|view| view.active_layout_work.as_ref())
                .map(|work| work.job_id),
            Some(active_job)
        );

        core.handle(first, CoreEvent::SetWrap(true)).unwrap();
        let wrapped = core.viewport_state(first).unwrap();
        assert_eq!(wrapped.left(), 0.0);
        assert!(wrapped.maximum_left().unwrap() > 0.0);
        assert!(wrapped.wrap());
    }

    #[test]
    fn viewport_origin_validation_and_vertical_install_are_atomic() {
        let contents = (0..200)
            .map(|line| format!("WWWWWWWWWWWWWWWW {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut core = Core::new(Document::new(contents));
        let view = core.add_view(MockTextMeasurementProvider::new(), 40.0, 32.0);
        core.handle(view, CoreEvent::SetWrap(false)).unwrap();
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 20.0,
                top: None,
            },
        )
        .unwrap();
        let initial = core.viewport_state(view).unwrap();
        let snapshot_revision = core.layout(view).unwrap().snapshot().unwrap().revision;
        let cursor = core.command_state(view).unwrap().cursor();

        assert_eq!(
            core.handle(
                view,
                CoreEvent::SetViewportOrigin {
                    left: f32::NAN,
                    top: Some(10.0),
                },
            ),
            Err(CoreError::Layout(LayoutError::InvalidGeometry))
        );
        assert_eq!(
            core.handle(
                view,
                CoreEvent::SetViewportOrigin {
                    left: 30.0,
                    top: Some(f32::INFINITY),
                },
            ),
            Err(CoreError::Layout(LayoutError::InvalidGeometry))
        );
        assert_eq!(core.viewport_state(view).unwrap(), initial);
        assert_eq!(
            core.layout(view).unwrap().snapshot().unwrap().revision,
            snapshot_revision
        );
        assert_eq!(core.command_state(view).unwrap().cursor(), cursor);

        let outcome = core
            .handle(
                view,
                CoreEvent::SetViewportOrigin {
                    left: 30.0,
                    top: Some(800.0),
                },
            )
            .unwrap();
        let scrolled = core.viewport_state(view).unwrap();
        let snapshot = core.layout(view).unwrap().snapshot().unwrap();
        let vertical = snapshot.coverage.vertical_range().unwrap();
        assert!(outcome.layout_changed);
        assert_eq!(scrolled.left(), 30.0);
        assert!(vertical.start <= scrolled.top());
        assert!(scrolled.top() + core.layout(view).unwrap().height() <= vertical.end);
        assert_ne!(snapshot.revision, snapshot_revision);
        assert_eq!(core.command_state(view).unwrap().cursor(), cursor);

        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 10.0,
                top: Some(-100.0),
            },
        )
        .unwrap();
        let clamped = core.viewport_state(view).unwrap();
        assert_eq!(clamped.left(), 10.0);
        assert_eq!(clamped.top(), 0.0);
        assert_eq!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .coverage
                .hard_lines()
                .start,
            0
        );
    }

    #[test]
    fn far_vertical_scrolls_are_bounded_and_do_not_layout_the_caret_gap() {
        const LINE_COUNT: usize = 1_000_000;
        let (provider, shaped_bytes, _, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let mut core = Core::new(Document::layout_test_with_line_count(LINE_COUNT));
        let view = core.add_view(provider, 320.0, 96.0);
        let cursor = core.command_state(view).unwrap().cursor();

        for requested_top in [12_000_000.0, 14_000_000.0, 1_000_000.0] {
            let before = shaped_bytes.load(Ordering::Acquire);
            let outcome = core
                .handle(
                    view,
                    CoreEvent::SetViewportOrigin {
                        left: 0.0,
                        top: Some(requested_top),
                    },
                )
                .unwrap();
            let layout = core.layout(view).unwrap();
            let snapshot = layout.snapshot().unwrap();
            let coverage = snapshot.coverage.hard_lines();
            let vertical = snapshot.coverage.vertical_range().unwrap();
            let shaped = shaped_bytes.load(Ordering::Acquire) - before;

            assert!(outcome.layout_changed);
            assert!(matches!(
                snapshot.coverage,
                LayoutCoverage::PartialHardLines { .. }
            ));
            assert!(coverage.start > 10_000, "far scroll stayed near the caret");
            assert!(coverage.end - coverage.start < 100);
            assert!(shaped < 10_000, "far scroll shaped {shaped} bytes");
            assert!(vertical.start <= layout.viewport_top());
            assert!(layout.viewport_top() + layout.height() <= vertical.end);
            assert!(!core.viewport_state(view).unwrap().top_is_exact());
            assert_eq!(core.command_state(view).unwrap().cursor(), cursor);
        }

        let before = shaped_bytes.load(Ordering::Acquire);
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(f32::MAX),
            },
        )
        .unwrap();
        let layout = core.layout(view).unwrap();
        let snapshot = layout.snapshot().unwrap();
        assert_eq!(snapshot.coverage.hard_lines().end, LINE_COUNT);
        assert!(snapshot.coverage.hard_lines().len() < 100);
        assert!(shaped_bytes.load(Ordering::Acquire) - before < 10_000);
        let vertical = snapshot.coverage.vertical_range().unwrap();
        assert_eq!(
            layout.viewport_top(),
            (vertical.end - layout.height()).max(vertical.start)
        );

        let before = shaped_bytes.load(Ordering::Acquire);
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(-1.0),
            },
        )
        .unwrap();
        let layout = core.layout(view).unwrap();
        assert_eq!(layout.viewport_top(), 0.0);
        assert_eq!(layout.snapshot().unwrap().coverage.hard_lines().start, 0);
        assert!(shaped_bytes.load(Ordering::Acquire) - before < 10_000);
    }

    #[test]
    fn failed_vertical_layout_preserves_snapshot_origin_anchor_and_active_work() {
        let contents = (0..200)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (provider, fail_next, _, _) = ControlledFailureProvider::new_counted();
        let mut core = Core::new(Document::new(contents));
        let view = core.add_view(provider, 200.0, 48.0);
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 20.0,
                top: None,
            },
        )
        .unwrap();
        let cancellation = LayoutCancellationToken::new();
        let request = core
            .prepare_view_layout_job(
                view,
                LayoutJobPriority::Background,
                LayoutJobRegion::HardLines(HardLineLayoutRegion::new(100..101).unwrap()),
                cancellation.clone(),
            )
            .unwrap();
        let active_job = request.job_id();
        let before_state = core.viewport_state(view).unwrap();
        let before_layout = core.layout(view).unwrap().clone();
        let before_anchor = core.views.get(&view).unwrap().viewport_anchor;
        let before_cursor = core.command_state(view).unwrap().cursor();

        fail_next.store(true, Ordering::Release);
        assert!(matches!(
            core.handle(
                view,
                CoreEvent::SetViewportOrigin {
                    left: 40.0,
                    top: Some(1_000.0),
                },
            ),
            Err(CoreError::LayoutJob(LayoutJobError::Layout(
                LayoutError::Measurement(MeasurementError::Provider(message))
            ))) if message == "injected post-commit failure"
        ));

        assert_eq!(core.viewport_state(view).unwrap(), before_state);
        assert_eq!(core.layout(view).unwrap(), &before_layout);
        assert_eq!(
            core.views.get(&view).unwrap().viewport_anchor,
            before_anchor
        );
        assert_eq!(core.command_state(view).unwrap().cursor(), before_cursor);
        assert!(!cancellation.is_cancelled());
        assert_eq!(
            core.views
                .get(&view)
                .and_then(|view| view.active_layout_work.as_ref())
                .map(|work| work.job_id),
            Some(active_job)
        );
    }

    #[test]
    fn vertical_scroll_recovers_font_registration_without_replaying_the_request() {
        for fails_during_shape in [true, false] {
            let (provider, _, calls, generation) = ControlledFailureProvider::new_counted();
            let during_shape = Arc::clone(&provider.invalidate_during_shape);
            let after_shape = Arc::clone(&provider.metric_changes_after_shape);
            let source = (0..10_000)
                .map(|line| format!("line {line}: {}\n", "text ".repeat(20)))
                .collect::<String>();
            let mut core = Core::new(Document::new(&source));
            let view = core.add_view(provider, 300.0, 100.0);
            core.handle(view, CoreEvent::SetWrap(false)).unwrap();
            let before_calls = calls.load(Ordering::Acquire);
            let before_cursor = core.command_state(view).unwrap().cursor();
            let target_line = core
                .layout(view)
                .unwrap()
                .hard_line_at_y(100_000.0)
                .unwrap()
                .unwrap()
                .hard_line();
            if fails_during_shape {
                during_shape.store(true, Ordering::Release);
            } else {
                // Font notifications can arrive after a successful callback,
                // before the staged viewport is checked for publication.
                after_shape.store(1, Ordering::Release);
            }

            let outcome = core
                .handle(
                    view,
                    CoreEvent::SetViewportOrigin {
                        left: 25.0,
                        top: Some(100_000.0),
                    },
                )
                .unwrap();
            assert!(outcome.layout_changed);
            assert!(!outcome.document_changed);
            let viewport = core.viewport_state(view).unwrap();
            assert_eq!(viewport.left(), 25.0);
            assert_eq!(
                core.layout(view)
                    .unwrap()
                    .hard_line_at_y(f64::from(viewport.top()))
                    .unwrap()
                    .unwrap()
                    .hard_line(),
                target_line,
                "metric retry must preserve the requested text location"
            );
            let snapshot = core.layout(view).unwrap().snapshot().unwrap();
            assert_eq!(snapshot.metrics_generation, MetricsGeneration(2));
            assert_eq!(generation.load(Ordering::Acquire), 2);
            assert!(snapshot.rows.len() < 100, "retry must keep shaping local");
            assert!(calls.load(Ordering::Acquire) - before_calls <= 3);
            assert_eq!(core.command_state(view).unwrap().cursor(), before_cursor);
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            assert_eq!(core.document().revision(), Revision(0));
            assert!(!core.document.undo());
        }
    }

    #[test]
    fn vertical_scroll_metric_retry_is_bounded_and_keeps_failed_install_atomic() {
        let (provider, _, calls, generation) = ControlledFailureProvider::new_counted();
        let changes = Arc::clone(&provider.metric_changes_after_shape);
        let source = (0..10_000)
            .map(|line| format!("line {line}: {}\n", "text ".repeat(20)))
            .collect::<String>();
        let mut core = Core::new(Document::new(source));
        let view = core.add_view(provider, 300.0, 100.0);
        core.handle(view, CoreEvent::SetWrap(false)).unwrap();
        let before_layout = core.layout(view).unwrap().clone();
        let before_anchor = core.views.get(&view).unwrap().viewport_anchor;
        let before_cursor = core.command_state(view).unwrap().cursor();
        let before_calls = calls.load(Ordering::Acquire);
        changes.store(10, Ordering::Release);

        assert!(core
            .handle(
                view,
                CoreEvent::SetViewportOrigin {
                    left: 25.0,
                    top: Some(100_000.0),
                },
            )
            .is_err());
        assert_eq!(calls.load(Ordering::Acquire) - before_calls, 3);
        assert_eq!(generation.load(Ordering::Acquire), 4);
        assert_eq!(core.layout(view).unwrap(), &before_layout);
        assert_eq!(
            core.views.get(&view).unwrap().viewport_anchor,
            before_anchor
        );
        assert_eq!(core.command_state(view).unwrap().cursor(), before_cursor);
        assert_eq!(core.document().revision(), Revision(0));
        assert!(!core.document.undo());
    }

    #[test]
    fn vertical_scroll_metric_retry_preserves_wrapped_target_and_local_offset() {
        let (provider, _, _, generation) = ControlledFailureProvider::new_counted();
        let changes = Arc::clone(&provider.metric_changes_after_shape);
        let source = (0..10_000)
            .map(|line| format!("line {line}: {}\n", "wrapped text ".repeat(20)))
            .collect::<String>();
        let mut core = Core::new(Document::new(source));
        let view = core.add_view(provider, 300.0, 100.0);
        let before = core.layout(view).unwrap();
        assert!(before.wrap());
        assert!(
            before.hard_line_range_height(0..1).unwrap().height() > 32.0,
            "the exact wrapped prefix must differ substantially from estimates"
        );
        let target_line = 4_000;
        let requested_top = before
            .hard_line_prefix_height(target_line)
            .unwrap()
            .height() as f32
            + 5.0;
        let original_hit = before
            .hard_line_at_y(f64::from(requested_top))
            .unwrap()
            .unwrap();
        assert_eq!(original_hit.hard_line(), target_line);
        let original_offset = f64::from(requested_top) - original_hit.line_top();
        changes.store(1, Ordering::Release);

        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(requested_top),
            },
        )
        .unwrap();

        let after = core.layout(view).unwrap();
        let actual_hit = after
            .hard_line_at_y(f64::from(after.viewport_top()))
            .unwrap()
            .unwrap();
        assert_eq!(generation.load(Ordering::Acquire), 2);
        assert_eq!(actual_hit.hard_line(), target_line);
        assert!(
            (f64::from(after.viewport_top()) - actual_hit.line_top() - original_offset).abs()
                < 0.01,
            "retry must retain the offset within the originally requested hard line"
        );
        assert!(after.snapshot().unwrap().coverage.hard_lines().len() < 100);
    }

    #[test]
    fn vertical_scroll_metric_retry_keeps_a_deep_wrapped_offset_local() {
        let (provider, _, _, generation) = ControlledFailureProvider::new_counted();
        let changes = Arc::clone(&provider.metric_changes_after_shape);
        let source = format!(
            "{}\n{}",
            "wrapped word ".repeat(1_000),
            "short line\n".repeat(10_000)
        );
        let mut core = Core::new(Document::new(source));
        let view = core.add_view(provider, 300.0, 100.0);
        let before = core.layout(view).unwrap();
        let wrapped_height = before.hard_line_range_height(0..1).unwrap().height();
        assert!(wrapped_height > 1_000.0);
        let requested_top = (wrapped_height * 0.75).floor() as f32 + 5.0;
        assert_eq!(
            before
                .hard_line_at_y(f64::from(requested_top))
                .unwrap()
                .unwrap()
                .hard_line(),
            0
        );
        // Move the installed viewport away first: scrolling inside its exact
        // coverage now correctly bypasses shaping altogether. Evict disposable
        // geometry and shapes while retaining this paragraph's exact height.
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(100_000.0),
            },
        )
        .unwrap();
        core.views
            .get_mut(&view)
            .unwrap()
            .layout
            .set_regional_cache_limits(crate::layout::RegionalLayoutCacheLimits {
                max_hard_lines: 0,
                ..Default::default()
            });
        core.views.get_mut(&view).unwrap().engine.clear_caches();
        changes.store(1, Ordering::Release);

        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(requested_top),
            },
        )
        .unwrap();

        let after = core.layout(view).unwrap();
        let actual_hit = after
            .hard_line_at_y(f64::from(after.viewport_top()))
            .unwrap()
            .unwrap();
        assert_eq!(generation.load(Ordering::Acquire), 2);
        assert_eq!(actual_hit.hard_line(), 0);
        assert!((after.viewport_top() - requested_top).abs() < 0.01);
        let coverage = after.snapshot().unwrap().coverage.hard_lines();
        assert!(
            coverage.len() < 100,
            "a deep offset in one wrapped line must not expand into unrelated hard lines: {coverage:?}"
        );
    }

    #[test]
    fn vertical_scroll_metric_retry_resumes_a_giant_wrapped_line_locally() {
        let (provider, _, calls, generation) = ControlledFailureProvider::new_counted();
        let changes = Arc::clone(&provider.metric_changes_after_shape);
        let source = "wrapped word ".repeat(30_000);
        let mut core = Core::new(Document::new(&source));
        let view = core.add_view(provider, 400.0, 100.0);
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(f32::MAX),
            },
        )
        .unwrap();
        let top = core
            .layout(view)
            .unwrap()
            .hard_line_range_height(0..1)
            .unwrap()
            .height() as f32
            * 0.75;
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(0.0),
            },
        )
        .unwrap();
        core.views
            .get_mut(&view)
            .unwrap()
            .layout
            .set_regional_cache_limits(crate::layout::RegionalLayoutCacheLimits {
                max_hard_lines: 0,
                ..Default::default()
            });
        core.views.get_mut(&view).unwrap().engine.clear_caches();
        let before_calls = calls.load(Ordering::Acquire);
        changes.store(1, Ordering::Release);

        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(top),
            },
        )
        .unwrap();

        let layout = core.layout(view).unwrap();
        let snapshot = layout.snapshot().unwrap();
        let coverage = snapshot.coverage.vertical_range().unwrap();
        assert_eq!(generation.load(Ordering::Acquire), 2);
        assert!((layout.viewport_top() - top).abs() < 0.05);
        assert!(coverage.start <= top && top + layout.height() <= coverage.end);
        assert!(snapshot.rows.len() < 100);
        assert!(snapshot.rows[0].text_range.start > MAX_LONG_LINE_LAYOUT_SLICE_BYTES);
        assert!(calls.load(Ordering::Acquire) - before_calls <= 12);
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }

    #[test]
    fn wrapped_vertical_motion_uses_each_views_exact_layout() {
        let mut core = Core::new(Document::new("one two three"));
        let narrow = core.add_view(MockTextMeasurementProvider::new(), 55.0, 100.0);
        let wide = core.add_view(MockTextMeasurementProvider::new(), 500.0, 100.0);
        let narrow_revision = core.layout(narrow).unwrap().snapshot().unwrap().revision;
        let wide_revision = core.layout(wide).unwrap().snapshot().unwrap().revision;

        core.handle(narrow, key('j')).unwrap();
        core.handle(wide, key('j')).unwrap();

        assert_eq!(core.command_state(narrow).unwrap().cursor(), 4);
        assert_eq!(core.command_state(wide).unwrap().cursor(), 0);
        assert_eq!(
            core.layout(narrow).unwrap().snapshot().unwrap().revision,
            narrow_revision,
            "caret motion must not manufacture a new layout revision"
        );
        assert_eq!(
            core.layout(wide).unwrap().snapshot().unwrap().revision,
            wide_revision
        );
        assert_eq!(
            core.layout(narrow)
                .unwrap()
                .snapshot()
                .unwrap()
                .document_revision,
            core.document().revision()
        );
    }

    #[test]
    fn nowrap_j_uses_hard_lines_even_in_a_narrow_view() {
        let mut core = Core::new(Document::new("one two three\nsecond"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 55.0, 100.0);
        core.handle(view, CoreEvent::SetWrap(false)).unwrap();

        core.handle(view, key('j')).unwrap();

        assert_eq!(core.command_state(view).unwrap().cursor(), 14);
        assert_eq!(core.layout(view).unwrap().snapshot().unwrap().rows.len(), 2);
    }

    #[test]
    fn visual_vertical_motion_retains_desired_x() {
        let mut core = Core::new(Document::new("iiii\nWWWW"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 500.0, 100.0);
        let revision = core.layout(view).unwrap().snapshot().unwrap().revision;
        for _ in 0..3 {
            core.handle(view, key('l')).unwrap();
        }

        core.handle(view, key('j')).unwrap();
        let desired_x = core
            .command_state(view)
            .unwrap()
            .desired_x()
            .expect("vertical motion establishes desired x");
        assert_eq!(core.command_state(view).unwrap().cursor(), 6);
        core.handle(view, key('k')).unwrap();

        assert_eq!(core.command_state(view).unwrap().cursor(), 3);
        assert_eq!(
            core.command_state(view).unwrap().desired_x(),
            Some(desired_x)
        );
        assert_eq!(
            core.layout(view).unwrap().snapshot().unwrap().revision,
            revision
        );
    }

    #[test]
    fn g_row_edges_preserve_the_layout_boundary_affinity() {
        let mut core = Core::new(Document::new("one two three"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 55.0, 100.0);
        core.handle(view, key('g')).unwrap();
        core.handle(view, key('j')).unwrap();
        core.handle(view, key('g')).unwrap();
        core.handle(view, key('$')).unwrap();

        let state = core.command_state(view).unwrap();
        assert_eq!(
            state.visual_position(),
            Some(crate::command::layout_motion::VisualPosition {
                text_offset: 8,
                affinity: BoundaryAffinity::Upstream,
            })
        );
        assert_eq!(
            state.cursor(),
            7,
            "legacy cursor addresses the associated grapheme"
        );
        assert_eq!(state.boundary_affinity(), BoundaryAffinity::Upstream);
    }

    #[test]
    fn page_and_z_commands_persist_scroll_without_relayout() {
        let contents = (0..10)
            .map(|index| index.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let mut core = Core::new(Document::new(contents));
        let view = core.add_view(MockTextMeasurementProvider::new(), 500.0, 78.4);
        let revision = core.layout(view).unwrap().snapshot().unwrap().revision;

        let page = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::PageDown)))
            .unwrap();
        assert!(page.layout_changed);
        assert!(core.layout(view).unwrap().viewport_top() > 0.0);
        let page_top = core.layout(view).unwrap().viewport_top();

        core.handle(view, key('z')).unwrap();
        core.handle(view, key('z')).unwrap();
        assert_ne!(core.layout(view).unwrap().viewport_top(), page_top);
        assert_eq!(
            core.layout(view).unwrap().snapshot().unwrap().revision,
            revision
        );
    }

    #[test]
    fn insert_page_motion_splits_the_undo_group() {
        let contents = (0..10)
            .map(|index| index.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let mut core = Core::new(Document::new(contents.clone()));
        let view = core.add_view(MockTextMeasurementProvider::new(), 500.0, 78.4);

        core.handle(view, key('i')).unwrap();
        core.handle(view, text("X")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::PageDown)))
            .unwrap();
        core.handle(view, text("Y")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        core.handle(view, key('u')).unwrap();
        assert!(core.document().owned_text().starts_with("X0"));
        assert!(!core.document().owned_text().contains('Y'));
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), contents);
    }

    #[test]
    fn inactive_view_is_rematerialized_when_another_view_commits() {
        let mut core = Core::new(Document::new("one two three"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 55.0, 100.0);
        let reader = core.add_view(MockTextMeasurementProvider::new(), 55.0, 100.0);
        let old_revision = core.layout(reader).unwrap().snapshot().unwrap().revision;

        core.handle(writer, key('i')).unwrap();
        core.handle(writer, text("X")).unwrap();
        assert_eq!(
            core.layout(reader)
                .unwrap()
                .snapshot()
                .unwrap()
                .document_revision,
            core.document().revision()
        );

        let outcome = core.handle(reader, key('j')).unwrap();
        assert!(outcome.layout_changed);
        assert_ne!(
            core.layout(reader).unwrap().snapshot().unwrap().revision,
            old_revision
        );
        assert_eq!(
            core.layout(reader)
                .unwrap()
                .snapshot()
                .unwrap()
                .document_revision,
            core.document().revision()
        );
    }

    #[test]
    fn inactive_visual_endpoints_rebase_as_one_revision_bound_selection() {
        let mut core = Core::new(Document::new("abcd"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(reader, key('l')).unwrap();
        core.handle(reader, key('v')).unwrap();
        core.handle(reader, key('l')).unwrap();
        assert_eq!(core.command_state(reader).unwrap().visual_anchor(), Some(1));
        assert_eq!(core.command_state(reader).unwrap().cursor(), 2);

        core.handle(writer, key('i')).unwrap();
        core.handle(writer, text("X")).unwrap();
        core.handle(writer, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        let reader_state = core.command_state(reader).unwrap();
        assert_eq!(reader_state.visual_anchor(), Some(2));
        assert_eq!(reader_state.cursor(), 3);
        core.handle(reader, key('d')).unwrap();
        assert_eq!(core.document().owned_text(), "Xad");
    }

    #[test]
    fn discontiguous_ex_edits_preserve_an_inactive_cursor_between_splices() {
        let mut core = Core::new(Document::new("a\nmiddle\na"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(reader, key('j')).unwrap();
        assert_eq!(core.command_state(reader).unwrap().cursor(), 2);

        for character in ":%s/a/A/g".chars() {
            core.handle(writer, key(character)).unwrap();
        }
        let outcome = core
            .handle(writer, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();

        assert!(outcome.document_changed);
        assert_eq!(core.document().owned_text(), "A\nmiddle\nA");
        assert_eq!(
            core.command_state(reader).unwrap().cursor(),
            2,
            "the exact transaction map must not collapse untouched middle text"
        );
    }

    #[test]
    fn discontiguous_visual_block_edits_preserve_inactive_positions_between_rows() {
        let mut core = Core::new(Document::new("a\nmiddle\nb"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(reader, key('j')).unwrap();
        for _ in 0..3 {
            core.handle(reader, key('l')).unwrap();
        }
        assert_eq!(core.command_state(reader).unwrap().cursor(), 5);

        core.handle(writer, CoreEvent::Input(InputEvent::Key(Key::Ctrl('v'))))
            .unwrap();
        core.handle(writer, key('j')).unwrap();
        core.handle(writer, key('j')).unwrap();
        let outcome = core.handle(writer, key('d')).unwrap();

        assert!(outcome.document_changed);
        assert_eq!(core.document().owned_text(), "\niddle\n");
        assert_eq!(
            core.command_state(reader).unwrap().cursor(),
            3,
            "the untouched middle grapheme follows both preceding block splices"
        );
    }

    #[test]
    fn compound_macro_composes_all_exact_maps_for_other_views() {
        let mut core = Core::new(Document::new("a\nmiddle\na"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(reader, key('j')).unwrap();
        for _ in 0..3 {
            core.handle(reader, key('l')).unwrap();
        }
        assert_eq!(core.command_state(reader).unwrap().cursor(), 5);

        // Record `rAGrA`, then undo the changes made while recording. Macro
        // replay performs two separate model commits inside one input event.
        for character in ['q', 'a', 'r', 'A', 'G', 'r', 'A', 'q'] {
            core.handle(writer, key(character)).unwrap();
        }
        core.handle(writer, key('u')).unwrap();
        core.handle(writer, key('u')).unwrap();
        core.handle(writer, key('g')).unwrap();
        core.handle(writer, key('g')).unwrap();
        assert_eq!(core.document().owned_text(), "a\nmiddle\na");

        core.handle(writer, key('@')).unwrap();
        let replayed = core.handle(writer, key('a')).unwrap();

        assert!(replayed.document_changed);
        assert_eq!(core.document().owned_text(), "A\nmiddle\nA");
        assert_eq!(
            core.command_state(reader).unwrap().cursor(),
            5,
            "both discontiguous macro commits remain separate map steps"
        );
    }

    #[test]
    fn macro_replay_uses_the_views_exact_wrapped_layout() {
        let mut core = Core::new(Document::new("one two three four five six"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 48.0, 100.0);

        // Record `gj`, whose execution while recording already proves the
        // view has more than one visual row, then return to hard-line start.
        for character in ['q', 'a', 'g', 'j', 'q', 'g', 'g', '0'] {
            core.handle(view, key(character)).unwrap();
        }
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);

        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        assert_eq!(
            replay.command.as_ref().unwrap().status,
            CommandStatus::Complete
        );
        assert!(core.command_state(view).unwrap().cursor() > 0);
        assert!(replay.layout_changed);
    }

    #[test]
    fn macro_edit_then_partial_layout_demand_retries_and_is_one_undo_unit() {
        let contents = (0..500)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut core = Core::new(Document::new(contents.clone()));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 32.0);

        core.handle(view, key('q')).unwrap();
        core.handle(view, key('a')).unwrap();
        core.handle(view, key('x')).unwrap();
        for character in ['2', '0', '0', 'g'] {
            core.handle(view, key(character)).unwrap();
        }
        let partial = core.handle(view, key('j')).unwrap();
        let demand = match partial.command.unwrap().status {
            CommandStatus::NeedsMoreLayout(LayoutMotionError::OutsideMaterializedCoverage(
                demand,
            )) => demand,
            status => panic!("unexpected partial-edge status: {status:?}"),
        };
        let request = core
            .prepare_view_layout_demand(
                view,
                LayoutJobPriority::NewlyExposedRows,
                &demand,
                LayoutCancellationToken::new(),
            )
            .unwrap();
        let mut worker = LayoutEngine::new(MockTextMeasurementProvider::new());
        let candidate =
            compute_layout_job(&mut worker, &request, LayoutExecutionContext::WorkerPool).unwrap();
        core.install_view_layout_job(view, candidate).unwrap();
        assert_eq!(
            core.handle(view, key('j')).unwrap().command.unwrap().status,
            CommandStatus::Complete
        );
        core.handle(view, key('q')).unwrap();
        core.handle(view, key('u')).unwrap();
        core.handle(view, key('g')).unwrap();
        core.handle(view, key('g')).unwrap();
        assert_eq!(core.document().owned_text(), contents);

        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        assert_eq!(
            replay.command.as_ref().unwrap().status,
            CommandStatus::Complete
        );
        assert!(replay.document_changed);
        assert!(core.command_state(view).unwrap().cursor() > 0);
        assert!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .coverage
                .hard_lines()
                .end
                >= 201,
            "the replay installed the exact partial-layout extension before retrying"
        );
        assert_ne!(core.document().owned_text(), contents);
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), contents);
    }

    #[test]
    fn macro_failure_retains_its_prefix_as_one_undo_unit() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in ['q', 'a', 'x', 'Q', 'q'] {
            core.handle(view, key(character)).unwrap();
        }
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");

        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        assert!(matches!(
            replay.command.unwrap().status,
            CommandStatus::Unsupported(_)
        ));
        assert_eq!(core.document().owned_text(), "bc");
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");
        let oldest = core.handle(view, key('u')).unwrap();
        assert!(matches!(
            oldest.command.unwrap().status,
            CommandStatus::Error(_)
        ));
    }

    #[test]
    fn input_panic_restores_model_shared_views_and_composition() {
        for stage in [
            InputPanicStage::BeforeDispatch,
            InputPanicStage::AfterDispatch,
            InputPanicStage::AfterNestedCommand,
        ] {
            let mut core = Core::new(Document::new("abc"));
            let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
            let observer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
            core.handle(writer, key('m')).unwrap();
            core.handle(writer, key('a')).unwrap();
            core.handle(writer, key('i')).unwrap();
            core.handle(observer, begin_composition(&core, 1..2))
                .unwrap();
            core.handle(
                observer,
                CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("é", 2..2))),
            )
            .unwrap();
            let commands = core
                .views
                .iter()
                .map(|(id, view)| (*id, format!("{:?}", view.commands)))
                .collect::<BTreeMap<_, _>>();
            let composition = core.views[&observer].composition.clone();
            let shared = format!("{:?}", core.buffer_commands);
            let revision = core.document.revision();
            let history = core.document.history_status();
            let group_depth = core.document.edit_group_depth();
            core.input_panic = Some((InputEvent::Text("X".into()), stage));

            assert!(matches!(
                core.handle(writer, text("X")),
                Err(CoreError::InputPanic)
            ));
            assert_eq!(core.document.source_bytes(), b"abc");
            assert_eq!(core.document.revision(), revision);
            assert_eq!(core.document.history_status(), history);
            assert_eq!(core.document.edit_group_depth(), group_depth);
            assert!(!core.document.has_command_checkpoint());
            assert_eq!(format!("{:?}", core.buffer_commands), shared);
            assert_eq!(core.views[&observer].composition, composition);
            for (id, expected) in commands {
                assert_eq!(format!("{:?}", core.views[&id].commands), expected);
                core.views[&id]
                    .commands
                    .capture_position_anchors(&core.document)
                    .unwrap();
                assert!(core.views[&id].layout.snapshot().is_none());
            }

            // The same Insert session can accept a new edit, and its undo is
            // still one complete unit rather than an abandoned nested group.
            core.handle(writer, text("Y")).unwrap();
            if stage != InputPanicStage::BeforeDispatch {
                assert!(
                    core.document.revision().0 > revision.0 + 1,
                    "an interrupted publication's revision cannot identify new source"
                );
            }
            core.handle(writer, CoreEvent::Input(InputEvent::Key(Key::Escape)))
                .unwrap();
            assert_eq!(core.document.owned_text(), "Yabc");
            core.handle(writer, key('u')).unwrap();
            assert_eq!(core.document.source_bytes(), b"abc");
            assert_eq!(core.document.edit_group_depth(), 0);
            assert!(!core.document.has_command_checkpoint());
        }
    }

    #[test]
    fn global_work_budget_keeps_completed_target_and_one_undo_unit() {
        let mut core = Core::new(Document::new("alpha\nalpha\nalpha"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        core.global_replay_time_limit = std::time::Duration::ZERO;
        for character in ":g/alpha/normal! x".chars() {
            core.handle(view, key(character)).unwrap();
        }
        let result = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        let status = result.command.unwrap().status;
        assert!(
            matches!(&status, CommandStatus::Unsupported(message)
            if message.contains("work limit") && message.contains("1 completed targets")),
            "{status:?}"
        );
        assert_eq!(core.document.owned_text(), "lpha\nalpha\nalpha");
        assert_eq!(core.document.edit_group_depth(), 0);
        assert!(core.replay_undo_floor.is_none());
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document.source_bytes(), b"alpha\nalpha\nalpha");
        core.handle(view, key('x')).unwrap();
        assert_eq!(core.document.owned_text(), "lpha\nalpha\nalpha");
    }

    #[test]
    fn input_panic_during_macro_retains_completed_prefix_and_finishes_undo_group() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in ['q', 'a', 'x', '~', 'q', 'u', 'u'] {
            core.handle(view, key(character)).unwrap();
        }
        assert_eq!(core.document.owned_text(), "abc");
        let observer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        assert!(core
            .views
            .get_mut(&observer)
            .unwrap()
            .commands
            .set_cursor(&core.document, 2));
        core.input_panic = Some((
            InputEvent::Key(Key::Char('~')),
            InputPanicStage::AfterNestedCommand,
        ));

        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        let status = replay.command.unwrap().status;
        assert!(
            matches!(&status, CommandStatus::Unsupported(message)
            if message.contains("successful prefix") && message.contains("InputPanic")),
            "{status:?}"
        );
        assert_eq!(core.document.owned_text(), "bc");
        assert_eq!(core.views[&observer].commands.cursor(), 1);
        assert_eq!(core.document.edit_group_depth(), 0);
        assert!(!core.document.has_command_checkpoint());
        assert!(core.replay_undo_floor.is_none());
        assert!(core.queued_replay.is_none());
        core.views[&observer]
            .commands
            .capture_position_anchors(&core.document)
            .unwrap();
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document.source_bytes(), b"abc");
        core.handle(view, key('x')).unwrap();
        assert_eq!(core.document.owned_text(), "bc");
    }

    #[test]
    fn macro_normal_history_navigation_splits_replay_into_deterministic_branches() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        for event in [
            key('q'),
            key('a'),
            key('x'),
            key('u'),
            CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))),
            key('x'),
            key('q'),
        ] {
            core.handle(view, event).unwrap();
        }
        assert_eq!(core.document().owned_text(), "c");
        core.handle(view, key('u')).unwrap();
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");
        let observer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        {
            let document = &core.document;
            assert!(core
                .views
                .get_mut(&observer)
                .unwrap()
                .commands
                .set_cursor(document, 2));
        }
        let replay_source_revision = core.document().revision();

        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        assert_eq!(
            replay.command.as_ref().unwrap().status,
            CommandStatus::Complete
        );
        let replay_map = replay
            .position_map
            .expect("replay publishes its composed map");
        assert_eq!(replay_map.source_revision(), replay_source_revision);
        assert_eq!(replay_map.target_revision(), core.document().revision());
        assert_eq!(core.document().owned_text(), "c");
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
        assert_eq!(core.command_state(observer).unwrap().cursor(), 0);

        // The edit following replayed redo owns a fresh node, and the edit
        // before replayed undo remains its deterministic parent branch.
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "bc");
        assert_eq!(core.command_state(observer).unwrap().cursor(), 1);
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");
        assert_eq!(core.command_state(observer).unwrap().cursor(), 2);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().owned_text(), "bc");
        assert_eq!(core.command_state(observer).unwrap().cursor(), 1);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().owned_text(), "c");
        assert_eq!(core.command_state(observer).unwrap().cursor(), 0);
    }

    #[test]
    fn macro_ex_undo_and_redo_publish_restorations_before_later_edits() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        for character in "qax:undo".chars() {
            core.handle(view, key(character)).unwrap();
        }
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        for character in ":redo".chars() {
            core.handle(view, key(character)).unwrap();
        }
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        core.handle(view, key('x')).unwrap();
        core.handle(view, key('q')).unwrap();
        assert_eq!(core.document().owned_text(), "c");
        core.handle(view, key('u')).unwrap();
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");

        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        assert_eq!(replay.command.unwrap().status, CommandStatus::Complete);
        assert_eq!(core.document().owned_text(), "c");
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "bc");
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");
    }

    #[test]
    fn ex_normal_history_navigation_rebases_later_targets_and_redo_branch() {
        let mut core = Core::new(Document::new("abc\ndef"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        for character in ":%normal xu".chars() {
            core.handle(view, key(character)).unwrap();
        }
        let replay = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        assert_eq!(replay.command.unwrap().status, CommandStatus::Complete);
        assert_eq!(core.document().owned_text(), "abc\ndef");
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);

        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(
            core.document().owned_text(),
            "abc\nef",
            "the preferred redo branch proves the rebased second target ran"
        );
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc\ndef");
    }

    #[test]
    fn replay_retains_informational_request_and_continues_to_later_edit() {
        use crate::command::ex_execute::ExInfoRequest;

        for (name, expected) in [
            ("marks", "marks"),
            ("registers", "registers"),
            ("jumps", "jumps"),
            ("set", "options"),
            ("s/a/a/p", "print"),
        ] {
            let mut core = Core::new(Document::new("abc"));
            let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
            for character in ['q', 'a', ':'] {
                core.handle(view, key(character)).unwrap();
            }
            for character in name.chars() {
                core.handle(view, key(character)).unwrap();
            }
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
                .unwrap();
            core.handle(view, key('x')).unwrap();
            core.handle(view, key('q')).unwrap();
            core.handle(view, key('u')).unwrap();
            assert_eq!(core.document().owned_text(), "abc", "recording {name}");

            core.handle(view, key('@')).unwrap();
            let replay = core.handle(view, key('a')).unwrap();
            let command = replay.command.unwrap();
            assert_eq!(command.status, CommandStatus::Complete, "replaying {name}");
            let outcome = command.ex_outcome.expect("informational Ex outcome");
            if expected != "options" {
                assert_eq!(outcome.frontend_requests.len(), 1, "replaying {name}");
            }
            // :set also lists changed compatibility/script options.
            assert!(outcome
                .frontend_requests
                .iter()
                .all(|request| matches!(request, ExFrontendRequest::Info(_))));
            let matches_expected = outcome.frontend_requests.iter().any(|request| {
                matches!(
                    (expected, request),
                    ("marks", ExFrontendRequest::Info(ExInfoRequest::Marks(_)))
                        | (
                            "registers",
                            ExFrontendRequest::Info(ExInfoRequest::Registers(_))
                        )
                        | ("jumps", ExFrontendRequest::Info(ExInfoRequest::Jumps))
                        | (
                            "options",
                            ExFrontendRequest::Info(ExInfoRequest::Options(_))
                        )
                        | (
                            "print",
                            ExFrontendRequest::Info(ExInfoRequest::PrintLines { .. })
                        )
                )
            });
            assert!(matches_expected, "replaying {name}");
            assert_eq!(core.document().owned_text(), "bc", "later edit after {name}");
            core.handle(view, key('u')).unwrap();
            assert_eq!(core.document().owned_text(), "abc", "undo after {name}");
        }
    }

    #[test]
    fn replay_still_stops_at_file_host_barrier_before_later_edit() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in "qa:quit".chars() {
            core.handle(view, key(character)).unwrap();
        }
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        core.handle(view, key('x')).unwrap();
        core.handle(view, key('q')).unwrap();
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");

        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        let command = replay.command.unwrap();
        assert!(matches!(
            command.status,
            CommandStatus::Unsupported(ref message) if message.contains("host action")
        ));
        assert!(command.ex_outcome.is_some_and(|outcome| {
            matches!(
                outcome.frontend_requests.as_slice(),
                [ExFrontendRequest::File(ExFileRequest::Quit { .. })]
            )
        }));
        assert_eq!(core.document().owned_text(), "abc");
    }

    #[test]
    fn recursive_macro_is_stopped_by_the_shared_coordinator_depth_limit() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in ['q', 'a', '@', 'a', 'q'] {
            core.handle(view, key(character)).unwrap();
        }

        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        assert!(matches!(
            replay.command.unwrap().status,
            CommandStatus::Error(ref message) if message.contains("recursion limit")
        ));
        assert_eq!(core.document().owned_text(), "abc");
    }

    #[test]
    fn coordinator_macro_count_obeys_the_shared_event_budget() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in ['q', 'a', 'h', 'q'] {
            core.handle(view, key(character)).unwrap();
        }
        for character in "100001@a".chars() {
            let outcome = core.handle(view, key(character)).unwrap();
            if character == 'a' {
                assert!(matches!(
                    outcome.command.unwrap().status,
                    CommandStatus::CountError(CountError::ReplayEventBudgetExceeded {
                        limit: MACRO_REPLAY_EVENT_LIMIT,
                        ..
                    })
                ));
            }
        }
        assert_eq!(core.document().owned_text(), "abc");
    }

    #[test]
    fn nested_macros_share_one_coordinator_event_budget() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        for character in ['q', 'b', 'h', 'h', 'h', 'q'] {
            core.handle(view, key(character)).unwrap();
        }
        for character in ['q', 'a', '@', 'b', '@', 'b', 'q'] {
            core.handle(view, key(character)).unwrap();
        }

        core.compound_replay_event_limit = 4;
        core.handle(view, key('@')).unwrap();
        let replay = core.handle(view, key('a')).unwrap();
        assert!(matches!(
            replay.command.unwrap().status,
            CommandStatus::CountError(CountError::ReplayEventBudgetExceeded { limit: 4, .. })
        ));
        assert_eq!(core.document().owned_text(), "abc");

        // The budget failure unwinds every replay frame and its undo scope.
        assert_eq!(
            core.handle(view, key('l')).unwrap().command.unwrap().status,
            CommandStatus::Complete
        );
    }

    #[test]
    fn ex_normal_stays_in_core_and_publishes_one_exact_multi_commit_map() {
        let mut core = Core::new(Document::new("one\ntwo\nthree"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        core.handle(reader, key('j')).unwrap();
        assert_eq!(core.command_state(reader).unwrap().cursor(), 4);

        for character in ":%normal! A!".chars() {
            core.handle(writer, key(character)).unwrap();
        }
        let outcome = core
            .handle(writer, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();

        assert_eq!(core.document().owned_text(), "one!\ntwo!\nthree!");
        assert!(outcome.document_changed);
        let map = outcome.position_map.as_ref().expect("one exact outer map");
        assert_eq!(map.source_revision(), Revision(0));
        assert_eq!(map.target_revision(), core.document().revision());
        assert_eq!(core.command_state(reader).unwrap().cursor(), 5);
        assert!(outcome
            .command
            .as_ref()
            .unwrap()
            .ex_outcome
            .as_ref()
            .unwrap()
            .frontend_requests
            .is_empty());

        core.handle(writer, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "one\ntwo\nthree");
    }

    #[test]
    fn ex_normal_replay_uses_wrapped_layout_for_each_stable_target() {
        let first = "one two three four";
        let second = "five six seven eight";
        let mut core = Core::new(Document::new(format!("{first}\n{second}")));
        let view = core.add_view(MockTextMeasurementProvider::new(), 48.0, 100.0);

        for character in ":%normal! gj".chars() {
            core.handle(view, key(character)).unwrap();
        }
        let replay = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        assert_eq!(
            replay.command.as_ref().unwrap().status,
            CommandStatus::Complete
        );
        assert!(core.command_state(view).unwrap().cursor() > first.len() + 1);
        assert!(replay.layout_changed);
        assert!(replay
            .command
            .as_ref()
            .unwrap()
            .ex_outcome
            .as_ref()
            .unwrap()
            .frontend_requests
            .is_empty());
    }

    #[test]
    fn invoking_view_mark_follows_its_own_insert() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(view, key('l')).unwrap();
        core.handle(view, key('m')).unwrap();
        core.handle(view, key('a')).unwrap();
        core.handle(view, key('0')).unwrap();
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("X")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        core.handle(view, key('`')).unwrap();
        core.handle(view, key('a')).unwrap();
        assert_eq!(core.document().owned_text(), "Xabc");
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            2,
            "mark a denotes the original b, not stale byte offset 1"
        );
    }

    #[test]
    fn invoking_view_mark_follows_exact_undo_and_redo_maps() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(view, key('l')).unwrap();
        core.handle(view, key('m')).unwrap();
        core.handle(view, key('a')).unwrap();
        core.handle(view, key('0')).unwrap();
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("X")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        core.handle(view, key('u')).unwrap();
        core.handle(view, key('`')).unwrap();
        core.handle(view, key('a')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");
        assert_eq!(core.command_state(view).unwrap().cursor(), 1);

        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        core.handle(view, key('`')).unwrap();
        core.handle(view, key('a')).unwrap();
        assert_eq!(core.document().owned_text(), "Xabc");
        assert_eq!(core.command_state(view).unwrap().cursor(), 2);
    }

    #[test]
    fn jump_lists_remain_view_local_while_views_share_the_buffer() {
        let mut core = Core::new(Document::new("one\ntwo\nthree"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(first, key('G')).unwrap();
        assert_eq!(core.command_state(first).unwrap().cursor(), 8);

        let absent = core
            .handle(second, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        assert!(matches!(
            absent.command.unwrap().status,
            CommandStatus::Error(ref message) if message.contains("jump list")
        ));
        assert_eq!(core.command_state(second).unwrap().cursor(), 0);

        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        assert_eq!(core.command_state(first).unwrap().cursor(), 0);
    }

    #[test]
    fn invoking_view_jump_history_rebases_and_ctrl_o_captures_the_live_position() {
        let mut core = Core::new(Document::new("abcd"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        for _ in 0..2 {
            core.handle(view, key('l')).unwrap();
        }
        core.handle(view, key('m')).unwrap();
        core.handle(view, key('a')).unwrap();
        core.handle(view, key('0')).unwrap();
        core.handle(view, key('`')).unwrap();
        core.handle(view, key('a')).unwrap();
        core.handle(view, key('0')).unwrap();
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("X")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            1,
            "the older jump still denotes the original first grapheme"
        );
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('i'))))
            .unwrap();
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            0,
            "the first CTRL-O saves the current live position for CTRL-I"
        );
    }

    #[test]
    fn invoking_view_remembered_visual_selection_follows_its_own_insert() {
        let mut core = Core::new(Document::new("abcd"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 100.0);

        core.handle(view, key('l')).unwrap();
        core.handle(view, key('v')).unwrap();
        core.handle(view, key('l')).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(view, key('0')).unwrap();
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("X")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        core.handle(view, key('g')).unwrap();
        core.handle(view, key('v')).unwrap();
        let state = core.command_state(view).unwrap();
        assert_eq!(state.mode(), Mode::VisualCharacter);
        assert_eq!(state.visual_anchor(), Some(2));
        assert_eq!(state.cursor(), 3);
    }

    #[test]
    fn ex_view_option_effects_update_layout_before_the_outcome_returns() {
        let mut core = Core::new(Document::new("one two three four"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 55.0, 100.0);
        assert!(core.layout(view).unwrap().wrap());
        assert!(core.layout(view).unwrap().snapshot().unwrap().rows.len() > 1);

        for character in ":set nowrap".chars() {
            core.handle(view, key(character)).unwrap();
        }
        let outcome = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();

        assert!(!core.layout(view).unwrap().wrap());
        assert_eq!(core.layout(view).unwrap().snapshot().unwrap().rows.len(), 1);
        assert!(outcome.layout_changed);
        assert_eq!(
            outcome
                .command
                .as_ref()
                .unwrap()
                .ex_outcome
                .as_ref()
                .unwrap()
                .option_effects
                .len(),
            1
        );
    }

    #[test]
    fn composition_update_and_cancel_only_change_the_temporary_overlay() {
        let mut core = Core::new(Document::new("hello"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let source = core.document().source_bytes();
        let revision = core.document().revision();

        let begin = begin_composition(&core, 1..4);
        let began = core.handle(view, begin).unwrap();
        assert!(matches!(
            &began.composition_changes[0].outcome,
            ViewCompositionOutcome::Began(overlay) if overlay.formatted_text() == "ho"
        ));
        let updated = core
            .handle(
                view,
                CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("é", 2..2))),
            )
            .unwrap();
        assert!(matches!(
            &updated.composition_changes[0].outcome,
            ViewCompositionOutcome::Updated(overlay)
                if overlay.formatted_text() == "héo"
                    && overlay.selected_range_in_overlay() == (3..3)
        ));
        assert_eq!(
            core.composition_overlay(view)
                .unwrap()
                .unwrap()
                .formatted_text(),
            "héo"
        );
        assert_eq!(core.document().owned_text(), "hello");
        assert_eq!(core.document().source_bytes(), source);
        assert_eq!(core.document().revision(), revision);

        let cancelled = core
            .handle(view, CoreEvent::Composition(CompositionEvent::Cancel))
            .unwrap();
        assert!(matches!(
            &cancelled.composition_changes[0].outcome,
            ViewCompositionOutcome::Cancelled {
                reason: CompositionCancelReason::Explicit,
                restoration,
            } if restoration.formatted_text() == "hello"
        ));
        assert!(core.composition_overlay(view).unwrap().is_none());
        assert_eq!(core.document().source_bytes(), source);
        assert_eq!(core.document().revision(), revision);
        assert!(!core.document.undo());
    }

    #[test]
    fn composition_layout_reflows_suffix_without_full_document_work() {
        let mut source = String::from("alpha beta gamma delta\n");
        source.push_str(&"unchanged line\n".repeat(100_000));
        source.push_str("tail");
        let mut core = Core::new(Document::new(&source));
        let view = core.add_view(MockTextMeasurementProvider::new(), 72.0, 48.0);
        let revision = core.document().revision();
        let original = core.document().source_bytes();

        core.handle(view, begin_composition(&core, 6..10)).unwrap();
        core.handle(
            view,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new(
                "an intentionally long marked phrase",
                35..35,
            ))),
        )
        .unwrap();

        let overlay = core.composition_overlay(view).unwrap().unwrap();
        let layout = core.presentation_layout(view).unwrap();
        let snapshot = layout.snapshot().unwrap();
        assert!(!snapshot.coverage.is_full_document());
        assert!(snapshot.coverage.hard_lines().end < 100);
        assert!(
            snapshot
                .rows
                .iter()
                .filter(|row| row.hard_line_index == 0)
                .count()
                > 1
        );
        assert!(snapshot.rows.iter().any(|row| {
            row.hard_line_index == 0 && row.text_range.end == overlay.marked_range().end + 12
        }));
        assert_eq!(core.document().revision(), revision);
        assert_eq!(core.document().source_bytes(), original);

        core.handle(view, CoreEvent::Composition(CompositionEvent::Cancel))
            .unwrap();
        assert!(core.composition_overlay(view).unwrap().is_none());
        assert_eq!(core.document().revision(), revision);
        assert_eq!(core.document().source_bytes(), original);
    }

    #[test]
    fn composition_in_long_plain_paragraphs_uses_bounded_slices() {
        let mut source = ("word ".repeat(30) + " ").repeat(2_000);
        let prefix = "intro ".repeat(40) + "\n\n";
        source.insert_str(0, &prefix);
        let document = Document::from_bytes(
            source.as_bytes().to_vec(),
            crate::document::Encoding::Utf8,
            crate::document::Format::PlainText,
        )
        .unwrap();
        let mut core = Core::new(document);
        let (provider, bytes, _, generation) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let view = core.add_view(provider, 240.0, 120.0);
        for at in [
            prefix.len() + (source.len() - prefix.len()) / 2,
            prefix.len(),
        ] {
            let expected_line = core
                .document()
                .projection()
                .presentation_line_at_offset(at)
                .unwrap();
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: core.document().revision(),
                    text_offset: at,
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: false,
                },
            )
            .unwrap();
            core.handle(view, begin_composition(&core, at..at)).unwrap();
            for value in ["é", "かな", "👩🏽‍💻"] {
                let before = bytes.load(Ordering::Acquire);
                core.handle(
                    view,
                    CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new(
                        value,
                        value.len()..value.len(),
                    ))),
                )
                .unwrap();
                let shaped = bytes.load(Ordering::Acquire) - before;
                assert!(
                    shaped < MAX_LONG_LINE_LAYOUT_SLICE_BYTES * 2,
                    "at={at} shaped={shaped}"
                );
                let layout = core.presentation_layout(view).unwrap();
                let snapshot = layout.snapshot().unwrap();
                assert!(snapshot.coverage.contains_text_offset(at + value.len()));
                assert!(snapshot
                    .rows
                    .iter()
                    .all(|row| row.hard_line_index == expected_line));
                snapshot
                    .logical_endpoint_geometry(at + value.len(), BoundaryAffinity::Downstream)
                    .unwrap();
                assert_eq!(core.document().source_bytes(), source.as_bytes());
            }
            generation.fetch_add(1, Ordering::AcqRel);
            core.handle(
                view,
                CoreEvent::Resize {
                    width: 180.0,
                    height: 100.0,
                },
            )
            .unwrap();
            assert_eq!(
                core.presentation_layout(view)
                    .unwrap()
                    .snapshot()
                    .unwrap()
                    .metrics_generation,
                MetricsGeneration(generation.load(Ordering::Acquire))
            );
            core.handle(view, CoreEvent::Composition(CompositionEvent::Cancel))
                .unwrap();
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            assert!(!core.document.undo());
        }
    }

    #[test]
    fn giant_word_composition_streams_geometry_and_invalidates_overlay_caches() {
        // Several long-line slices, and far more clusters than the sparse bound.
        let word_bytes = 4 * MAX_LONG_LINE_LAYOUT_SLICE_BYTES;
        let source = format!("{}**bold** tail\n\nfollowing", "a".repeat(word_bytes));
        let document = Document::from_bytes(
            source.as_bytes().to_vec(),
            crate::document::Encoding::Utf8,
            crate::document::Format::Markdown,
        )
        .unwrap();
        let mut core = Core::new(document);
        let (provider, _, _, generation) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let view = core.add_view(provider, 400.0, 160.0);
        let at = word_bytes + 1;
        core.handle(view, begin_composition(&core, at..at + 1))
            .unwrap();
        for value in ["é", "かな", "Z"] {
            core.handle(
                view,
                CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new(
                    value,
                    value.len()..value.len(),
                ))),
            )
            .unwrap();
            let snapshot = core.presentation_layout(view).unwrap().snapshot().unwrap();
            snapshot
                .logical_endpoint_geometry(at + value.len(), BoundaryAffinity::Downstream)
                .unwrap();
            assert!(
                snapshot
                    .rows
                    .iter()
                    .map(|row| row.clusters.len())
                    .sum::<usize>()
                    < 10_000,
                "the overflow word must retain sparse viewport/caret geometry"
            );
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            assert!(
                core.views[&view].engine.provider().maximum_request_bytes
                    < MAX_LONG_LINE_LAYOUT_SLICE_BYTES
            );
        }
        let old_layout = core
            .presentation_layout(view)
            .unwrap()
            .snapshot()
            .unwrap()
            .revision;
        generation.fetch_add(1, Ordering::AcqRel);
        core.handle(
            view,
            CoreEvent::Resize {
                width: 220.0,
                height: 120.0,
            },
        )
        .unwrap();
        let snapshot = core.presentation_layout(view).unwrap().snapshot().unwrap();
        assert_ne!(snapshot.revision, old_layout);
        assert_eq!(
            snapshot.metrics_generation,
            MetricsGeneration(generation.load(Ordering::Acquire))
        );
        snapshot
            .logical_endpoint_geometry(at + 1, BoundaryAffinity::Downstream)
            .unwrap();
        core.handle(view, CoreEvent::Composition(CompositionEvent::Cancel))
            .unwrap();
        assert!(core.composition_overlay(view).unwrap().is_none());
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        assert!(!core.document.undo());

        core.handle(view, begin_composition(&core, at..at + 1))
            .unwrap();
        core.handle(
            view,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("X", 1..1))),
        )
        .unwrap();
        core.handle(view, CoreEvent::Composition(CompositionEvent::Commit))
            .unwrap();
        assert!(core.composition_overlay(view).unwrap().is_none());
        assert_eq!(
            core.document()
                .projection()
                .text_tree()
                .slice(word_bytes..word_bytes + 9)
                .unwrap(),
            "bXld tail"
        );
        assert!(core.document.undo());
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }

    #[test]
    fn compositions_are_independent_per_view_until_a_source_commit() {
        let mut core = Core::new(Document::new("abc"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let first_begin = begin_composition(&core, 0..1);
        let second_begin = begin_composition(&core, 2..3);
        core.handle(first, first_begin).unwrap();
        core.handle(second, second_begin).unwrap();
        core.handle(
            first,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("A", 1..1))),
        )
        .unwrap();
        core.handle(
            second,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("C", 1..1))),
        )
        .unwrap();

        assert_eq!(
            core.composition_overlay(first)
                .unwrap()
                .unwrap()
                .formatted_text(),
            "Abc"
        );
        assert_eq!(
            core.composition_overlay(second)
                .unwrap()
                .unwrap()
                .formatted_text(),
            "abC"
        );
        core.handle(first, CoreEvent::Composition(CompositionEvent::Cancel))
            .unwrap();
        assert!(core.composition_overlay(first).unwrap().is_none());
        assert!(core.composition_overlay(second).unwrap().is_some());
        assert_eq!(core.document().owned_text(), "abc");
    }

    #[test]
    fn composition_commit_is_isolated_as_one_undo_step() {
        let mut core = Core::new(Document::new(""));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("a")).unwrap();

        let begin = begin_composition(&core, 1..1);
        core.handle(view, begin).unwrap();
        core.handle(
            view,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("é", 2..2))),
        )
        .unwrap();
        let committed = core
            .handle(view, CoreEvent::Composition(CompositionEvent::Commit))
            .unwrap();

        assert!(committed.document_changed);
        assert!(matches!(
            committed.composition_changes[0].outcome,
            ViewCompositionOutcome::Committed(_)
        ));
        assert_eq!(core.document().owned_text(), "aé");
        assert_eq!(core.command_state(view).unwrap().cursor(), 3);
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();

        core.handle(view, key('u')).unwrap();
        assert_eq!(
            core.document().owned_text(),
            "a",
            "composition is its own undo unit"
        );
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "");
    }

    #[test]
    fn composition_commit_uses_grapheme_closed_map_for_carets_and_other_views() {
        let regional_a = "\u{1f1e6}";
        let regional_b = "\u{1f1e7}";
        let mut core = Core::new(Document::new(format!("{regional_b}x")));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let observer = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);

        core.handle(observer, key('l')).unwrap();
        assert_eq!(
            core.command_state(observer).unwrap().cursor(),
            regional_b.len()
        );
        core.handle(writer, key('i')).unwrap();
        let begin = begin_composition(&core, 0..0);
        core.handle(writer, begin).unwrap();
        core.handle(
            writer,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new(
                regional_a,
                regional_a.len()..regional_a.len(),
            ))),
        )
        .unwrap();

        let joined_flag_end = regional_a.len() + regional_b.len();
        let overlay = core.composition_overlay(writer).unwrap().unwrap();
        assert_eq!(
            overlay.selected_range_in_overlay(),
            regional_a.len()..regional_a.len()
        );
        assert_eq!(overlay.presentation_caret_offset(), joined_flag_end);

        let committed = core
            .handle(writer, CoreEvent::Composition(CompositionEvent::Commit))
            .unwrap();
        assert!(committed.document_changed);
        assert_eq!(core.document().owned_text(), format!("{regional_a}{regional_b}x"));
        assert_eq!(
            core.command_state(writer).unwrap().cursor(),
            joined_flag_end
        );
        assert_eq!(
            core.command_state(observer).unwrap().cursor(),
            joined_flag_end,
            "the observer remains attached to x across the right-side grapheme join"
        );
        assert!(core.document().history_status().can_undo);
    }

    #[test]
    fn unrepresentable_latin1_commit_is_atomic_and_keeps_the_overlay_active() {
        let document =
            Document::from_bytes(vec![0xe9], Encoding::Latin1, Format::PlainText).unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("a")).unwrap();
        let source = core.document().source_bytes();
        let revision = core.document().revision();
        let begin = begin_composition(&core, 1..3);
        core.handle(view, begin).unwrap();
        core.handle(
            view,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("😀", 4..4))),
        )
        .unwrap();

        let error = core
            .handle(view, CoreEvent::Composition(CompositionEvent::Commit))
            .unwrap_err();

        assert!(matches!(
            error,
            CoreError::Composition(CompositionError::Document(
                DocumentError::UnrepresentableCharacter {
                    encoding: Encoding::Latin1,
                    character: '😀',
                }
            ))
        ));
        assert_eq!(core.document().owned_text(), "aé");
        assert_eq!(core.document().source_bytes(), source);
        assert_eq!(core.document().revision(), revision);
        assert_eq!(
            core.composition_overlay(view)
                .unwrap()
                .unwrap()
                .formatted_text(),
            "a😀"
        );

        core.handle(view, CoreEvent::Composition(CompositionEvent::Cancel))
            .unwrap();
        core.handle(view, text("b")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "aé");
        core.handle(view, key('u')).unwrap();
        assert_eq!(
            core.document().owned_text(),
            "é",
            "failed commit did not leak or merge an Insert undo group"
        );
    }

    #[test]
    fn edit_in_another_view_invalidates_composition_instead_of_rebasing_it() {
        let mut core = Core::new(Document::new("abc"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let composing = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let base_revision = core.document().revision();
        let begin = begin_composition(&core, 1..2);
        core.handle(composing, begin).unwrap();
        core.handle(
            composing,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("B", 1..1))),
        )
        .unwrap();

        core.handle(writer, key('i')).unwrap();
        let edit = core.handle(writer, text("X")).unwrap();

        assert_eq!(core.document().owned_text(), "Xabc");
        assert!(matches!(
            &edit.composition_changes[..],
            [ViewCompositionChange {
                view,
                outcome: ViewCompositionOutcome::Invalidated {
                    reason: CompositionCancelReason::ExternalDocumentChange,
                    base_revision: old,
                    current_revision,
                },
            }] if *view == composing
                && *old == base_revision
                && *current_revision == core.document().revision()
        ));
        assert!(core.composition_overlay(composing).unwrap().is_none());
        assert_eq!(
            core.command_state(composing).unwrap().position_revision(),
            Some(core.document().revision())
        );
    }

    #[test]
    fn undo_and_redo_cancel_marked_text_then_navigate_history_in_the_same_turn() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        core.handle(view, key('x')).unwrap();
        assert_eq!(core.document().owned_text(), "bc");

        let begin = begin_composition(&core, 0..0);
        core.handle(view, begin).unwrap();
        core.handle(
            view,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("z", 1..1))),
        )
        .unwrap();
        let cancel = core.handle(view, key('u')).unwrap();
        assert!(cancel.document_changed);
        assert!(cancel
            .command
            .as_ref()
            .is_some_and(|command| command.history_navigation));
        assert!(matches!(
            &cancel.composition_changes[..],
            [ViewCompositionChange {
                view: changed_view,
                outcome: ViewCompositionOutcome::Cancelled {
                    reason: CompositionCancelReason::Undo,
                    ..
                },
            }] if *changed_view == view
        ));
        assert_eq!(core.document().owned_text(), "abc");
        let begin = begin_composition(&core, 0..0);
        core.handle(view, begin).unwrap();
        let cancel = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert!(cancel.document_changed);
        assert!(cancel
            .command
            .as_ref()
            .is_some_and(|command| command.history_navigation));
        assert!(matches!(
            &cancel.composition_changes[..],
            [ViewCompositionChange {
                view: changed_view,
                outcome: ViewCompositionOutcome::Cancelled {
                    reason: CompositionCancelReason::Redo,
                    ..
                },
            }] if *changed_view == view
        ));
        assert_eq!(core.document().owned_text(), "bc");
    }

    #[test]
    fn history_restores_invoking_cursor_and_marks_but_not_registers() {
        let mut core = Core::new(Document::new("aa\nbb\ncc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);

        core.handle(view, key('j')).unwrap();
        core.handle(view, key('l')).unwrap();
        assert_eq!(core.command_state(view).unwrap().cursor(), 4);
        core.handle(view, key('m')).unwrap();
        core.handle(view, key('a')).unwrap();
        core.handle(view, key('x')).unwrap();
        assert_eq!(core.document().owned_text(), "aa\nb\ncc");

        let changed = core.document().history_status().current;
        let details = core.document().history_node_details(changed.node).unwrap();
        let restoration = details.restoration.unwrap();
        assert_eq!(restoration.before().cursor().offset(), 4);
        assert_eq!(restoration.before().marks()[&'a'].offset(), 4);
        assert_eq!(restoration.after().cursor().offset(), 3);
        assert_eq!(restoration.after().marks()[&'a'].offset(), 4);

        // Replace both the live mark and unnamed register after the edit.
        core.handle(view, key('j')).unwrap();
        core.handle(view, key('m')).unwrap();
        core.handle(view, key('a')).unwrap();
        core.handle(view, key('y')).unwrap();
        core.handle(view, key('y')).unwrap();
        let register_after_edit = core.command_state(view).unwrap().register('"').cloned();

        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "aa\nbb\ncc");
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
        assert_eq!(core.command_state(view).unwrap().visual_anchor(), None);
        assert_eq!(core.command_state(view).unwrap().cursor(), 4);
        assert_eq!(
            core.command_state(view).unwrap().register('"').cloned(),
            register_after_edit,
            "history navigation must not restore register side effects"
        );
        core.handle(view, key('`')).unwrap();
        core.handle(view, key('a')).unwrap();
        assert_eq!(core.command_state(view).unwrap().cursor(), 4);

        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().owned_text(), "aa\nb\ncc");
        assert_eq!(core.command_state(view).unwrap().cursor(), 3);
        core.handle(view, key('`')).unwrap();
        core.handle(view, key('a')).unwrap();
        assert_eq!(core.command_state(view).unwrap().cursor(), 3);
        assert_eq!(
            core.command_state(view).unwrap().register('"').cloned(),
            register_after_edit
        );
    }

    #[test]
    fn history_navigation_does_not_restore_repeat_search_or_jump_state() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        core.handle(view, key('x')).unwrap();
        core.handle(view, key('u')).unwrap();
        core.handle(view, key('.')).unwrap();
        assert_eq!(
            core.document().owned_text(),
            "bc",
            "dot must retain the change recipe established before undo"
        );

        let mut core = Core::new(Document::new("aba"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        core.handle(view, key('x')).unwrap();
        for event in [key('/'), text("a")] {
            core.handle(view, event).unwrap();
        }
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
            .unwrap();
        assert_eq!(core.command_state(view).unwrap().cursor(), 1);
        core.handle(view, key('u')).unwrap();
        core.handle(view, key('n')).unwrap();
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            2,
            "the search selected after the edit must survive undo"
        );

        let mut core = Core::new(Document::new("a\nb\nc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        core.handle(view, key('x')).unwrap();
        core.handle(view, key('G')).unwrap();
        core.handle(view, key('u')).unwrap();
        let jump = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        assert_eq!(
            jump.command.unwrap().status,
            CommandStatus::Complete,
            "the jump list accumulated after the edit must survive undo"
        );
    }

    #[test]
    fn history_navigation_exits_insert_ctrl_o_transient_state() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        core.handle(view, key('x')).unwrap();
        core.handle(view, key('i')).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);

        core.handle(view, key('u')).unwrap();

        assert_eq!(core.document().owned_text(), "abc");
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
        assert_eq!(core.document.edit_group_depth(), 0);
        assert_eq!(core.edit_group_owner, None);
        assert!(core.edit_group_restoration.is_none());
    }

    #[test]
    fn preferred_history_branches_restore_their_own_invoking_view_state() {
        let mut core = Core::new(Document::new("abcd"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);

        core.handle(view, key('l')).unwrap();
        core.handle(view, key('x')).unwrap();
        let first = core.document().history_status().current;
        assert_eq!(core.document().owned_text(), "acd");
        core.handle(view, key('u')).unwrap();

        core.handle(view, key('h')).unwrap();
        core.handle(view, key('x')).unwrap();
        let second = core.document().history_status().current;
        assert_eq!(core.document().owned_text(), "bcd");
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().redo_branches().len(), 2);

        core.document.prefer_redo_branch(0).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().history_status().current, first);
        assert_eq!(core.document().owned_text(), "acd");
        assert_eq!(core.command_state(view).unwrap().cursor(), 1);

        core.handle(view, key('u')).unwrap();
        core.document.prefer_redo_branch(1).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().history_status().current, second);
        assert_eq!(core.document().owned_text(), "bcd");
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
    }

    #[test]
    fn grouped_insert_uses_entry_and_final_normal_cursor_restoration() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);

        core.handle(view, key('l')).unwrap();
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("X")).unwrap();
        core.handle(view, text("Y")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "aXYbc");
        assert_eq!(core.command_state(view).unwrap().cursor(), 2);

        let node = core.document().history_status().current;
        let details = core.document().history_node_details(node.node).unwrap();
        assert_eq!(details.transactions.len(), 2);
        let restoration = details.restoration.unwrap();
        assert_eq!(restoration.before().cursor().offset(), 1);
        assert_eq!(restoration.before().cursor().revision(), Revision(0));
        assert_eq!(restoration.after().cursor().offset(), 2);
        assert_eq!(restoration.after().cursor().revision(), Revision(2));

        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");
        assert_eq!(core.command_state(view).unwrap().cursor(), 1);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().owned_text(), "aXYbc");
        assert_eq!(core.command_state(view).unwrap().cursor(), 2);
    }

    #[test]
    fn inactive_visual_view_remains_visual_and_is_remapped_through_history() {
        let mut core = Core::new(Document::new("abcd"));
        let writer = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);
        let observer = core.add_view(MockTextMeasurementProvider::new(), 200.0, 100.0);

        core.handle(observer, key('l')).unwrap();
        core.handle(observer, key('v')).unwrap();
        core.handle(observer, key('l')).unwrap();
        assert_eq!(
            core.command_state(observer).unwrap().mode(),
            Mode::VisualCharacter
        );
        assert_eq!(
            core.command_state(observer).unwrap().visual_anchor(),
            Some(1)
        );

        core.handle(writer, key('x')).unwrap();
        assert_eq!(core.document().owned_text(), "bcd");
        assert_eq!(
            core.command_state(observer).unwrap().mode(),
            Mode::VisualCharacter
        );
        core.handle(writer, key('u')).unwrap();

        assert_eq!(core.document().owned_text(), "abcd");
        assert_eq!(core.command_state(writer).unwrap().mode(), Mode::Normal);
        assert_eq!(
            core.command_state(observer).unwrap().mode(),
            Mode::VisualCharacter
        );
        assert_eq!(
            core.command_state(observer).unwrap().visual_anchor(),
            Some(1)
        );
        assert_eq!(core.command_state(observer).unwrap().cursor(), 2);
    }

    #[test]
    fn input_preflight_defers_layout_until_resolution_or_presentation_needs_it() {
        let (provider, fail_next, shape_calls, generation) =
            ControlledFailureProvider::new_counted();
        let mut core = Core::new(Document::new("abc\ndef\nghi"));
        let view = core.add_view(provider, 200.0, 32.0);
        let initial_calls = shape_calls.load(Ordering::Acquire);
        assert!(
            initial_calls > 0,
            "adding a view establishes initial layout"
        );

        // Make the installed snapshot inexact without asking the provider to
        // rebuild it. A logical edit must still commit before presentation
        // layout is attempted; the injected failure is therefore recorded as
        // a post-commit diagnostic instead of rejecting the command.
        generation.fetch_add(1, Ordering::AcqRel);
        fail_next.store(true, Ordering::Release);
        let changed = core.handle(view, key('x')).unwrap();
        assert!(changed.document_changed);
        assert_eq!(core.document().owned_text(), "bc\ndef\nghi");
        assert_eq!(shape_calls.load(Ordering::Acquire), initial_calls + 2);

        fail_next.store(true, Ordering::Release);
        let undone = core.handle(view, key('u')).unwrap();
        assert!(undone.document_changed);
        assert_eq!(core.document().owned_text(), "abc\ndef\nghi");
        assert_eq!(shape_calls.load(Ordering::Acquire), initial_calls + 4);

        // Pending operator grammar is entirely logical. It preserves
        // the viewport and must not consume the next provider failure.
        let viewport_top = core.layout(view).unwrap().viewport_top();
        generation.fetch_add(1, Ordering::AcqRel);
        fail_next.store(true, Ordering::Release);
        let pending = core.handle(view, key('d')).unwrap();
        assert_eq!(pending.command.unwrap().status, CommandStatus::Pending);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(shape_calls.load(Ordering::Acquire), initial_calls + 4);
        assert!(fail_next.load(Ordering::Acquire));
        // Search highlight publication may rebuild the unavailable frame;
        // failure remains presentation-only and does not reject prompt input.
        core.handle(view, key('/')).unwrap();
        core.handle(view, text("abc")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "abc\ndef\nghi");
        assert_eq!(core.layout(view).unwrap().viewport_top(), viewport_top);

        // Bare vertical motion uses desired-x in layout units even without
        // wrapping. It must acquire exact geometry and therefore reaches the
        // newly armed failing provider.
        generation.fetch_add(1, Ordering::AcqRel);
        fail_next.store(true, Ordering::Release);
        let before_motion = shape_calls.load(Ordering::Acquire);
        let error = core.handle(view, key('j')).unwrap_err();
        assert!(
            matches!(
                &error,
                CoreError::Layout(LayoutError::Measurement(MeasurementError::Provider(
                    message
                )))
                    | CoreError::LayoutJob(LayoutJobError::Layout(LayoutError::Measurement(
                        MeasurementError::Provider(message)
                    ))) if message == "injected post-commit failure"
            ),
            "unexpected layout acquisition error: {error:?}"
        );
        assert_eq!(shape_calls.load(Ordering::Acquire), before_motion + 2);
        assert!(!fail_next.load(Ordering::Acquire));
    }

    #[test]
    fn font_registration_during_shape_retries_only_local_layout_and_never_replays_input() {
        let (provider, _, calls, generation) = ControlledFailureProvider::new_counted();
        let invalidation = Arc::clone(&provider.invalidate_during_shape);
        invalidation.store(true, Ordering::Release);
        let mut document = Document::new("one line of text\n".repeat(100_000));
        // This oversized fixture checks metric retries and undo identity, not
        // retention pruning when the active projection exceeds its byte target.
        document.set_history_retention_policy(crate::document::HistoryRetentionPolicy::unlimited());
        let mut core = Core::new(document);
        let view = core.try_add_view(provider, 300.0, 100.0).unwrap();
        assert!(calls.load(Ordering::Acquire) <= 3);
        assert_eq!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .metrics_generation,
            MetricsGeneration(2)
        );

        core.handle(view, key('i')).unwrap();
        invalidation.store(true, Ordering::Release);
        let outcome = core.handle(view, text("X")).unwrap();
        assert!(outcome.document_changed);
        assert_eq!(core.document().revision(), Revision(1));
        assert!(core.document().owned_text().starts_with("Xone line"));
        let snapshot = core.layout(view).unwrap().snapshot().unwrap();
        assert_eq!(snapshot.document_revision, Revision(1));
        assert_eq!(
            snapshot.metrics_generation,
            MetricsGeneration(generation.load(Ordering::Acquire))
        );
        assert!(
            snapshot.rows.len() < 100,
            "a transient metric change must keep work local"
        );
        assert!(calls.load(Ordering::Acquire) <= 6);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(view, key('j')).unwrap();
        core.handle(view, key('u')).unwrap();
        assert!(core.document().owned_text().starts_with("one line"));
    }

    #[test]
    fn post_commit_layout_failure_is_a_view_diagnostic_not_a_failed_edit() {
        let (provider, fail_next) = ControlledFailureProvider::new();
        let mut core = Core::new(Document::new("abc"));
        let writer = core.add_view(provider.clone(), 200.0, 100.0);
        let reader = core.add_view(provider, 200.0, 100.0);
        core.handle(reader, key('l')).unwrap();
        assert_eq!(core.command_state(reader).unwrap().cursor(), 1);

        core.handle(writer, key('i')).unwrap();
        fail_next.store(true, Ordering::Release);
        let outcome = core.handle(writer, text("X")).unwrap();

        assert!(outcome.document_changed);
        assert_eq!(core.document().owned_text(), "Xabc");
        assert!(matches!(
            core.layout(writer).unwrap().last_error(),
            Some(LayoutError::Measurement(MeasurementError::Provider(message)))
                if message == "injected post-commit failure"
        ));
        assert_eq!(
            core.layout(writer)
                .unwrap()
                .snapshot()
                .expect("the previous exact snapshot remains installed")
                .document_revision,
            Revision(0)
        );
        assert_eq!(
            core.command_state(reader).unwrap().cursor(),
            2,
            "inactive view anchors still publish after the layout failure"
        );
        assert!(core.document().history_status().can_undo);
    }

    #[test]
    fn post_commit_composition_layout_failure_keeps_the_committed_outcome() {
        let (provider, fail_next) = ControlledFailureProvider::new();
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(provider, 200.0, 100.0);
        let begin = begin_composition(&core, 1..1);
        core.handle(view, begin).unwrap();
        core.handle(
            view,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new("X", 1..1))),
        )
        .unwrap();

        fail_next.store(true, Ordering::Release);
        let outcome = core
            .handle(view, CoreEvent::Composition(CompositionEvent::Commit))
            .unwrap();

        assert_eq!(core.document().owned_text(), "aXbc");
        assert!(outcome.document_changed);
        assert!(matches!(
            &outcome.composition_changes[..],
            [ViewCompositionChange {
                view: changed_view,
                outcome: ViewCompositionOutcome::Committed(_),
            }] if *changed_view == view
        ));
        assert!(core.composition_overlay(view).unwrap().is_none());
        assert!(core.layout(view).unwrap().last_error().is_some());
        assert!(core.document().history_status().can_undo);
    }

    #[test]
    fn million_line_core_materializes_and_captures_only_a_bounded_region() {
        const LINE_COUNT: usize = 1_000_000;
        let (provider, shaped_bytes, _, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let mut core = Core::new(Document::layout_test_with_line_count(LINE_COUNT));
        let view = core.add_view(provider, 320.0, 96.0);

        let layout = core.layout(view).unwrap();
        let snapshot = layout.snapshot().expect("bounded initial viewport");
        let coverage = snapshot.coverage.hard_lines();
        assert!(matches!(
            snapshot.coverage,
            LayoutCoverage::PartialHardLines { .. }
        ));
        assert!(coverage.end - coverage.start < 100);
        assert!(shaped_bytes.load(Ordering::Acquire) < 10_000);
        let index = layout.height_index_statistics();
        assert_eq!(index.hard_line_count(), LINE_COUNT);
        assert!(index.run_count() <= 3);

        let before_prepare = shaped_bytes.load(Ordering::Acquire);
        let cancellation = LayoutCancellationToken::new();
        let request = core
            .prepare_view_layout_job(
                view,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(
                    ViewportLayoutRegion::new(750_000..750_010, 12_000_000.0, 96.0).unwrap(),
                ),
                cancellation.clone(),
            )
            .unwrap();
        assert!(request.captured_text_len() <= 20);
        assert_eq!(shaped_bytes.load(Ordering::Acquire), before_prepare);
    }

    #[test]
    fn tiny_line_metrics_expand_geometrically_until_the_viewport_is_exact() {
        let contents = "x\n".repeat(1_999) + "x";
        let (provider, _, _, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let mut core = Core::new(Document::new(contents));
        let view = core.add_view(provider.with_metric_scale(0.01), 200.0, 100.0);
        let layout = core.layout(view).unwrap();
        let snapshot = layout.snapshot().expect("tiny rows still materialize");
        let coverage = snapshot.coverage.hard_lines();
        let vertical = snapshot.coverage.vertical_range().unwrap();

        assert!(vertical.start <= layout.viewport_top());
        assert!(vertical.end >= layout.viewport_top() + layout.height());
        assert!(coverage.end - coverage.start > 100);
        assert!(coverage.end - coverage.start < 2_000);
    }

    #[test]
    fn stale_facade_candidate_is_rejected_after_a_document_commit() {
        let mut core = Core::new(Document::new("zero\none\ntwo\nthree"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        let cancellation = LayoutCancellationToken::new();
        let request = core
            .prepare_view_layout_job(
                view,
                LayoutJobPriority::ViewportOverscan,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(1..4, 16.0, 48.0).unwrap()),
                cancellation.clone(),
            )
            .unwrap();
        let mut worker = LayoutEngine::new(MockTextMeasurementProvider::new());
        let candidate =
            compute_layout_job(&mut worker, &request, LayoutExecutionContext::WorkerPool).unwrap();

        core.handle(view, key('i')).unwrap();
        core.handle(view, text("X")).unwrap();
        assert!(cancellation.is_cancelled());
        let installed_revision = core.layout(view).unwrap().snapshot().unwrap().revision;
        assert!(matches!(
            core.install_view_layout_job(view, candidate),
            Err(CoreError::LayoutInstall(
                LayoutJobInstallRejection::Cancelled
            ))
        ));
        assert_eq!(
            core.layout(view).unwrap().snapshot().unwrap().revision,
            installed_revision
        );
    }

    #[test]
    fn layout_demand_preserves_another_views_open_undo_group() {
        let contents = (0..500)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut core = Core::new(Document::new(contents.clone()));
        let reader = core.add_view(MockTextMeasurementProvider::new(), 300.0, 32.0);
        let writer = core.add_view(MockTextMeasurementProvider::new(), 300.0, 32.0);
        for character in ['2', '0', '0', 'g'] {
            core.handle(reader, key(character)).unwrap();
        }
        core.handle(writer, key('i')).unwrap();
        core.handle(writer, text("X")).unwrap();
        let history = core.document.history_status();
        let depth = core.document.edit_group_depth();
        let generation = core.document.edit_group_generation();
        let edge = core.handle(reader, key('j')).unwrap();
        assert!(matches!(
            edge.command.unwrap().status,
            CommandStatus::NeedsMoreLayout(_)
        ));
        assert_eq!(core.document.history_status(), history);
        assert_eq!(core.document.edit_group_depth(), depth);
        assert_eq!(core.document.edit_group_generation(), generation);
        assert_eq!(core.edit_group_owner, Some(writer));
        core.handle(writer, text("Y")).unwrap();
        core.handle(writer, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(writer, key('u')).unwrap();
        assert_eq!(core.document.owned_text(), contents);
    }

    #[test]
    fn partial_edge_is_typed_non_mutating_and_can_retry_after_extension() {
        let contents = (0..500)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut core = Core::new(Document::new(contents));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 32.0);
        let document_revision = core.document().revision();
        for character in ['2', '0', '0', 'g'] {
            core.handle(view, key(character)).unwrap();
        }
        let edge = core.handle(view, key('j')).unwrap();
        let demand = match edge.command.unwrap().status {
            CommandStatus::NeedsMoreLayout(LayoutMotionError::OutsideMaterializedCoverage(
                demand,
            )) => demand,
            status => panic!("unexpected partial-edge status: {status:?}"),
        };
        assert_eq!(demand.edge(), LayoutDemandEdge::After);
        assert_eq!(demand.materialized_hard_lines().start, 0);
        assert!(demand.requested_hard_lines().end >= 201);
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
        assert_eq!(core.document().revision(), document_revision);

        let request = core
            .prepare_view_layout_demand(
                view,
                LayoutJobPriority::NewlyExposedRows,
                &demand,
                LayoutCancellationToken::new(),
            )
            .unwrap();
        let mut worker = LayoutEngine::new(MockTextMeasurementProvider::new());
        let candidate =
            compute_layout_job(&mut worker, &request, LayoutExecutionContext::WorkerPool).unwrap();
        core.install_view_layout_job(view, candidate).unwrap();
        let retry = core.handle(view, key('j')).unwrap();
        assert_eq!(retry.command.unwrap().status, CommandStatus::Complete);
        assert!(core.command_state(view).unwrap().cursor() > 0);
        assert!(matches!(
            core.prepare_view_layout_demand(
                view,
                LayoutJobPriority::NewlyExposedRows,
                &demand,
                LayoutCancellationToken::new(),
            ),
            Err(CoreError::StaleLayoutDemand {
                demand: stale,
                current: Some(current),
            }) if stale != current
        ));
    }

    #[test]
    fn resize_preserves_the_top_text_anchor_and_far_jump_reveals_caret() {
        let contents = (0..2_000)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut core = Core::new(Document::new(contents));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 48.0);
        for _ in 0..5 {
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::PageDown)))
                .unwrap();
        }
        let top_line_before = {
            let layout = core.layout(view).unwrap();
            let top = layout.viewport_top();
            layout
                .snapshot()
                .unwrap()
                .rows
                .iter()
                .find(|row| row.y + row.height() > top)
                .unwrap()
                .hard_line_index
        };
        core.handle(
            view,
            CoreEvent::Resize {
                width: 180.0,
                height: 48.0,
            },
        )
        .unwrap();
        let top_line_after = {
            let layout = core.layout(view).unwrap();
            let top = layout.viewport_top();
            layout
                .snapshot()
                .unwrap()
                .rows
                .iter()
                .find(|row| row.y + row.height() > top)
                .unwrap()
                .hard_line_index
        };
        assert_eq!(top_line_after, top_line_before);

        core.handle(view, key('G')).unwrap();
        let layout = core.layout(view).unwrap();
        let snapshot = layout.snapshot().unwrap();
        let cursor = core.command_state(view).unwrap().cursor();
        assert!(snapshot.coverage.contains_text_offset(cursor));
        assert!(snapshot.coverage.hard_lines().start > 1_900);
        let caret = snapshot
            .logical_endpoint_geometry(
                cursor,
                core.command_state(view).unwrap().boundary_affinity(),
            )
            .unwrap();
        assert!(caret.rect.y >= layout.viewport_top());
        assert!(caret.rect.y < layout.viewport_top() + layout.height());
    }

    #[test]
    fn shared_edit_rematerializes_independent_widths_for_all_views() {
        let contents = "one two three four five six seven eight\n".repeat(200);
        let mut core = Core::new(Document::new(contents));
        let narrow = core.add_view(MockTextMeasurementProvider::new(), 70.0, 64.0);
        let wide = core.add_view(MockTextMeasurementProvider::new(), 500.0, 64.0);

        core.handle(narrow, key('i')).unwrap();
        core.handle(narrow, text("X")).unwrap();
        let revision = core.document().revision();
        let narrow_snapshot = core.layout(narrow).unwrap().snapshot().unwrap();
        let wide_snapshot = core.layout(wide).unwrap().snapshot().unwrap();
        assert_eq!(narrow_snapshot.document_revision, revision);
        assert_eq!(wide_snapshot.document_revision, revision);
        assert_eq!(narrow_snapshot.viewport_width, 70.0);
        assert_eq!(wide_snapshot.viewport_width, 500.0);
        assert!(narrow_snapshot.rows.len() > wide_snapshot.rows.len());
        assert!(!narrow_snapshot.coverage.is_full_document());
        assert!(!wide_snapshot.coverage.is_full_document());
    }

    #[test]
    fn large_edit_above_an_inactive_view_reflows_only_its_mapped_neighborhood() {
        let contents = (0..1_000)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (writer_provider, _, _, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let (reader_provider, reader_bytes, _, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let mut core = Core::new(Document::new(contents));
        let writer = core.add_view(writer_provider, 240.0, 48.0);
        let reader = core.add_view(reader_provider, 240.0, 48.0);
        core.handle(reader, key('G')).unwrap();
        let before = reader_bytes.load(Ordering::Acquire);

        core.handle(writer, key('i')).unwrap();
        core.handle(writer, text(&"\n".repeat(500))).unwrap();

        let shaped_after_edit = reader_bytes.load(Ordering::Acquire) - before;
        let snapshot = core.layout(reader).unwrap().snapshot().unwrap();
        assert_eq!(snapshot.document_revision, core.document().revision());
        assert!(snapshot.coverage.hard_lines().start > 1_400);
        assert!(snapshot.coverage.hard_lines().len() < 100);
        assert!(
            shaped_after_edit < 10_000,
            "mapped-anchor reflow shaped {shaped_after_edit} bytes"
        );
    }

    #[test]
    fn coordinator_honors_real_provider_context_and_generation() {
        let (main_provider, _, _, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::FrontendMainThread);
        let mut wrong_core = Core::new(Document::new("one\ntwo"));
        let wrong = wrong_core.add_view(main_provider, 200.0, 48.0);
        assert!(wrong_core.layout(wrong).unwrap().snapshot().is_none());
        assert!(matches!(
            wrong_core.handle(
                wrong,
                CoreEvent::Resize {
                    width: 201.0,
                    height: 48.0,
                }
            ),
            Err(CoreError::LayoutJob(
                LayoutJobError::WrongExecutionContext {
                    required: ProviderThreading::FrontendMainThread,
                    actual: LayoutExecutionContext::WorkerPool,
                }
            ))
        ));

        let (main_provider, _, _, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::FrontendMainThread);
        let mut main_core = Core::new(Document::new("one\ntwo"));
        let main = main_core.add_view_with_layout_execution_context(
            main_provider,
            200.0,
            48.0,
            LayoutExecutionContext::FrontendMainThread,
        );
        assert!(main_core.layout(main).unwrap().snapshot().is_some());

        let (provider, _, _, generation) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let mut core = Core::new(Document::new("zero\none\ntwo"));
        let view = core.add_view(provider, 200.0, 48.0);
        let request = core
            .prepare_view_layout_job(
                view,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                LayoutCancellationToken::new(),
            )
            .unwrap();
        let (worker_provider, _, _, _) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let mut worker = LayoutEngine::new(worker_provider);
        let candidate =
            compute_layout_job(&mut worker, &request, LayoutExecutionContext::WorkerPool).unwrap();
        generation.store(2, Ordering::Release);
        assert!(matches!(
            core.install_view_layout_job(view, candidate),
            Err(CoreError::LayoutInstall(
                LayoutJobInstallRejection::Cancelled
            ))
        ));
        core.handle(
            view,
            CoreEvent::Resize {
                width: 201.0,
                height: 48.0,
            },
        )
        .unwrap();
        assert_eq!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .metrics_generation,
            MetricsGeneration(2)
        );
    }

    #[test]
    fn successful_prepare_supersedes_but_invalid_prepare_preserves_active_work() {
        let mut core = Core::new(Document::new("zero\none\ntwo\nthree"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        let first_token = LayoutCancellationToken::new();
        let first = core
            .prepare_view_layout_job(
                view,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                first_token.clone(),
            )
            .unwrap();
        let mut worker = LayoutEngine::new(MockTextMeasurementProvider::new());
        let first_candidate =
            compute_layout_job(&mut worker, &first, LayoutExecutionContext::WorkerPool).unwrap();

        let cancelled_replacement = LayoutCancellationToken::new();
        cancelled_replacement.cancel();
        assert!(matches!(
            core.prepare_view_layout_job(
                view,
                LayoutJobPriority::ViewportOverscan,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(1..3, 0.0, 48.0).unwrap()),
                cancelled_replacement,
            ),
            Err(CoreError::LayoutJob(LayoutJobError::Cancelled))
        ));
        assert!(!first_token.is_cancelled());

        let invalid = core.prepare_view_layout_job(
            view,
            LayoutJobPriority::ViewportOverscan,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(3..10, 0.0, 48.0).unwrap()),
            LayoutCancellationToken::new(),
        );
        assert!(matches!(
            invalid,
            Err(CoreError::LayoutJob(
                LayoutJobError::RegionOutsideDocument { .. }
            ))
        ));
        assert!(!first_token.is_cancelled());

        let second_token = LayoutCancellationToken::new();
        let second = core
            .prepare_view_layout_job(
                view,
                LayoutJobPriority::NewlyExposedRows,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(1..4, 16.0, 48.0).unwrap()),
                second_token.clone(),
            )
            .unwrap();
        assert!(first_token.is_cancelled());
        assert!(!second_token.is_cancelled());
        assert!(matches!(
            core.install_view_layout_job(view, first_candidate),
            Err(CoreError::LayoutInstall(
                LayoutJobInstallRejection::Cancelled
            ))
        ));

        let second_candidate =
            compute_layout_job(&mut worker, &second, LayoutExecutionContext::WorkerPool).unwrap();
        core.install_view_layout_job(view, second_candidate)
            .unwrap();
        assert!(
            !second_token.is_cancelled(),
            "completion retires rather than cancels the installed token"
        );
        core.handle(
            view,
            CoreEvent::Resize {
                width: 201.0,
                height: 48.0,
            },
        )
        .unwrap();
        assert!(
            !second_token.is_cancelled(),
            "later invalidation must not cancel already installed work"
        );
    }

    #[test]
    fn reusing_an_active_cancellation_token_is_rejected_without_orphaning_it() {
        let mut core = Core::new(Document::new("zero\none\ntwo"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        let token = LayoutCancellationToken::new();
        let first = core
            .prepare_view_layout_job(
                view,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                token.clone(),
            )
            .unwrap();
        assert!(matches!(
            core.prepare_view_layout_job(
                view,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(
                    ViewportLayoutRegion::new(1..3, 0.0, 48.0).unwrap()
                ),
                token.clone(),
            ),
            Err(CoreError::LayoutJob(
                LayoutJobError::CancellationTokenAlreadyActive { job_id }
            )) if job_id == first.job_id()
        ));
        assert!(!token.is_cancelled());
    }

    #[test]
    fn removing_a_view_cancels_work_and_reports_typed_cleanup() {
        let mut core = Core::new(Document::new("zero\none\ntwo"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        let token = LayoutCancellationToken::new();
        let request = core
            .prepare_view_layout_job(
                view,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                token.clone(),
            )
            .unwrap();
        let mut worker = LayoutEngine::new(MockTextMeasurementProvider::new());
        let completed_before_removal =
            compute_layout_job(&mut worker, &request, LayoutExecutionContext::WorkerPool).unwrap();

        assert_eq!(
            core.remove_view(view).unwrap(),
            ViewRemovalOutcome {
                edit_group_closed: false,
                composition_discarded: false,
                layout_work_cancelled: true,
            }
        );
        assert!(token.is_cancelled());
        assert!(matches!(
            compute_layout_job(&mut worker, &request, LayoutExecutionContext::WorkerPool),
            Err(LayoutJobError::Cancelled)
        ));
        assert!(matches!(
            core.install_view_layout_job(view, completed_before_removal),
            Err(CoreError::UnknownView(id)) if id == view
        ));
        assert_eq!(core.remove_view(view), Err(CoreError::UnknownView(view)));
        assert!(matches!(
            core.layout_provider_requirements(view),
            Err(CoreError::UnknownView(id)) if id == view
        ));
    }

    #[test]
    fn layout_cancellation_is_isolated_per_view() {
        let mut core = Core::new(Document::new("zero\none\ntwo\nthree"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 100.0, 48.0);
        let second = core.add_view(MockTextMeasurementProvider::new(), 300.0, 48.0);
        let first_token = LayoutCancellationToken::new();
        let second_token = LayoutCancellationToken::new();
        core.prepare_view_layout_job(
            first,
            LayoutJobPriority::Background,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
            first_token.clone(),
        )
        .unwrap();
        assert!(matches!(
            core.prepare_view_layout_job(
                second,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                first_token.clone(),
            ),
            Err(CoreError::LayoutJob(
                LayoutJobError::CancellationTokenAlreadyActive { .. }
            ))
        ));
        assert!(!first_token.is_cancelled());
        core.prepare_view_layout_job(
            second,
            LayoutJobPriority::Background,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
            second_token.clone(),
        )
        .unwrap();

        let replacement_token = LayoutCancellationToken::new();
        core.prepare_view_layout_job(
            first,
            LayoutJobPriority::ViewportOverscan,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(1..4, 0.0, 48.0).unwrap()),
            replacement_token.clone(),
        )
        .unwrap();
        assert!(first_token.is_cancelled());
        assert!(!second_token.is_cancelled());
        core.remove_view(first).unwrap();
        assert!(replacement_token.is_cancelled());
        assert!(!second_token.is_cancelled());
    }

    #[test]
    fn configuration_metrics_and_document_changes_cancel_obsolete_work() {
        let (provider, _, _, generation) =
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker);
        let mut core = Core::new(Document::new("zero\none\ntwo\nthree"));
        let writer = core.add_view(provider, 200.0, 48.0);
        let reader = core.add_view(
            InstrumentedCoordinatorProvider::new(ProviderThreading::AnyWorker).0,
            300.0,
            48.0,
        );

        let resize_token = LayoutCancellationToken::new();
        core.prepare_view_layout_job(
            writer,
            LayoutJobPriority::Background,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
            resize_token.clone(),
        )
        .unwrap();
        core.handle(
            writer,
            CoreEvent::Resize {
                width: 180.0,
                height: 48.0,
            },
        )
        .unwrap();
        assert!(resize_token.is_cancelled());

        let wrap_token = LayoutCancellationToken::new();
        core.prepare_view_layout_job(
            writer,
            LayoutJobPriority::Background,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
            wrap_token.clone(),
        )
        .unwrap();
        core.handle(writer, CoreEvent::SetWrap(false)).unwrap();
        assert!(wrap_token.is_cancelled());

        let metrics_token = LayoutCancellationToken::new();
        core.prepare_view_layout_job(
            writer,
            LayoutJobPriority::Background,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
            metrics_token.clone(),
        )
        .unwrap();
        generation.store(2, Ordering::Release);
        let already_cancelled = LayoutCancellationToken::new();
        already_cancelled.cancel();
        assert!(matches!(
            core.prepare_view_layout_job(
                writer,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                already_cancelled,
            ),
            Err(CoreError::LayoutJob(LayoutJobError::Cancelled))
        ));
        assert!(metrics_token.is_cancelled());

        // Make the invoking view exact for the new metrics before isolating
        // cancellation caused specifically by the source commit below.
        core.handle(writer, key('i')).unwrap();
        let writer_token = LayoutCancellationToken::new();
        let reader_token = LayoutCancellationToken::new();
        core.prepare_view_layout_job(
            writer,
            LayoutJobPriority::Background,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
            writer_token.clone(),
        )
        .unwrap();
        core.prepare_view_layout_job(
            reader,
            LayoutJobPriority::Background,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
            reader_token.clone(),
        )
        .unwrap();
        core.handle(writer, text("X")).unwrap();
        assert!(writer_token.is_cancelled());
        assert!(reader_token.is_cancelled());
    }

    #[test]
    fn identifiers_exhaust_without_wrapping_or_reuse() {
        let mut exhausted_on_attach = Core::new(Document::new("one"));
        exhausted_on_attach.next_layout_job = None;
        assert!(matches!(
            exhausted_on_attach.try_add_view(MockTextMeasurementProvider::new(), 200.0, 48.0),
            Err(CoreError::IdentifierExhausted(
                CoreIdentifierKind::LayoutJob
            ))
        ));
        assert!(exhausted_on_attach.views.is_empty());

        let mut core = Core::new(Document::new("one\ntwo"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.remove_view(first).unwrap();
        let second = core
            .try_add_view(MockTextMeasurementProvider::new(), 200.0, 48.0)
            .unwrap();
        assert!(second > first);

        core.next_view = Some(u64::MAX);
        let last = core
            .try_add_view(MockTextMeasurementProvider::new(), 200.0, 48.0)
            .unwrap();
        assert_eq!(last, ViewId(u64::MAX));
        assert!(matches!(
            core.try_add_view(MockTextMeasurementProvider::new(), 200.0, 48.0),
            Err(CoreError::IdentifierExhausted(CoreIdentifierKind::View))
        ));

        core.next_layout_job = Some(u64::MAX);
        let request = core
            .prepare_view_layout_job(
                second,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                LayoutCancellationToken::new(),
            )
            .unwrap();
        assert_eq!(request.job_id(), LayoutJobId(u64::MAX));
        assert!(matches!(
            core.prepare_view_layout_job(
                second,
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                LayoutCancellationToken::new(),
            ),
            Err(CoreError::IdentifierExhausted(
                CoreIdentifierKind::LayoutJob
            ))
        ));
        assert!(matches!(
            core.prepare_view_layout_job(
                ViewId(99),
                LayoutJobPriority::Background,
                LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..2, 0.0, 48.0).unwrap()),
                LayoutCancellationToken::new(),
            ),
            Err(CoreError::UnknownView(ViewId(99)))
        ));
    }

    #[test]
    fn removing_insert_owner_closes_undo_group_and_removing_ime_discards_overlay() {
        let mut core = Core::new(Document::new("base"));
        let editing = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        let observer = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(editing, key('i')).unwrap();
        core.handle(editing, text("ab")).unwrap();
        assert_eq!(core.document().owned_text(), "abbase");
        let removed = core.remove_view(editing).unwrap();
        assert!(removed.edit_group_closed);
        assert!(!removed.composition_discarded);
        core.handle(observer, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "base");

        let composing = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        let before = core.document().revision();
        core.handle(composing, begin_composition(&core, 0..0))
            .unwrap();
        core.handle(
            composing,
            CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate {
                marked_text: "marked".to_owned(),
                selected_range: 6..6,
            })),
        )
        .unwrap();
        let removed = core.remove_view(composing).unwrap();
        assert!(removed.composition_discarded);
        assert!(!removed.edit_group_closed);
        assert_eq!(core.document().revision(), before);
        assert_eq!(core.document().owned_text(), "base");
    }

    #[test]
    fn insert_failure_publishes_no_model_or_controller_effects() {
        let document = Document::from_bytes_with_file_format(
            b"base".to_vec(),
            Encoding::Latin1,
            Format::PlainText,
            crate::document::FileFormat::Unix,
        )
        .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('i')).unwrap();
        let before_revision = core.document().revision();
        let before_history = core.document().history_status().current;
        let before_cursor = core.command_state(view).unwrap().cursor();

        let error = core.handle(view, text("🙂")).unwrap_err();
        assert!(matches!(
            error,
            CoreError::Document(DocumentError::UnrepresentableCharacter {
                encoding: Encoding::Latin1,
                ..
            })
        ));
        assert_eq!(core.document().owned_text(), "base");
        assert_eq!(core.document().revision(), before_revision);
        assert_eq!(core.document().history_status().current, before_history);
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);
        assert_eq!(core.command_state(view).unwrap().cursor(), before_cursor);

        // The rejected payload was not appended to the Insert repeat recipe.
        core.handle(view, text("x")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "xbase");
    }

    #[test]
    fn interpreter_position_and_history_errors_surface_as_typed_core_errors() {
        assert!(matches!(
            CoreError::from(DocumentError::Position(PositionError::ArithmeticOverflow)),
            CoreError::Position(PositionError::ArithmeticOverflow)
        ));
        assert!(matches!(
            CoreError::from(DocumentError::History(HistoryError::NotModifiable)),
            CoreError::History(HistoryError::NotModifiable)
        ));
        assert!(matches!(
            CoreError::from(DocumentError::VerificationFailed),
            CoreError::Document(DocumentError::VerificationFailed)
        ));
    }

    #[test]
    fn normal_delete_publishes_register_repeat_and_model_together() {
        let mut core = Core::new(Document::new("abcd"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('2')).unwrap();
        let outcome = core.handle(view, key('x')).unwrap();
        assert_eq!(core.document().owned_text(), "cd");
        assert_eq!(
            core.command_state(view).unwrap().register('"'),
            Some(&crate::command::RegisterValue::characterwise("ab"))
        );
        assert!(outcome.document_changed);
        assert!(outcome.position_map.is_some());

        core.handle(view, key('.')).unwrap();
        assert_eq!(core.document().owned_text(), "");
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "cd");
    }

    #[test]
    fn insert_ctrl_o_delete_returns_to_insert() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();

        core.handle(view, key('x')).unwrap();
        assert_eq!(core.document().owned_text(), "bc");
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);

        core.handle(view, text("z")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "zbc");
    }

    #[test]
    fn insert_ctrl_o_reopened_group_uses_the_post_normal_restoration() {
        let mut core = Core::new(Document::new("one two"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        core.handle(view, key('d')).unwrap();
        core.handle(view, key('w')).unwrap();
        assert_eq!(core.document().owned_text(), "two");
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);

        core.handle(view, text("new ")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "new two");

        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "two");
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "one two");
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
    }

    #[test]
    fn insert_ctrl_o_change_keeps_its_pre_change_group_restoration() {
        let mut core = Core::new(Document::new("one two"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('o'))))
            .unwrap();
        core.handle(view, key('c')).unwrap();
        core.handle(view, key('w')).unwrap();
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);
        core.handle(view, text("X")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "X two");

        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "one two");
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
    }

    #[test]
    fn logical_motion_requests_caret_reveal_without_model_change() {
        let mut core = Core::new(Document::new("one two three"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 40.0, 24.0);
        let revision = core.document().revision();
        let outcome = core.handle(view, key('w')).unwrap();

        assert_eq!(core.command_state(view).unwrap().cursor(), 4);
        assert_eq!(core.document().revision(), revision);
        assert!(!outcome.document_changed);
        assert!(outcome.position_map.is_none());
        assert!(outcome.layout_changed);
    }

    #[test]
    fn edit_keys_preserve_replace_journals_and_atomic_hard_breaks() {
        let mut replace = Core::new(Document::new("abc"));
        let view = replace.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        replace.handle(view, key('R')).unwrap();
        replace.handle(view, text("x")).unwrap();
        assert_eq!(replace.document().owned_text(), "xbc");
        replace
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Backspace)))
            .unwrap();
        assert_eq!(replace.document().owned_text(), "abc");
        assert_eq!(replace.command_state(view).unwrap().cursor(), 0);

        let document = Document::from_bytes_with_file_format(
            b"\r\nx".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            crate::document::FileFormat::Unix,
        )
        .unwrap();
        let mut hard_break = Core::new(document);
        let view = hard_break.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        hard_break.handle(view, key('a')).unwrap();
        assert_eq!(hard_break.command_state(view).unwrap().cursor(), 1);
        hard_break
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Delete)))
            .unwrap();
        assert_eq!(hard_break.document().owned_text(), "\rx");
        assert_eq!(hard_break.document().source_bytes(), b"\rx");
    }

    #[test]
    fn one_step_history_navigation_uses_a_revision_bound_plan() {
        let mut core = Core::new(Document::new("base"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("x")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "xbase");

        let undo = core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "base");
        assert!(undo
            .command
            .as_ref()
            .is_some_and(|command| command.history_navigation));

        let redo = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().owned_text(), "xbase");
        assert!(redo
            .command
            .as_ref()
            .is_some_and(|command| command.history_navigation));
    }

    #[test]
    fn native_history_from_insert_finalizes_the_open_group_and_restores_both_edges() {
        let mut core = Core::new(Document::new("base"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("xy")).unwrap();
        assert_eq!(core.document().owned_text(), "xybase");
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);
        assert!(core.document().edit_group_depth() > 0);

        let undo = core
            .handle(
                view,
                CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
            )
            .unwrap();
        assert_eq!(core.document().owned_text(), "base");
        assert_eq!(core.document().edit_group_depth(), 0);
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
        assert!(undo.document_changed);
        assert!(undo.position_map.is_some());
        assert!(undo
            .command
            .as_ref()
            .is_some_and(|command| { command.history_navigation && command.mode_changed }));

        let redo = core
            .handle(
                view,
                CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
            )
            .unwrap();
        assert_eq!(core.document().owned_text(), "xybase");
        assert_eq!(core.document().edit_group_depth(), 0);
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            2,
            "redo restores the Insert boundary recorded when native Undo closed the group"
        );
        assert!(redo
            .command
            .as_ref()
            .is_some_and(|command| command.history_navigation));
    }

    #[test]
    fn native_history_from_visual_discards_selection_and_uses_recorded_restoration() {
        let mut core = Core::new(Document::new("base"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 200.0, 48.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("x")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "xbase");

        core.handle(view, key('v')).unwrap();
        core.handle(view, key('l')).unwrap();
        assert_eq!(
            core.command_state(view).unwrap().mode(),
            Mode::VisualCharacter
        );
        assert!(core.command_state(view).unwrap().visual_anchor().is_some());

        let undo = core
            .handle(
                view,
                CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
            )
            .unwrap();
        assert_eq!(core.document().owned_text(), "base");
        let commands = core.command_state(view).unwrap();
        assert_eq!(commands.mode(), Mode::Normal);
        assert_eq!(commands.cursor(), 0);
        assert_eq!(commands.visual_anchor(), None);
        assert!(undo
            .command
            .as_ref()
            .is_some_and(|command| command.history_navigation && command.mode_changed));
    }

    #[test]
    fn headless_layout_motion_is_explicitly_unsupported() {
        let mut document = Document::new("one two three");
        let mut commands = CommandInterpreter::new();
        commands
            .handle(&mut document, InputEvent::key('g'))
            .unwrap();
        let output = commands
            .handle(&mut document, InputEvent::key('j'))
            .unwrap();
        assert!(matches!(
            output.status,
            CommandStatus::Unsupported(message) if message.contains("requires layout context")
        ));
        assert_eq!(commands.cursor(), 0);
    }

    #[test]
    fn live_resize_bounds_reflow_by_previously_visible_paragraphs() {
        let paragraph = "alpha beta gamma delta ".repeat(20) + "\n";
        let mut core = Core::new(Document::new(paragraph.repeat(5_000)));
        let view = core.add_view(MockTextMeasurementProvider::new(), 600.0, 400.0);
        let shaped = core.views[&view].engine.provider().request_calls();
        for width in [590.0, 550.0, 450.0, 700.0] {
            core.handle(
                view,
                CoreEvent::Resize {
                    width,
                    height: 400.0,
                },
            )
            .unwrap();
            let layout = core.layout(view).unwrap();
            let snapshot = layout.snapshot().unwrap();
            assert!(
                snapshot.coverage.hard_lines().len() < 32,
                "resize must not turn estimated hard-line heights into screens of overscan"
            );
            assert_eq!(viewport_layout_extension_needed(layout), (false, false));
            assert_eq!(snapshot.viewport_width, width);
            assert_eq!(
                core.views[&view].engine.provider().request_calls(),
                shaped,
                "width changes must reuse shaped text"
            );

            let mut fresh = Core::new(Document::new(paragraph.repeat(100)));
            let fresh_view = fresh.add_view(MockTextMeasurementProvider::new(), width, 400.0);
            let visible_rows = |snapshot: &crate::layout::LayoutSnapshot| {
                snapshot
                    .rows
                    .iter()
                    .filter(|row| row.y < 400.0)
                    .map(|row| (row.text_range.clone(), row.y, row.baseline, row.width))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                visible_rows(snapshot),
                visible_rows(fresh.layout(fresh_view).unwrap().snapshot().unwrap()),
                "the old geometry is a hint, never the new wrapping result"
            );
        }

        // A much larger viewport needs more lines than the old hint provides.
        core.handle(
            view,
            CoreEvent::Resize {
                width: 4_000.0,
                height: 2_000.0,
            },
        )
        .unwrap();
        assert_eq!(
            viewport_layout_extension_needed(core.layout(view).unwrap()),
            (false, false)
        );
        assert!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .coverage
                .hard_lines()
                .len()
                > 32
        );

        core.views
            .get_mut(&view)
            .unwrap()
            .engine
            .provider_mut()
            .set_metrics_generation(MetricsGeneration(2));
        core.handle(
            view,
            CoreEvent::Resize {
                width: 550.0,
                height: 400.0,
            },
        )
        .unwrap();
        let layout = core.layout(view).unwrap();
        assert_eq!(
            layout.snapshot().unwrap().metrics_generation,
            MetricsGeneration(2)
        );
        assert_eq!(viewport_layout_extension_needed(layout), (false, false));
        assert!(core.views[&view].engine.provider().request_calls() > shaped);

        core.document.insert(0, "new paragraph\n").unwrap();
        core.handle(
            view,
            CoreEvent::Resize {
                width: 600.0,
                height: 400.0,
            },
        )
        .unwrap();
        let snapshot = core.layout(view).unwrap().snapshot().unwrap();
        assert_eq!(snapshot.document_revision, core.document.revision());
        assert_eq!(snapshot.rows[0].text_range, 0..13);
    }

    #[test]
    fn pointer_character_drag_keeps_the_whole_initial_grapheme_when_reversing() {
        let source = "ab👩‍💻cde";
        let mut core = Core::new(Document::new(source));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 100.0);
        let revision = core.document().revision();
        core.handle(
            view,
            CoreEvent::BeginPointerGesture {
                document_revision: revision,
                text_offset: 2,
                affinity: BoundaryAffinity::Downstream,
            },
        )
        .unwrap();
        let end = 2 + "👩‍💻".len();
        for (offset, expected) in [
            (end + 2, 2..end + 3),
            (1, 1..end),
            (2, 2..end),
            (end + 1, 2..end + 2),
        ] {
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: revision,
                    text_offset: offset,
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: true,
                },
            )
            .unwrap();
            let commands = core.command_state(view).unwrap();
            assert_eq!(commands.mode(), Mode::VisualCharacter);
            assert!(!commands.is_text_selection());
            assert_eq!(
                core.list_selection_identity(view).unwrap().range(),
                expected
            );
        }
        core.handle(view, key('c')).unwrap();
        core.handle(view, text("X")).unwrap();
        assert_eq!(core.document().owned_text(), "abXe");
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), source);
    }

    #[test]
    fn pointer_character_origin_rebases_across_another_views_edit_and_rejects_stale_placement() {
        let mut core = Core::new(Document::new("abcde"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 100.0);
        let other = core.add_view(MockTextMeasurementProvider::new(), 240.0, 100.0);
        let old = core.document().revision();
        core.handle(
            view,
            CoreEvent::BeginPointerGesture {
                document_revision: old,
                text_offset: 2,
                affinity: BoundaryAffinity::Downstream,
            },
        )
        .unwrap();
        core.handle(other, key('i')).unwrap();
        core.handle(other, text("XX")).unwrap();
        assert!(core
            .handle(
                view,
                CoreEvent::BeginPointerGesture {
                    document_revision: old,
                    text_offset: 0,
                    affinity: BoundaryAffinity::Downstream
                }
            )
            .is_err());
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: 3,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: true,
            },
        )
        .unwrap();
        let commands = core.command_state(view).unwrap();
        assert_eq!(commands.mode(), Mode::VisualCharacter);
        assert!(!commands.is_text_selection());
        assert_eq!(commands.visual_anchor(), Some(4));
        assert_eq!(commands.cursor(), 3);
        assert_eq!(core.list_selection_identity(view).unwrap().range(), 3..5);
    }

    #[test]
    fn pointer_drag_from_insert_keeps_its_original_insertion_boundary() {
        let mut core = Core::new(Document::new("abcde"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 100.0);
        core.handle(view, key('i')).unwrap();
        let revision = core.document().revision();
        core.handle(
            view,
            CoreEvent::BeginPointerGesture {
                document_revision: revision,
                text_offset: 3,
                affinity: BoundaryAffinity::Upstream,
            },
        )
        .unwrap();
        for offset in [1, 4] {
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: revision,
                    text_offset: offset,
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: true,
                },
            )
            .unwrap();
            assert_eq!(core.command_state(view).unwrap().visual_anchor(), Some(3));
            assert_eq!(core.command_state(view).unwrap().cursor(), offset);
        }
    }

    #[test]
    fn pointer_drag_reuses_visible_layout_in_a_large_document() {
        let mut core = Core::new(Document::new("alpha beta gamma\n".repeat(25_000)));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 300.0);
        let revision = core.document().revision();
        let jobs = core.next_layout_job;
        let layout_revision = core.layout(view).unwrap().snapshot().unwrap().revision;
        core.handle(
            view,
            CoreEvent::BeginPointerGesture {
                document_revision: revision,
                text_offset: 0,
                affinity: BoundaryAffinity::Downstream,
            },
        )
        .unwrap();
        for offset in (1..100).chain((0..100).rev()) {
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: revision,
                    text_offset: offset,
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: true,
                },
            )
            .unwrap();
        }
        assert_eq!(
            core.next_layout_job, jobs,
            "dragging must not schedule visible reflow"
        );
        assert_eq!(
            core.layout(view).unwrap().snapshot().unwrap().revision,
            layout_revision
        );
        assert_eq!(core.document().revision(), revision);

        // A destination outside coverage still materializes and reveals its row.
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: revision,
                text_offset: 200_000,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: true,
            },
        )
        .unwrap();
        assert!(core.next_layout_job > jobs);
        let layout = core.layout(view).unwrap();
        assert!(layout
            .snapshot()
            .unwrap()
            .coverage
            .contains_text_offset(200_000));
        assert!(layout.viewport_top() > 0.0);
    }

    #[test]
    fn pointer_reuse_rejects_stale_document_configuration_and_metrics() {
        let mut core = Core::new(Document::new("alpha beta gamma\n".repeat(100)));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 300.0);
        for invalidation in 0..3 {
            let previous = core.layout(view).unwrap().snapshot().unwrap().revision;
            match invalidation {
                0 => {
                    core.document.insert(0, "new ").unwrap();
                }
                1 => {
                    core.views
                        .get_mut(&view)
                        .unwrap()
                        .layout
                        .resize(180.0, 200.0);
                }
                _ => core
                    .views
                    .get_mut(&view)
                    .unwrap()
                    .engine
                    .provider_mut()
                    .set_metrics_generation(MetricsGeneration(2)),
            }
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: core.document().revision(),
                    text_offset: 0,
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: false,
                },
            )
            .unwrap();
            let snapshot = core.layout(view).unwrap().snapshot().unwrap();
            assert_ne!(snapshot.revision, previous);
            assert_eq!(snapshot.document_revision, core.document().revision());
        }
        assert_eq!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .metrics_generation,
            MetricsGeneration(2)
        );
    }

    #[test]
    fn native_undo_publishes_restored_marks_before_typing_in_a_new_view() {
        let mut core = Core::new(Document::new("alpha beta"));
        let first = core.add_view(MockTextMeasurementProvider::new(), 240.0, 120.0);
        core.handle(
            first,
            CoreEvent::SelectAll {
                document: core.document().id(),
                revision: core.document().revision(),
            },
        )
        .unwrap();
        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(first, key('g')).unwrap();
        core.handle(first, key('g')).unwrap();
        core.handle(first, key('i')).unwrap();
        core.handle(first, text("extra ")).unwrap();
        core.handle(first, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(
            first,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().owned_text(), "alpha beta");
        let second = core.add_view(MockTextMeasurementProvider::new(), 240.0, 120.0);
        core.handle(second, key('i')).unwrap();
        core.handle(second, text("new ")).unwrap();
        core.handle(second, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "new alpha beta");
    }

    #[test]
    fn native_pointer_placement_is_revision_bound_and_owns_visual_selection() {
        let mut core = Core::new(Document::new("alpha beta"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);
        let revision = core.document().revision();

        let outcome = core
            .handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: revision,
                    text_offset: 6,
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: false,
                },
            )
            .unwrap();
        assert_eq!(core.command_state(view).unwrap().cursor(), 6);
        assert!(outcome.layout_changed);

        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: revision,
                text_offset: 9,
                affinity: BoundaryAffinity::Upstream,
                extend_selection: true,
            },
        )
        .unwrap();
        let commands = core.command_state(view).unwrap();
        assert_eq!(commands.mode(), Mode::VisualCharacter);
        assert_eq!(commands.visual_anchor(), Some(6));
        assert_eq!(commands.boundary_affinity(), BoundaryAffinity::Upstream);

        let stale = core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: Revision(revision.0 + 1),
                text_offset: 0,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        );
        assert!(matches!(
            stale,
            Err(CoreError::Document(DocumentError::WrongSnapshot { .. }))
        ));
        assert_eq!(core.command_state(view).unwrap().cursor(), 9);
    }

    #[test]
    fn pointer_at_hard_line_end_canonicalizes_normal_cursor_affinity() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);

        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: 3,
                affinity: BoundaryAffinity::Upstream,
                extend_selection: false,
            },
        )
        .unwrap();

        let commands = core.command_state(view).unwrap();
        assert_eq!(
            commands.cursor(),
            2,
            "Normal mode addresses the final grapheme"
        );
        assert_eq!(
            commands.boundary_affinity(),
            BoundaryAffinity::Downstream,
            "the normalized start boundary must still associate that final grapheme"
        );

        core.handle(view, key('x')).unwrap();
        assert_eq!(core.document().owned_text(), "ab");
    }

    #[test]
    fn pointer_motion_breaks_an_insert_undo_group_before_moving() {
        let mut core = Core::new(Document::new("abc"));
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);
        core.handle(view, key('i')).unwrap();
        core.handle(view, text("x")).unwrap();
        assert_eq!(core.document().owned_text(), "xabc");

        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: 2,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        core.handle(view, text("y")).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), "xaybc");

        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "xabc");
        core.handle(view, key('u')).unwrap();
        assert_eq!(core.document().owned_text(), "abc");
    }

    #[test]
    fn cross_view_pointer_break_records_the_insert_group_owners_restoration() {
        let mut core = Core::new(Document::new("base"));
        let owner = core.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);
        let invoking = core.add_view(MockTextMeasurementProvider::new(), 240.0, 80.0);

        core.handle(
            invoking,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: 3,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        core.handle(owner, key('i')).unwrap();
        core.handle(owner, text("xy")).unwrap();
        assert_eq!(core.document().owned_text(), "xybase");
        assert_eq!(core.command_state(owner).unwrap().cursor(), 2);
        assert_ne!(core.command_state(invoking).unwrap().cursor(), 2);
        assert!(core.document().edit_group_depth() > 0);

        core.handle(
            invoking,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: 4,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        assert_eq!(core.document().edit_group_depth(), 0);

        core.handle(
            invoking,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().owned_text(), "base");
        assert_eq!(core.command_state(invoking).unwrap().cursor(), 0);

        core.handle(
            invoking,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(core.document().owned_text(), "xybase");
        assert_eq!(
            core.command_state(invoking).unwrap().cursor(),
            2,
            "redo must use the final Insert boundary captured from the owning view"
        );
    }
}

#[cfg(test)]
mod long_line_focus_tests {
    use super::*;
    use crate::command::LineMode;
    use crate::layout::MockTextMeasurementProvider;

    fn keys(core: &mut Core<MockTextMeasurementProvider>, view: ViewId, input: &str) {
        for value in input.chars() {
            let outcome = core
                .handle(view, CoreEvent::Input(InputEvent::key(value)))
                .unwrap();
            assert!(matches!(
                outcome.command.unwrap().status,
                CommandStatus::Complete | CommandStatus::Pending
            ));
        }
    }
    fn assert_caret_visible(core: &Core<MockTextMeasurementProvider>, id: ViewId) {
        let view = &core.views[&id];
        let snapshot = view.layout.snapshot().unwrap();
        let position = view.commands.visual_position().unwrap_or(
            crate::command::layout_motion::VisualPosition {
                text_offset: view.commands.cursor(),
                affinity: view.commands.boundary_affinity(),
            },
        );
        assert!(snapshot.coverage.contains_text_offset(position.text_offset));
        let geometry = snapshot
            .logical_endpoint_geometry(position.text_offset, position.affinity)
            .unwrap();
        assert!(geometry.rect.y >= view.layout.viewport_top() - 0.01);
        assert!(
            geometry.rect.y + geometry.rect.height
                <= view.layout.viewport_top() + view.layout.height() + 0.01
        );
        assert_eq!(view.layout.last_error(), None);
    }

    #[test]
    fn theme_padding_keeps_a_top_pinned_view_at_the_document_origin() {
        let mut core = Core::new(Document::new("paragraph\n".repeat(20_000)));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 200.0);
        assert_eq!(core.layout(view).unwrap().viewport_top(), 0.0);
        core.set_view_insets(
            view,
            crate::layout::EdgeInsets {
                top: 28.0,
                left: 22.0,
                right: 22.0,
                bottom: 28.0,
            },
        )
        .unwrap();
        assert_eq!(core.layout(view).unwrap().viewport_top(), 0.0);
        assert!(core.layout(view).unwrap().snapshot().unwrap().rows[0].y >= 28.0);
        assert!(core.layout(view).unwrap().snapshot().unwrap().rows.len() < 100);
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(200.0),
            },
        )
        .unwrap();
        core.set_view_insets(
            view,
            crate::layout::EdgeInsets {
                top: 38.0,
                left: 22.0,
                right: 22.0,
                bottom: 28.0,
            },
        )
        .unwrap();
        assert!(
            core.layout(view).unwrap().viewport_top() > 0.0,
            "an already scrolled view retains its content anchor"
        );
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(0.0),
            },
        )
        .unwrap();
        core.set_view_insets(
            view,
            crate::layout::EdgeInsets {
                top: 18.0,
                left: 22.0,
                right: 22.0,
                bottom: 28.0,
            },
        )
        .unwrap();
        assert_eq!(core.layout(view).unwrap().viewport_top(), 0.0);
        assert!(!core.document().is_dirty());
    }

    #[test]
    fn terminal_empty_line_does_not_capture_a_long_preceding_paragraph_as_overscan() {
        let source = "word ".repeat(40_000) + "\nshort\nlast\n";
        let mut core = Core::new(Document::new(source.clone()));
        let view = core.add_view(MockTextMeasurementProvider::new(), 400.0, 300.0);
        let before = core.next_layout_job.unwrap();
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(f32::MAX),
            },
        )
        .unwrap();
        assert!(
            core.next_layout_job.unwrap() - before >= 4,
            "the long paragraph advances through bounded chunk jobs, not one full overscan capture"
        );
        assert!(core.views[&view].long_line_checkpoints.len() >= 3);
        let snapshot = core.layout(view).unwrap().snapshot().unwrap();
        assert!(snapshot.rows.len() < 100);
        assert!(snapshot.rows.first().unwrap().fragment_index > 0);
        assert_eq!(snapshot.rows.last().unwrap().text_range.end, source.len());
    }

    #[test]
    fn document_end_reuses_checkpoints_and_a_failed_chunk_keeps_the_old_viewport() {
        let source = "abcdef ".repeat(30_000);
        let mut core = Core::new(Document::new(source.clone()));
        let view = core.add_view(MockTextMeasurementProvider::new(), 90.0, 200.0);
        let original = core.viewport_state(view).unwrap();
        core.views
            .get_mut(&view)
            .unwrap()
            .engine
            .provider_mut()
            .fail_next_batches(2, "end chunk failed");
        let request = CoreEvent::SetViewportOrigin {
            left: 0.0,
            top: Some(f32::MAX),
        };
        assert!(core.handle(view, request.clone()).is_err());
        assert_eq!(core.viewport_state(view).unwrap(), original);
        core.handle(view, request.clone()).unwrap();
        assert!(core.views[&view].long_line_checkpoints.len() >= 3);
        assert!(core.layout(view).unwrap().snapshot().unwrap().rows.len() < 100);
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(0.0),
            },
        )
        .unwrap();
        let jobs = core.next_layout_job.unwrap();
        core.handle(view, request).unwrap();
        assert!(
            core.next_layout_job.unwrap() - jobs <= 2,
            "returning to the document end resumes at the checkpoint before its viewport tail"
        );
        assert_eq!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .rows
                .last()
                .unwrap()
                .text_range
                .end,
            source.len()
        );
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }

    #[test]
    fn distant_caret_resumes_bounded_long_line_jobs_and_reuses_checkpoints() {
        let long = "abcdef ".repeat(30_000);
        let source = format!("{long}\n{}", "unrelated paragraph\n".repeat(20_000));
        let mut core = Core::new(Document::new(source.clone()));
        let view = core.add_view(MockTextMeasurementProvider::new(), 90.0, 200.0);
        assert!(
            core.views[&view].engine.provider().request_calls() < 40,
            "opening a giant paragraph does not shape the whole paragraph or neighboring document"
        );
        core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource))
            .unwrap();
        keys(&mut core, view, "$");
        assert_eq!(core.command_state(view).unwrap().cursor(), long.len() - 1);
        assert_caret_visible(&core, view);
        let snapshot = core.layout(view).unwrap().snapshot().unwrap();
        assert!(snapshot.rows[0].fragment_index > 0);
        assert!(snapshot.rows.iter().all(|row| row.hard_line_index == 0));
        assert!(
            snapshot.rows.last().unwrap().text_range.end - snapshot.rows[0].text_range.start
                <= MAX_LONG_LINE_LAYOUT_SLICE_BYTES
        );
        assert!(core.views[&view].long_line_checkpoints.len() >= 3);
        keys(&mut core, view, "0");
        assert_caret_visible(&core, view);
        let requests = core.views[&view].engine.provider().request_calls();
        keys(&mut core, view, "$");
        assert_caret_visible(&core, view);
        assert!(
            core.views[&view].engine.provider().request_calls() - requests < 25,
            "revisiting the tail shapes at most its final slice"
        );
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        assert!(!core.document().is_dirty());
    }

    #[test]
    fn a_new_break_in_the_following_word_reflows_the_row_before_a_checkpoint() {
        // The second slice ends inside a 500-byte word. Its first 134 bytes
        // will fit beside the preceding prose if a space is inserted there.
        let prefix = "abc ".repeat(32_669);
        let at = prefix.len() + 134;
        let source = prefix + &"x".repeat(500) + " " + &"abc ".repeat(512) + "\ntail";
        let mut core = Core::new(Document::new(source));
        let view = core.add_view(MockTextMeasurementProvider::new(), 2200., 50.);
        let editor = core.add_view(MockTextMeasurementProvider::new(), 2200., 50.);
        let viewport = |core: &mut Core<MockTextMeasurementProvider>, top: f32| {
            let region = ViewportLayoutRegion::new(0..2, top, 50.)
                .unwrap()
                .with_horizontal_focus(if top == 0. { 0 } else { at + 300 }, None);
            let request = core
                .prepare_view_layout_job(
                    view,
                    LayoutJobPriority::NewlyExposedRows,
                    LayoutJobRegion::Viewport(region),
                    LayoutCancellationToken::new(),
                )
                .unwrap();
            let mut worker = LayoutEngine::new(MockTextMeasurementProvider::new());
            let candidate =
                compute_layout_job(&mut worker, &request, LayoutExecutionContext::WorkerPool)
                    .unwrap();
            core.install_view_layout_job(view, candidate).unwrap();
        };
        viewport(&mut core, 9070.);
        assert!(core.views[&view]
            .long_line_checkpoints
            .values()
            .any(|checkpoint| checkpoint.next_text_offset() == at - 134));
        // Leave this view at the start while the other view edits the word.
        viewport(&mut core, 0.);
        core.handle(
            editor,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: at,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        keys(&mut core, editor, "i ");
        viewport(&mut core, 9070.);

        let mut fresh = ViewLayout::new(2200., 50.);
        LayoutEngine::new(MockTextMeasurementProvider::new())
            .relayout(core.document(), &mut fresh)
            .unwrap();
        let actual = core.layout(view).unwrap();
        assert_eq!(
            actual.hard_line_range_height(0..1).unwrap(),
            fresh.hard_line_range_height(0..1).unwrap()
        );
        for row in actual.snapshot().unwrap().rows.iter() {
            if row.hard_line_index == 0 {
                let expected = &fresh.snapshot().unwrap().rows[row.fragment_index];
                assert_eq!(row.text_range, expected.text_range);
                assert_eq!(row.y, expected.y);
            }
        }
    }

    #[test]
    fn long_line_checkpoints_invalidate_on_resize_metrics_edit_and_undo() {
        let original = "abcdef ".repeat(20_000);
        let mut core = Core::new(Document::new(original.clone()));
        let view = core.add_view(MockTextMeasurementProvider::new(), 90.0, 200.0);
        core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource))
            .unwrap();
        keys(&mut core, view, "$");
        assert_caret_visible(&core, view);
        let old = core.views[&view]
            .long_line_checkpoints
            .values()
            .next()
            .unwrap()
            .clone();
        core.handle(
            view,
            CoreEvent::Resize {
                width: 145.0,
                height: 200.0,
            },
        )
        .unwrap();
        assert!(core.views[&view]
            .long_line_checkpoints
            .values()
            .all(|checkpoint| checkpoint.configuration_generation()
                != old.configuration_generation()));
        keys(&mut core, view, "$");
        assert_caret_visible(&core, view);
        core.views
            .get_mut(&view)
            .unwrap()
            .engine
            .provider_mut()
            .set_metrics_generation(MetricsGeneration(2));
        core.handle(
            view,
            CoreEvent::Resize {
                width: 145.0,
                height: 200.0,
            },
        )
        .unwrap();
        assert!(core.views[&view]
            .long_line_checkpoints
            .values()
            .all(|checkpoint| checkpoint.metrics_generation() == MetricsGeneration(2)));
        keys(&mut core, view, "$");
        assert_caret_visible(&core, view);
        let jobs_before_edit = core.next_layout_job.unwrap();
        keys(&mut core, view, "x");
        assert!(core.next_layout_job.unwrap() - jobs_before_edit <= 2, "an edit after a validated prefix resumes from that prefix instead of wrapping it again");
        assert!(core.views[&view]
            .long_line_checkpoints
            .values()
            .all(|checkpoint| checkpoint.document_revision() == core.document().revision()));
        assert_caret_visible(&core, view);
        keys(&mut core, view, "u");
        assert_caret_visible(&core, view);
        assert_eq!(core.document().source_bytes(), original.as_bytes());
        assert!(core.views[&view]
            .long_line_checkpoints
            .values()
            .all(|checkpoint| checkpoint.document_revision() == core.document().revision()));
        keys(&mut core, view, "0x");
        assert_eq!(
            core.views[&view].long_line_checkpoints.len(),
            1,
            "an edit in the consumed prefix discards every dependent continuation"
        );
        keys(&mut core, view, "$");
        assert_caret_visible(&core, view);
    }

    #[test]
    fn paint_only_changes_keep_long_line_checkpoints_and_geometry_changes_retire_them() {
        let mut core = Core::new(Document::new("abcdef ".repeat(30_000)));
        let view = core.add_view(MockTextMeasurementProvider::new(), 90.0, 200.0);
        core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource))
            .unwrap();
        keys(&mut core, view, "$0");
        let checkpoints = core.views[&view].long_line_checkpoints.len();
        assert!(checkpoints >= 3);
        core.views
            .get_mut(&view)
            .unwrap()
            .layout
            .invalidate_syntax_presentation(false);
        let jobs = core.next_layout_job.unwrap();
        keys(&mut core, view, "$");
        assert_caret_visible(&core, view);
        assert!(
            core.next_layout_job.unwrap() - jobs <= 2,
            "new colors do not rewrap the line"
        );
        assert!(core.views[&view].long_line_checkpoints.len() >= checkpoints);
        keys(&mut core, view, "0");
        assert!(core
            .views
            .get_mut(&view)
            .unwrap()
            .layout
            .invalidate_geometry_lines(0..1));
        let jobs = core.next_layout_job.unwrap();
        keys(&mut core, view, "$");
        assert_caret_visible(&core, view);
        assert!(
            core.next_layout_job.unwrap() - jobs > checkpoints as u64,
            "changed geometry wraps the line again"
        );
    }

    #[test]
    fn a_partly_wrapped_long_line_estimates_its_full_height() {
        let source = "word ".repeat(60_000) + "\nlast";
        let mut core = Core::new(Document::new(source));
        let view = core.add_view(MockTextMeasurementProvider::new(), 400.0, 300.0);
        let estimate = core.views[&view]
            .layout
            .hard_line_range_height(0..1)
            .unwrap();
        assert!(!estimate.is_exact());
        let jobs = core.next_layout_job.unwrap();
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(estimate.height() as f32 / 2.0),
            },
        )
        .unwrap();
        assert!(core.next_layout_job.unwrap() - jobs <= 4,
            "the middle of the line is reached through the checkpoints before it, not by wrapping to the end");
        assert!(
            core.layout(view)
                .unwrap()
                .snapshot()
                .unwrap()
                .rows
                .last()
                .unwrap()
                .text_range
                .end
                < 200_000
        );
        core.handle(
            view,
            CoreEvent::SetViewportOrigin {
                left: 0.0,
                top: Some(f32::MAX),
            },
        )
        .unwrap();
        let exact = core.views[&view]
            .layout
            .hard_line_range_height(0..1)
            .unwrap();
        assert!(exact.is_exact());
        let ratio = estimate.height() / exact.height();
        assert!(
            (0.9..1.1).contains(&ratio),
            "estimate {} for exact height {}",
            estimate.height(),
            exact.height()
        );
    }

    #[test]
    fn undo_at_the_end_of_a_long_code_line_resumes_from_earlier_checkpoints() {
        let source = "let a = 1; ".repeat(24_000);
        let document = Document::from_bytes(
            source.clone().into_bytes(),
            crate::document::Encoding::Utf8,
            crate::document::Format::Code,
        )
        .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 90.0, 200.0);
        assert!(
            core.views[&view]
                .layout
                .whitespace_presentation()
                .align_indents_to_previous_line
        );
        core.handle(view, CoreEvent::SetLineMode(LineMode::PhysicalSource))
            .unwrap();
        keys(&mut core, view, "$axy");
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        let checkpoints = core.views[&view].long_line_checkpoints.len();
        assert!(checkpoints >= 3);
        let jobs = core.next_layout_job.unwrap();
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        assert_caret_visible(&core, view);
        assert!(
            core.next_layout_job.unwrap() - jobs <= 3,
            "undo resumes before the change instead of wrapping the line again"
        );
        assert!(core.views[&view].long_line_checkpoints.len() >= checkpoints - 1);
    }
}

/// Joined regions must share one view configuration. Preparing the next
/// region polls syntax, which can publish a new presentation and leave the
/// earlier region stale. Fail the attempt so the bounded layout retry lays
/// the viewport out again under the new configuration.
fn require_joinable_configuration(
    candidate: &LayoutJobCandidate,
    preceding: &crate::layout::RegionalLayoutSnapshot,
) -> Result<(), CoreError> {
    let current = candidate.regional_snapshot().configuration_generation();
    if preceding.configuration_generation() != current {
        return Err(LayoutJobInstallRejection::StaleConfiguration {
            expected: current,
            actual: preceding.configuration_generation(),
        }
        .into());
    }
    Ok(())
}
