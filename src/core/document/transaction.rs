//! Revision-bound document requests and two-phase model transactions.
//!
//! Preparation performs every fallible reverse-projection, encoding, and
//! verification step against immutable document state.  A prepared value owns
//! the candidate state needed for publication.  Commit only rechecks the
//! captured model preconditions and installs that already-verified candidate.

#[path = "clear_content.rs"]
mod clear_content;
#[path = "clipboard_fragment.rs"]
mod clipboard_fragment;
#[path = "fragments.rs"]
mod fragments;
pub use clipboard_fragment::{tabular_table_cells, ClipboardFragment, TableClipboardCell};
#[path = "edit_translation.rs"]
mod edit_translation;
#[path = "input_context.rs"]
mod input_context;
#[path = "list_indent.rs"]
mod list_indent;
#[path = "list_paragraph_indent.rs"]
mod list_paragraph_indent;
#[path = "markdown_block_styles.rs"]
mod markdown_block_styles;
#[path = "markdown_code_style.rs"]
mod markdown_code_style;
#[path = "markdown_code_language.rs"]
mod markdown_code_language;
#[path = "markdown_code_exit.rs"]
mod markdown_code_exit;
#[path = "markdown_table_exit.rs"]
mod markdown_table_exit;
#[path = "markdown_front_matter_edit.rs"]
mod markdown_front_matter_edit;
#[path = "markdown_gfm_edit.rs"]
mod markdown_gfm_edit;
#[path = "markdown_reference_edit.rs"]
mod markdown_reference_edit;
#[path = "markdown_reflow_transaction.rs"]
mod markdown_reflow_transaction;
#[path = "markdown_reflow_columns.rs"]
mod markdown_reflow_columns;
#[path = "markdown_table_edit.rs"]
mod markdown_table_edit;
#[path = "html_table_edit.rs"]
mod html_table_edit;
#[path = "html_table_join.rs"]
mod html_table_join;
#[path = "html_table_break.rs"]
mod html_table_break;
#[path = "markdown_table_projection.rs"]
mod markdown_table_projection;
#[path = "markdown_paragraph_projection.rs"]
mod markdown_paragraph_projection;
#[path = "markdown_html_edit.rs"]
mod markdown_html_edit;
#[path = "markdown_indented_edit.rs"]
mod markdown_indented_edit;
#[path = "markdown_tasks.rs"]
mod markdown_tasks;
#[path = "markdown_list_edit.rs"]
mod markdown_list_edit;
#[path = "markdown_list_structure.rs"]
mod markdown_list_structure;
#[path = "markdown_numbering.rs"]
mod markdown_numbering;
#[path = "markdown_paste.rs"]
mod markdown_paste;
#[path = "markdown_quote_edit.rs"]
mod markdown_quote_edit;
#[path = "markdown_alerts.rs"]
mod markdown_alerts;
#[path = "markdown_split.rs"]
mod markdown_split;
#[path = "markdown_edit_spelling.rs"]
mod markdown_edit_spelling;
use markdown_edit_spelling::BracketEscapes;
#[path = "markdown_reflow.rs"]
mod markdown_reflow;
#[path = "markdown_typing.rs"]
mod markdown_typing;
#[path = "markdown_autodetect.rs"]
mod markdown_autodetect;
#[path = "comment_style.rs"]
mod comment_style;
#[path = "named_character.rs"]
mod named_character;
#[path = "paragraph_insertion.rs"]
mod paragraph_insertion;
#[path = "paragraph_keys.rs"]
mod paragraph_keys;
#[path = "replacement.rs"]
mod replacement;
#[path = "structural_style.rs"]
mod structural_style;
#[path = "strikethrough.rs"]
mod strikethrough;
#[path = "inline_properties.rs"]
mod inline_properties;
pub(crate) use inline_properties::resolved_inline_boolean;
#[path = "typing.rs"]
mod typing;
#[path = "source_typing.rs"]
mod source_typing;
#[path = "addressed_lines.rs"]
mod addressed_lines;
#[path = "source_transforms.rs"]
mod source_transforms;
pub use source_transforms::{rot13, PhysicalSourceTransform};
#[path = "candidate.rs"]
pub(super) mod candidate;
pub use candidate::{
    trace_candidate_strategies, verify_regional_candidates, CandidateEvent, CandidateOutcome,
    CandidateStrategy, ShadowMismatch,
};
use candidate::{Attempt, CandidateStrategy as Strategy};
pub use fragments::{FragmentEdit, ReplacementFragment};
pub(crate) use replacement::RecordedReplacement;
pub(super) use replacement::PatchComposition;

use super::edit_boundary::InsertionKind;
use super::formatted_text::{FormattedTextSpliceStats, LogicalGraphemeSnapshot};
use super::line_endings::{detect, normalize, normalize_literal};
use super::projection::{
    escape_markdown_insert, escape_markdown_insert_in_encoding, escape_markdown_prose_in_encoding,
    project, project_band, splice_line_local_projection,
};
use super::source_line_index::SourceHardLineSpliceStats;
use super::transfer::{self, HardLineTransfer};
use super::{
    SourcePoint,
    build_state_from_decoded, ranges_overlap, spell_logical_breaks, Association, BlockProperties,
    BoundaryAffinity, CharacterProperties, ConfigurationStyleIntent, DeletionRecovery, Document,
    DocumentError, DocumentId, DocumentState, DocumentStyleAssignment, FileFormat,
    FileFormatOrigin, Format, FormattedDocument, FormattedPayloadEdit, FormattedPayloadEditRequest,
    FormattedTextPayload, FormattedTextTree, HistoryChangeNumber, HistoryError, HistoryLocation,
    HistoryNavigation, HistoryNodeId, HistoryRestoration, HistoryRestorationSnapshot,
    HistorySemanticChangeKind, HistorySourcePatch, HistoryTransactionSummary, MappingOutcome,
    PositionError,
    PositionMap, Revision, SemanticInlineStyle, SourcePartId, Splice, StyleApplication,
    StyleDefinitionEdit, StyleError, StyleId, StyleInvalidationEffect,
    StyleProperty, StyleSheet, StyleSheetRevision, StyleSpan, TextEdit,
    TextRange, UnsupportedEditReason,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// A model-level history request, independent of Vim command spelling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryNavigationRequest {
    Undo,
    Redo,
    SelectNode(HistoryNodeId),
    SelectChange(HistoryChangeNumber),
}

/// A persisted-content style intention. These are deliberately representable
/// even when an adapter cannot translate them, so capability failures are
/// typed and non-destructive instead of silently creating a sidecar.
#[derive(Clone, Debug, PartialEq)]
pub enum PersistedStyleIntent {
    AssignBlockStyle {
        range: TextRange,
        style: StyleId,
    },
    AssignCharacterStyle {
        range: TextRange,
        style: StyleId,
    },
}

/// Typed model-level style operation bound to one exact document revision.
/// Configuration is a distinct authority from source-backed content styling.
#[derive(Clone, Debug, PartialEq)]
pub enum StyleModelIntent {
    Persisted(PersistedStyleIntent),
    Configuration(ConfigurationStyleIntent),
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleModelRequest {
    document: DocumentId,
    revision: Revision,
    intent: StyleModelIntent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StylePropertyTarget {
    DocumentCanvas,
    Character,
}

/// Structured style-specific failure retained under one model-transaction
/// error arm so general coordinators need not understand adapter policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StyleTransactionError {
    Definition(StyleError),
    Unsupported {
        format: Format,
        reason: UnsupportedEditReason,
    },
    InvalidPropertyTarget {
        property: StyleProperty,
        target: StylePropertyTarget,
    },
}

impl StyleModelRequest {
    pub fn new(document: DocumentId, revision: Revision, intent: StyleModelIntent) -> Self {
        Self {
            document,
            revision,
            intent,
        }
    }

    pub fn document(&self) -> DocumentId {
        self.document
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn intent(&self) -> &StyleModelIntent {
        &self.intent
    }
}

/// A typed model operation bound to one exact document revision.
///
/// The numeric ranges in edit variants are interpreted only in the formatted
/// snapshot named by `document` and `revision`.  Preparation rejects a request
/// rather than silently rebasing it to the current state.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelRequest {
    SetInlineProperty { document: DocumentId, revision: Revision, range: Range<usize>, property: StyleProperty, enabled: bool },
    SetStrikethrough {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        enabled: bool,
    },
    ApplyFragmentEdits {
        document: DocumentId,
        revision: Revision,
        edits: Vec<FragmentEdit>,
    },
    ReplacePhysicalSource {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        replacement: String,
    },
    InsertAtSource {
        document: DocumentId,
        revision: Revision,
        at: SourcePoint,
        payload: FormattedTextPayload,
    },
    ApplyPhysicalSourcePatches {
        document: DocumentId,
        revision: Revision,
        patches: Vec<SourcePatch>,
    },
    /// Exact source patches for a move, with the original bytes that retain
    /// their identity and their first byte in the resulting source snapshot.
    MovePhysicalSource {
        document: DocumentId,
        revision: Revision,
        patches: Vec<SourcePatch>,
        source: Range<usize>,
        destination: usize,
    },
    ReorderPhysicalSource {
        document: DocumentId,
        revision: Revision,
        patches: Vec<SourcePatch>,
        relocations: Vec<(Range<usize>, usize)>,
    },
    DeleteAddressedLines {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        source: Range<usize>,
        physical_start: bool,
        physical_end: bool,
    },
    TransformPhysicalSource {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        transform: PhysicalSourceTransform,
    },
    ApplyTextEdits {
        document: DocumentId,
        revision: Revision,
        edits: Vec<TextEdit>,
    },
    /// Requested whole rows, before any supporting removal of the preceding
    /// separator at EOF. Distinct from deleting characters or joining owners.
    DeleteLines {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        /// At EOF the separator before an empty cell and the cell itself
        /// have the same end offset. Which row did the selection end on?
        last_visual_row: Option<usize>,
    },
    /// Remove all content and its enclosing formatting scopes, retaining the
    /// source format's document envelope and metadata.
    ClearDocumentContent {
        document: DocumentId,
        revision: Revision,
    },
    SetSemanticStyle {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
    },
    SetListStyle {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        style: Option<super::ListStyle>,
    },
    SetBlockQuote {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        enabled: bool,
    },
    /// Make the selection a GitHub alert of `kind`, or a plain quote.
    SetAlert {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        kind: Option<super::AlertKind>,
    },
    ToggleCheckbox { document: DocumentId, revision: Revision, at: usize, block_id: u64 },
    IndentList {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        unindent: bool,
    },
    /// Move the paragraph starting at `at` into the list before it, or lift
    /// a continuation paragraph out of every list.
    IndentListParagraph {
        document: DocumentId,
        revision: Revision,
        at: usize,
        unindent: bool,
    },
    SetParagraphStyle {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        style: StyleId,
    },
    AssignNamedStyle {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        namespace: super::StyleNamespace,
        style: StyleId,
    },
    ContinueList {
        document: DocumentId,
        revision: Revision,
        at: usize,
    },
    /// Give an empty item's remaining paragraphs and child lists to its previous sibling.
    JoinEmptyListItem {
        document: DocumentId,
        revision: Revision,
        at: usize,
    },
    /// Replace two trailing empty code lines with a paragraph after the block.
    ExitCodeBlock {
        document: DocumentId,
        revision: Revision,
        at: usize,
    },
    /// Open a paragraph after a table's last row, removing that row when
    /// `remove_empty_row` (Enter on an empty final row).
    ExitTable {
        document: DocumentId,
        revision: Revision,
        at: usize,
        remove_empty_row: bool,
    },
    /// Split a paragraph while retaining its Markdown list-item owner.
    InsertListParagraph {
        document: DocumentId,
        revision: Revision,
        at: usize,
        affinity: BoundaryAffinity,
    },
    InsertHardBreak {
        document: DocumentId,
        revision: Revision,
        at: usize,
        affinity: BoundaryAffinity,
    },
    /// Open a paragraph at a line boundary, using the originating paragraph's
    /// following style. Literal formats insert a literal line.
    OpenLine {
        document: DocumentId,
        revision: Revision,
        at: usize,
        origin: usize,
        after: bool,
    },
    SetFileFormat {
        document: DocumentId,
        revision: Revision,
        target: FileFormat,
    },

    /// Reproject the same physical source in another supported view format.
    SetViewFormat {
        document: DocumentId,
        revision: Revision,
        target: Format,
    },
    /// Explicitly transcode the source, preserving decoded syntax and content.
    SetEncoding {
        document: DocumentId,
        revision: Revision,
        target: super::Encoding,
    },
    /// Explicitly change BOM presence without changing visible content.
    SetBomPolicy {
        document: DocumentId,
        revision: Revision,
        policy: super::BomPolicy,
    },
    /// Reorder a nonempty hard-line span, optionally removing duplicates.
    /// `order` contains distinct pre-edit ordinals inside `source_lines`.
    ReorderHardLines {
        document: DocumentId,
        revision: Revision,
        source_lines: Range<usize>,
        order: Vec<usize>,
    },
    TransferHardLines {
        document: DocumentId,
        revision: Revision,
        operation: HardLineTransfer,
        /// Non-empty, half-open zero-based authoritative hard-line ordinals.
        source_lines: Range<usize>,
        /// Insertion gap in the pre-transaction hard-line order. Valid gaps
        /// are `0..=line_count`.
        destination: usize,
    },
    NavigateHistory {
        document: DocumentId,
        revision: Revision,
        navigation: HistoryNavigationRequest,
    },
}

impl ModelRequest {
    pub fn document(&self) -> DocumentId {
        match self {
            Self::SetStrikethrough { document, .. } | Self::SetInlineProperty { document, .. } => *document,
            Self::ReplacePhysicalSource { document, .. } | Self::ApplyPhysicalSourcePatches { document, .. } | Self::MovePhysicalSource { document, .. } | Self::ReorderPhysicalSource { document, .. } | Self::DeleteAddressedLines { document, .. } | Self::TransformPhysicalSource { document, .. } | Self::InsertAtSource { document, .. } => *document,
            Self::ApplyFragmentEdits { document, .. }
            | Self::ApplyTextEdits { document, .. }
            | Self::DeleteLines { document, .. }
            | Self::ClearDocumentContent { document, .. }
            | Self::SetSemanticStyle { document, .. }
            | Self::SetListStyle { document, .. }
            | Self::SetBlockQuote { document, .. }
            | Self::SetAlert { document, .. }
            | Self::ToggleCheckbox { document, .. }
            | Self::IndentList { document, .. }
            | Self::IndentListParagraph { document, .. }
            | Self::SetParagraphStyle { document, .. }
            | Self::AssignNamedStyle { document, .. }
            | Self::ContinueList { document, .. }
            | Self::JoinEmptyListItem { document, .. }
            | Self::ExitCodeBlock { document, .. }
            | Self::ExitTable { document, .. }
            | Self::InsertListParagraph { document, .. }
            | Self::InsertHardBreak { document, .. }
            | Self::OpenLine { document, .. }
            | Self::SetFileFormat { document, .. }
            | Self::SetViewFormat { document, .. }
            | Self::SetEncoding { document, .. }
            | Self::SetBomPolicy { document, .. }
            | Self::ReorderHardLines { document, .. }
            | Self::TransferHardLines { document, .. }
            | Self::NavigateHistory { document, .. } => *document,
        }
    }

    pub fn revision(&self) -> Revision {
        match self {
            Self::SetStrikethrough { revision, .. } | Self::SetInlineProperty { revision, .. } => *revision,
            Self::ReplacePhysicalSource { revision, .. } | Self::ApplyPhysicalSourcePatches { revision, .. } | Self::MovePhysicalSource { revision, .. } | Self::ReorderPhysicalSource { revision, .. } | Self::DeleteAddressedLines { revision, .. } | Self::TransformPhysicalSource { revision, .. } | Self::InsertAtSource { revision, .. } => *revision,
            Self::ApplyFragmentEdits { revision, .. }
            | Self::ApplyTextEdits { revision, .. }
            | Self::DeleteLines { revision, .. }
            | Self::ClearDocumentContent { revision, .. }
            | Self::SetSemanticStyle { revision, .. }
            | Self::SetListStyle { revision, .. }
            | Self::SetBlockQuote { revision, .. }
            | Self::SetAlert { revision, .. }
            | Self::ToggleCheckbox { revision, .. }
            | Self::IndentList { revision, .. }
            | Self::IndentListParagraph { revision, .. }
            | Self::SetParagraphStyle { revision, .. }
            | Self::AssignNamedStyle { revision, .. }
            | Self::ContinueList { revision, .. }
            | Self::JoinEmptyListItem { revision, .. }
            | Self::ExitCodeBlock { revision, .. }
            | Self::ExitTable { revision, .. }
            | Self::InsertListParagraph { revision, .. }
            | Self::InsertHardBreak { revision, .. }
            | Self::OpenLine { revision, .. }
            | Self::SetFileFormat { revision, .. }
            | Self::SetViewFormat { revision, .. }
            | Self::SetEncoding { revision, .. }
            | Self::SetBomPolicy { revision, .. }
            | Self::ReorderHardLines { revision, .. }
            | Self::TransferHardLines { revision, .. }
            | Self::NavigateHistory { revision, .. } => *revision,
        }
    }
}

/// The model-level reason for a source transition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelChangeKind {
    TextEdits,
    SemanticStyle,
    ConfigurationStyle,
    FileFormat,
    HardLineTransfer,
    SourceMetadata,
    HistoryNavigation,
    /// The same source shown through another projection; not an edit.
    Presentation,
    NoOp,
}

/// Exact style dependency and invalidation information for one prepared
/// configuration transaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StyleChangeSummary {
    before_revision: StyleSheetRevision,
    after_revision: StyleSheetRevision,
    changed_properties: BTreeSet<StyleProperty>,
    invalidation_effects: BTreeSet<StyleInvalidationEffect>,
    affected_block_styles: Vec<StyleId>,
    affected_character_styles: Vec<StyleId>,
    affected_ranges: Vec<Range<usize>>,
}

impl StyleChangeSummary {
    pub fn before_revision(&self) -> StyleSheetRevision {
        self.before_revision
    }

    pub fn after_revision(&self) -> StyleSheetRevision {
        self.after_revision
    }

    pub fn changed_properties(&self) -> &BTreeSet<StyleProperty> {
        &self.changed_properties
    }

    pub fn invalidation_effects(&self) -> &BTreeSet<StyleInvalidationEffect> {
        &self.invalidation_effects
    }

    pub fn affected_block_styles(&self) -> &[StyleId] {
        &self.affected_block_styles
    }

    pub fn affected_character_styles(&self) -> &[StyleId] {
        &self.affected_character_styles
    }

    pub fn affected_ranges(&self) -> &[Range<usize>] {
        &self.affected_ranges
    }
}

/// How much projection and persistent candidate-construction work was
/// performed while preparing a model transaction.
///
/// The scope describes decode/normalize/format-projection work. The associated
/// statistics also expose persistent text, projection-index, and source-line
/// maintenance so a regional transaction cannot hide a document-wide rebuild.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ProjectionWorkScope {
    #[default]
    None,
    RegionalHardLines,
    FullDocument,
}

/// Auditable transformation work performed for one prepared candidate.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ProjectionWorkStatistics {
    scope: ProjectionWorkScope,
    source_decode_passes: usize,
    decoded_source_bytes: usize,
    projected_formatted_bytes: usize,
    projected_hard_lines: usize,
    source_hard_line_records_rebuilt: usize,
    formatted_text_nodes_visited: usize,
    formatted_text_nodes_copied: usize,
    formatted_text_leaves_copied: usize,
    range_index_nodes_visited: usize,
    range_index_nodes_copied: usize,
    range_index_leaves_copied: usize,
    range_index_records_copied: usize,
    source_hard_line_nodes_visited: usize,
    source_hard_line_nodes_copied: usize,
    source_hard_line_leaves_copied: usize,
    source_hard_line_records_copied: usize,
    full_text_bytes_materialized: usize,
}

impl ProjectionWorkStatistics {
    const fn none() -> Self {
        Self {
            scope: ProjectionWorkScope::None,
            source_decode_passes: 0,
            decoded_source_bytes: 0,
            projected_formatted_bytes: 0,
            projected_hard_lines: 0,
            source_hard_line_records_rebuilt: 0,
            formatted_text_nodes_visited: 0,
            formatted_text_nodes_copied: 0,
            formatted_text_leaves_copied: 0,
            range_index_nodes_visited: 0,
            range_index_nodes_copied: 0,
            range_index_leaves_copied: 0,
            range_index_records_copied: 0,
            source_hard_line_nodes_visited: 0,
            source_hard_line_nodes_copied: 0,
            source_hard_line_leaves_copied: 0,
            source_hard_line_records_copied: 0,
            full_text_bytes_materialized: 0,
        }
    }

    fn regional(
        decoded_source_bytes: usize,
        projected_formatted_bytes: usize,
        projected_hard_lines: usize,
        text: FormattedTextSpliceStats,
        ranges: super::projection::ProjectionSpliceStatistics,
        source_lines: SourceHardLineSpliceStats,
    ) -> Self {
        super::work_statistics::record(|stats| {
            stats.regional_projection_candidates += 1;
            stats.projected_formatted_bytes += projected_formatted_bytes;
            stats.projection_persistent_nodes_visited += text.nodes_visited
                + ranges.range_index_nodes_visited()
                + source_lines.nodes_visited;
            stats.projection_persistent_nodes_copied +=
                text.nodes_copied + ranges.range_index_nodes_copied() + source_lines.nodes_copied;
        });
        Self {
            scope: ProjectionWorkScope::RegionalHardLines,
            source_decode_passes: 1,
            decoded_source_bytes,
            projected_formatted_bytes,
            projected_hard_lines,
            source_hard_line_records_rebuilt: projected_hard_lines,
            formatted_text_nodes_visited: text.nodes_visited,
            formatted_text_nodes_copied: text.nodes_copied,
            formatted_text_leaves_copied: text.leaves_copied,
            range_index_nodes_visited: ranges.range_index_nodes_visited(),
            range_index_nodes_copied: ranges.range_index_nodes_copied(),
            range_index_leaves_copied: ranges.range_index_leaves_copied(),
            range_index_records_copied: ranges.range_index_records_copied(),
            source_hard_line_nodes_visited: source_lines.nodes_visited,
            source_hard_line_nodes_copied: source_lines.nodes_copied,
            source_hard_line_leaves_copied: source_lines.leaves_copied,
            source_hard_line_records_copied: source_lines.records_copied,
            full_text_bytes_materialized: 0,
        }
    }

    fn full(candidate: &DocumentState) -> Self {
        super::work_statistics::record(|stats| {
            stats.full_projection_candidates += 1;

            stats.projected_formatted_bytes += candidate.projection.text_tree().byte_len();
            stats.formatted_full_materialized_bytes += candidate.projection.text_tree().byte_len();
        });
        Self {
            scope: ProjectionWorkScope::FullDocument,
            source_decode_passes: 1,
            // Detection and state construction consume one shared decoded
            // value, so a complete candidate performs one decoder pass.
            decoded_source_bytes: candidate.source.len(),
            projected_formatted_bytes: candidate.projection.text().len(),
            projected_hard_lines: candidate.projection.hard_line_count(),
            source_hard_line_records_rebuilt: candidate.projection.hard_line_count(),
            formatted_text_nodes_visited: 0,
            formatted_text_nodes_copied: 0,
            formatted_text_leaves_copied: 0,
            range_index_nodes_visited: 0,
            range_index_nodes_copied: 0,
            range_index_leaves_copied: 0,
            range_index_records_copied: 0,
            source_hard_line_nodes_visited: 0,
            source_hard_line_nodes_copied: 0,
            source_hard_line_leaves_copied: 0,
            source_hard_line_records_copied: candidate.projection.hard_line_count(),
            full_text_bytes_materialized: candidate.projection.text().len(),
        }
    }

    pub fn scope(self) -> ProjectionWorkScope {
        self.scope
    }

    /// Complete or regional decoder invocations used to build this candidate.
    pub fn source_decode_passes(self) -> usize {
        self.source_decode_passes
    }

    pub fn decoded_source_bytes(self) -> usize {
        self.decoded_source_bytes
    }

    pub fn projected_formatted_bytes(self) -> usize {
        self.projected_formatted_bytes
    }

    pub fn projected_hard_lines(self) -> usize {
        self.projected_hard_lines
    }

    /// Number of source hard-line extent records rebuilt. Untouched suffix
    /// offsets move through persistent prefix-sum aggregates and are not
    /// included here because they are neither visited nor copied.
    pub fn source_hard_line_records_rebuilt(self) -> usize {
        self.source_hard_line_records_rebuilt
    }

    pub fn persistent_nodes_visited(self) -> usize {
        self.formatted_text_nodes_visited
            .saturating_add(self.range_index_nodes_visited)
            .saturating_add(self.source_hard_line_nodes_visited)
    }

    pub fn persistent_nodes_copied(self) -> usize {
        self.formatted_text_nodes_copied
            .saturating_add(self.range_index_nodes_copied)
            .saturating_add(self.source_hard_line_nodes_copied)
    }

    pub fn persistent_records_copied(self) -> usize {
        self.range_index_records_copied
            .saturating_add(self.source_hard_line_records_copied)
    }

    pub fn formatted_text_leaves_copied(self) -> usize {
        self.formatted_text_leaves_copied
    }

    pub fn persistent_leaves_copied(self) -> usize {
        self.formatted_text_leaves_copied
            .saturating_add(self.range_index_leaves_copied)
            .saturating_add(self.source_hard_line_leaves_copied)
    }

    /// Complete formatted bytes flattened solely to verify/build a candidate.
    /// Regional transactions keep this at zero.
    pub fn full_text_bytes_materialized(self) -> usize {
        self.full_text_bytes_materialized
    }

    fn accumulate(&mut self, other: Self) {
        self.scope = match (self.scope, other.scope) {
            (ProjectionWorkScope::FullDocument, _) | (_, ProjectionWorkScope::FullDocument) => {
                ProjectionWorkScope::FullDocument
            }
            (ProjectionWorkScope::RegionalHardLines, _)
            | (_, ProjectionWorkScope::RegionalHardLines) => ProjectionWorkScope::RegionalHardLines,
            _ => ProjectionWorkScope::None,
        };
        macro_rules! sum { ($($field:ident),+ $(,)?) => { $(self.$field = self.$field.saturating_add(other.$field);)+ }; }
        sum!(
            source_decode_passes,
            decoded_source_bytes,
            projected_formatted_bytes,
            projected_hard_lines,
            source_hard_line_records_rebuilt,
            formatted_text_nodes_visited,
            formatted_text_nodes_copied,
            formatted_text_leaves_copied,
            range_index_nodes_visited,
            range_index_nodes_copied,
            range_index_leaves_copied,
            range_index_records_copied,
            source_hard_line_nodes_visited,
            source_hard_line_nodes_copied,
            source_hard_line_leaves_copied,
            source_hard_line_records_copied,
            full_text_bytes_materialized
        );
    }
}

/// One exact patch in the pre-transaction primary source part.
///
/// Patches in a summary are sorted, non-overlapping, and all use coordinates
/// from the same before snapshot. Applying them in reverse order reproduces the
/// candidate source bytes. The replacement is retained because lengths alone
/// are insufficient for auditing a lossless source transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourcePatch {
    part: SourcePartId,
    range: Range<usize>,
    replacement: Vec<u8>,
}

impl SourcePatch {
    pub fn primary(range: Range<usize>, replacement: Vec<u8>) -> Self {
        Self {
            part: SourcePartId::PRIMARY,
            range,
            replacement,
        }
    }

    pub fn part(&self) -> SourcePartId {
        self.part
    }

    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    pub fn replacement(&self) -> &[u8] {
        &self.replacement
    }
}

/// Exact invalidation/audit information produced during preparation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelChangeSummary {
    kind: ModelChangeKind,
    source_patches: Vec<SourcePatch>,
    formatted_splices: Vec<Splice>,
    projection_work: ProjectionWorkStatistics,
    style_change: Option<StyleChangeSummary>,
    conversion_warnings: Vec<super::ConversionWarning>,
}

impl ModelChangeSummary {
    pub fn conversion_warnings(&self) -> &[super::ConversionWarning] {
        &self.conversion_warnings
    }

    pub fn kind(&self) -> ModelChangeKind {
        self.kind
    }

    /// Where an authored replacement for `source` actually begins. An
    /// insertion that absorbed hidden blank-line whitespace begins at that
    /// line instead.
    pub(crate) fn authored_source_start(&self, source: &Range<usize>, replacement: &[u8]) -> usize {
        self.source_patches.iter()
            .find(|patch| source.is_empty() && patch.replacement == replacement
                && patch.range.start <= source.start && source.start <= patch.range.end)
            .map_or(source.start, |patch| patch.range.start)
    }

    pub fn source_patches(&self) -> &[SourcePatch] {
        &self.source_patches
    }

    /// Exact, discontiguous formatted changes in before-snapshot coordinates.
    ///
    /// These are deliberately not reduced to a common-prefix/common-suffix
    /// replacement: unchanged content between edits must retain its identity.
    pub fn formatted_splices(&self) -> &[Splice] {
        &self.formatted_splices
    }

    pub fn projection_work(&self) -> ProjectionWorkStatistics {
        self.projection_work
    }

    pub fn style_change(&self) -> Option<&StyleChangeSummary> {
        self.style_change.as_ref()
    }
}

fn history_semantic_kind(kind: ModelChangeKind) -> Option<HistorySemanticChangeKind> {
    match kind {
        ModelChangeKind::TextEdits => Some(HistorySemanticChangeKind::Text),
        ModelChangeKind::SemanticStyle => Some(HistorySemanticChangeKind::Style),
        ModelChangeKind::ConfigurationStyle => Some(HistorySemanticChangeKind::Style),
        ModelChangeKind::FileFormat => Some(HistorySemanticChangeKind::FileFormat),
        ModelChangeKind::HardLineTransfer => Some(HistorySemanticChangeKind::HardLineTransfer),
        ModelChangeKind::SourceMetadata => Some(HistorySemanticChangeKind::SourceMetadata),
        ModelChangeKind::HistoryNavigation | ModelChangeKind::Presentation | ModelChangeKind::NoOp => None,
    }
}

fn history_transaction_summary(
    before_revision: Revision,
    after_revision: Revision,
    summary: &ModelChangeSummary,
    layout_invalidation: Option<Range<usize>>,
) -> Option<HistoryTransactionSummary> {
    let semantic = history_semantic_kind(summary.kind)?;
    let source_patches = summary
        .source_patches
        .iter()
        .map(|patch| HistorySourcePatch::new(patch.part(), patch.range(), patch.replacement()))
        .collect();
    Some(HistoryTransactionSummary::new(
        before_revision,
        after_revision,
        semantic,
        source_patches,
        summary.formatted_splices.clone(),
        layout_invalidation,
    ))
}

pub(super) enum PreparedPublication {
    NoOp,
    State(DocumentState),
    /// Move to a history node; `state` is the live lineage's projection
    /// there, cached or followed from the current one.
    History { target: HistoryNodeId, state: std::sync::Arc<DocumentState> },
    /// Replace the live lineage at the current history node, for example to
    /// show Preview instead of Literal. No history node or source change.
    Lineage(std::sync::Arc<DocumentState>),
}

struct CandidateVerification<'a> {
    expected_text: String,
    expected_hard_breaks: Option<&'a [usize]>,
    mismatch_error: DocumentError,
}

const MAX_LINE_LOCAL_PROJECTION_HARD_LINES: usize = 64;
// Literal edits only need bounded encoding/line-ending context around the
// changed text. Hard lines themselves are not a safe allocation bound.
const LITERAL_EDIT_CONTEXT_BYTES: usize = 4096;

struct LineLocalProjectionRegion {
    hard_lines: Range<usize>,
    source_lines: Range<usize>,
    old_formatted: Range<usize>,
    old_source: Range<usize>,
    retained_separator: Option<Range<usize>>,
}

struct TextEditCandidate {
    state: DocumentState,
    work: ProjectionWorkStatistics,
    reprojected_region: Option<(Range<usize>, Range<usize>)>,
    block_ids_already_reconciled: bool,
    next_projected_block_id: u64,
}

/// Protect block syntax at the start of every line after the first in a
/// multiline formatted insertion. The first line's context comes from its
/// source prefix in `escape_markdown_source_text`.
/// How a removed code span's shown text is spelled as prose.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeRemovalSpelling {
    /// Escapes the local simplifier cannot prove unnecessary.
    Simplified,
    /// As `Simplified`, with every bracket escaped: a definition outside the
    /// simplifier's paragraph can resolve a label.
    SimplifiedBrackets,
    /// Every Markdown punctuation character escaped.
    Escaped,
}

fn escape_interior_line_starts(text: &str) -> String {
    let mut output = String::with_capacity(text.len() + 8);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
            protect_markdown_line_start(line, &mut output);
        } else {
            output.push_str(line);
        }
    }
    output
}

/// Append already-escaped prose that begins a Markdown line, protecting what
/// a line start would reinterpret: list and setext markers, ordered-list
/// punctuation, and leading whitespace, which a paragraph start strips (or,
/// from four columns, turns into indented code).
fn protect_markdown_line_start(line: &str, output: &mut String) {
    let whitespace = line.len() - line.trim_start_matches([' ', '\t']).len();
    let (leading, body) = line.split_at(whitespace);
    for byte in leading.bytes() {
        output.push_str(if byte == b' ' { "&#32;" } else { "&#9;" });
    }
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    if body.starts_with(['-', '+', '=']) {
        output.push('\\');
        output.push_str(body);
    } else if (1..=9).contains(&digits) && matches!(body.as_bytes().get(digits), Some(b'.' | b')')) {
        output.push_str(&body[..digits]);
        output.push('\\');
        output.push_str(&body[digits..]);
    } else {
        output.push_str(body);
    }
}

/// Opaque, verified candidate returned by [`Document::prepare_model_request`].
///
/// A prepared transaction is intentionally not cloneable. Consuming it at
/// commit prevents accidental double publication.
pub struct PreparedModelTransaction {
    document: DocumentId,
    before_revision: Revision,
    pub(super) after_revision: Revision,
    expected_next_revision: u64,
    expected_next_projected_block_id: u64,
    pub(super) next_projected_block_id_after: u64,
    expected_history: HistoryLocation,
    expected_edit_group_depth: usize,
    expected_edit_group_generation: u64,
    /// Explicit destination of the invoking caret when an edit creates
    /// several possible owners at the original visible boundary.
    pub(crate) insertion_caret: Option<usize>,
    pub(super) summary: ModelChangeSummary,
    pub(super) text_position_map: PositionMap,
    /// Exact presentation dependency of a verified source-only mutation whose
    /// visible text and paragraph topology are unchanged.
    pub(super) layout_invalidation: Option<Range<usize>>,
    /// Exact old/new projection windows; outside these windows the regional
    /// splice retains the original semantic records with rebased coordinates.
    /// Absent for complete reparses and candidates without that proof.
    reprojected_region: Option<(Range<usize>, Range<usize>)>,
    planned_history_navigation: Option<HistoryNavigation>,
    pub(super) publication: PreparedPublication,
}

impl fmt::Debug for PreparedModelTransaction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedModelTransaction")
            .field("document", &self.document)
            .field("before_revision", &self.before_revision)
            .field("after_revision", &self.after_revision)
            .field(
                "expected_next_projected_block_id",
                &self.expected_next_projected_block_id,
            )
            .field(
                "next_projected_block_id_after",
                &self.next_projected_block_id_after,
            )
            .field("summary", &self.summary)
            .field("text_position_map", &self.text_position_map)
            .field(
                "planned_history_navigation",
                &self.planned_history_navigation,
            )
            .field("is_no_op", &self.is_no_op())
            .finish_non_exhaustive()
    }
}

impl PreparedModelTransaction {
    pub fn document(&self) -> DocumentId {
        self.document
    }

    pub fn before_revision(&self) -> Revision {
        self.before_revision
    }

    pub fn after_revision(&self) -> Revision {
        self.after_revision
    }

    pub fn summary(&self) -> &ModelChangeSummary {
        &self.summary
    }

    /// A precise map from the formatted before snapshot to the candidate.
    pub fn text_position_map(&self) -> &PositionMap {
        &self.text_position_map
    }

    pub fn planned_history_navigation(&self) -> Option<HistoryNavigation> {
        self.planned_history_navigation
    }

    pub fn is_no_op(&self) -> bool {
        matches!(self.publication, PreparedPublication::NoOp)
    }
}

/// Result published after a prepared candidate is installed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommittedModelTransaction {
    before_revision: Revision,
    after_revision: Revision,
    summary: ModelChangeSummary,
    text_position_map: PositionMap,
    history_navigation: Option<HistoryNavigation>,
}

impl CommittedModelTransaction {
    pub fn before_revision(&self) -> Revision {
        self.before_revision
    }

    pub fn after_revision(&self) -> Revision {
        self.after_revision
    }

    pub fn summary(&self) -> &ModelChangeSummary {
        &self.summary
    }

    pub fn text_position_map(&self) -> &PositionMap {
        &self.text_position_map
    }

    pub fn history_navigation(&self) -> Option<HistoryNavigation> {
        self.history_navigation
    }
}

/// Structured failure from preparation or publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelTransactionError {
    Document(DocumentError),
    Position(PositionError),
    History(HistoryError),
    Style(StyleTransactionError),
    WrongDocument {
        expected: DocumentId,
        actual: DocumentId,
    },
    StaleRevision {
        expected: Revision,
        actual: Revision,
    },
    /// The current snapshot returned to the same revision through history, or
    /// non-source transaction state changed after preparation.
    StaleDocumentState,
    RevisionExhausted,
}

impl fmt::Display for ModelTransactionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Document(error) => error.fmt(formatter),
            Self::Position(error) => error.fmt(formatter),
            Self::History(error) => error.fmt(formatter),
            Self::Style(error) => write!(formatter, "invalid style operation: {error:?}"),
            Self::WrongDocument { expected, actual } => write!(
                formatter,
                "prepared transaction belongs to document {}, expected {}",
                actual.0, expected.0
            ),
            Self::StaleRevision { expected, actual } => write!(
                formatter,
                "prepared transaction expects revision {}, current revision is {}",
                expected.0, actual.0
            ),
            Self::StaleDocumentState => {
                formatter.write_str("document transaction state changed after preparation")
            }
            Self::RevisionExhausted => {
                formatter.write_str("document revision identities exhausted")
            }
        }
    }
}

impl std::error::Error for ModelTransactionError {}

impl From<DocumentError> for ModelTransactionError {
    fn from(error: DocumentError) -> Self {
        Self::Document(error)
    }
}

impl From<PositionError> for ModelTransactionError {
    fn from(error: PositionError) -> Self {
        Self::Position(error)
    }
}

impl From<HistoryError> for ModelTransactionError {
    fn from(error: HistoryError) -> Self {
        Self::History(error)
    }
}

impl From<StyleError> for ModelTransactionError {
    fn from(error: StyleError) -> Self {
        Self::Style(StyleTransactionError::Definition(error))
    }
}

impl Document {
    /// Isolated candidate editing state: share the immutable document snapshot,
    /// but do not inherit UI history groups, position captures or file writes.
    pub(super) fn scratch_document(&self) -> Self {
        super::work_statistics::record(|stats| stats.scratch_documents += 1);
        let live = if self.live().configuration_state.is_some() { std::sync::Arc::new(self.state().clone()) } else { self.live().state.clone() };
        Document {
            id: self.id,
            history: super::history::History::transient(super::lineage::HistoryState::recording(&live)),
            lineages: super::lineage::Lineages::single({
                let mut lineage = super::lineage::LiveLineage::new(live);
                lineage.code_base = self.live().code_base.clone();
                lineage
            }),
            markdown: self.markdown,
            default_presentation: self.default_presentation,
            open_work: self.open_work,
            next_revision: self.next_revision,
            next_projected_block_id: self.next_projected_block_id,
            edit_group_depth: 0,
            edit_group_generation: 0,
            suspended_edit_group: None,
            // Candidates never back a diff base.
            saved_source: None,
            artifact_binding: None,
            pending_artifact_writes: Default::default(),
            next_artifact_write_token: 1,
            next_save_sequence: 1,
            last_successful_save_sequence: 0,
            read_only: false,
            modifiable: true,
            recovered_dirty: false,
            literal_style: self.literal_style,
            focus: self.focus.clone(),
            kind_focus: Default::default(),
            code_sheet: self.code_sheet.clone(),
            code_views: self.code_views,
            configuration: self.configuration.clone(),
            view_format_prefetch: Default::default(),
            reference_cache: Default::default(),
        }
    }

    pub(crate) fn prepared_candidate_document(&self, prepared: &PreparedModelTransaction) -> Result<Document, DocumentError> {
        if prepared.document != self.id() || prepared.before_revision != self.revision() { return Err(DocumentError::VerificationFailed); }
        let mut scratch = self.scratch_document();
        match &prepared.publication {
            PreparedPublication::State(state) => {
                scratch.install_transient_state(state.clone());
            }
            PreparedPublication::History { state, .. } | PreparedPublication::Lineage(state) => {
                scratch.install_transient_state(state.as_ref().clone());
            }
            PreparedPublication::NoOp => {}
        }
        scratch.refresh_code_base();
        Ok(scratch)
    }

    /// Validate a controller boundary in the prepared result before any source
    /// or history state is published. Position maps describe structural shifts;
    /// their numeric result alone does not prove a logical grapheme boundary.
    pub(crate) fn prepared_text_point(
        &self,
        prepared: &PreparedModelTransaction,
        offset: usize,
    ) -> Result<super::TextPoint, DocumentError> {
        if prepared.document != self.id {
            return Err(DocumentError::WrongDocument);
        }
        if prepared.before_revision != self.revision() {
            return Err(DocumentError::WrongSnapshot {
                expected: self.revision(),
                actual: prepared.before_revision,
            });
        }
        let state = match &prepared.publication {
            PreparedPublication::NoOp => self.state(),
            PreparedPublication::State(state) => state,
            PreparedPublication::History { state, .. } | PreparedPublication::Lineage(state) => state.as_ref(),
        };
        let length = state.projection.text_tree().byte_len();
        if offset > length {
            return Err(DocumentError::InvalidRange {
                start: offset,
                end: offset,
                length,
            });
        }
        if !state
            .projection
            .is_logical_grapheme_boundary(offset)
            .map_err(|_| DocumentError::NotGraphemeBoundary(offset))?
        {
            return Err(DocumentError::NotGraphemeBoundary(offset));
        }
        Ok(super::TextPoint {
            document: self.id,
            revision: prepared.after_revision,
            offset,
        })
    }

    /// Structural generators and visible deletions can create an empty
    /// paragraph. Mark the exact spans in their new syntax. Retained
    /// authored spans and their attributes are never disposable.
    pub(super) fn record_structural_placeholders(
        &self, prepared: &mut PreparedModelTransaction,
    ) -> Result<(), DocumentError> {
        let PreparedPublication::State(state) = &mut prepared.publication else { return Ok(()) };
        if !self.format().is_markdown() { return Ok(()); }
        let marker = self.encoding().encode_fragment(super::markdown_quotes::PLACEHOLDER)?;
        let mut delta = 0isize;
        for patch in &prepared.summary.source_patches {
            let start = patch.range.start.checked_add_signed(delta).ok_or(DocumentError::VerificationFailed)?;
            delta += patch.replacement.len() as isize - patch.range.len() as isize;
            for (offset, _) in patch.replacement.windows(marker.len()).enumerate().filter(|(_, bytes)| *bytes == marker) {
                // A composed patch can copy existing syntax. In that case
                // its ownership is ambiguous, so keep it verbatim.
                if patch.range.len() >= marker.len() && self.source_bytes_in(patch.range())?
                    .windows(marker.len()).any(|bytes| bytes == marker) { break; }
                let position = start + offset;
                state.source.record_placeholder(position..position + marker.len());
            }
        }
        Ok(())
    }

    /// Prepare and verify a revision-bound model operation without mutation.
    pub fn prepare_model_request(
        &self,
        request: ModelRequest,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        super::work_statistics::record(|stats| stats.model_requests += 1);
        self.validate_request_target(&request)?;
        if !matches!(request, ModelRequest::SetViewFormat { .. }) {
            self.require_modifiable()?;
        }
        let numbering = self
            .format()
            .is_markdown()
            .then(|| markdown_numbering::scope(&request))
            .flatten();
        let structural_paragraph = matches!(request, ModelRequest::OpenLine { .. }
            | ModelRequest::ContinueList { .. } | ModelRequest::JoinEmptyListItem { .. }
            | ModelRequest::InsertListParagraph { .. }
            | ModelRequest::IndentListParagraph { .. } | ModelRequest::IndentList { .. }
            | ModelRequest::SetListStyle { .. })
            // Backspace exits an empty list item through a paragraph reset.
            || matches!(&request, ModelRequest::SetParagraphStyle { range, .. } if range.is_empty());
        let prepared = match request {
            ModelRequest::ApplyFragmentEdits { edits, .. } => self.prepare_fragment_edits(edits),
            ModelRequest::SetInlineProperty { range, property, enabled, .. } => self.prepare_preserving_autolinks(&range,
                |document| document.prepare_inline_property(range.clone(), property, enabled)),
            ModelRequest::SetStrikethrough { range, enabled, .. } => self.prepare_preserving_autolinks(&range,
                |document| document.prepare_strikethrough(range.clone(), enabled)),
            ModelRequest::ReplacePhysicalSource {
                range, replacement, ..
            } => self.prepare_physical_source(range, replacement),
            ModelRequest::InsertAtSource { at, payload, .. } => self.prepare_insertion_at_source(at, payload, None, &[]).map(|(prepared, _, _)| prepared),
            ModelRequest::ApplyPhysicalSourcePatches { patches, .. } => self.prepare_physical_source_patches(patches),
            ModelRequest::MovePhysicalSource { patches, source, destination, .. } =>
                self.prepare_physical_source_relocation(patches, vec![(source, destination)]),
            ModelRequest::ReorderPhysicalSource { patches, relocations, .. } =>
                self.prepare_physical_source_relocation(patches, relocations),
            ModelRequest::DeleteAddressedLines { range, source, physical_start, physical_end, .. } =>
                self.prepare_addressed_line_deletion(range, source, physical_start, physical_end),
            ModelRequest::TransformPhysicalSource { range, transform, .. } =>
                self.prepare_physical_source_transform(range, transform),
            ModelRequest::ApplyTextEdits { edits, .. } => self.prepare_text_edits(edits),
            ModelRequest::DeleteLines { range, last_visual_row, .. } =>
                self.prepare_line_deletion(range, last_visual_row),
            ModelRequest::ClearDocumentContent { .. } => self.prepare_clear_document_content(),
            ModelRequest::SetSemanticStyle {
                range,
                style,
                enabled,
                ..
            } => self.prepare_preserving_autolinks(&range,
                |document| document.prepare_semantic_style(range.clone(), style, enabled)),
            ModelRequest::ToggleCheckbox { at, block_id, .. } => self.prepare_toggle_checkbox(at, block_id),
            ModelRequest::IndentList {
                range, unindent, ..
            } => self.prepare_list_indent(range, unindent),
            ModelRequest::IndentListParagraph { at, unindent, .. } => {
                self.prepare_list_paragraph_indent(at, unindent)
            }
            ModelRequest::SetListStyle { range, style, .. } => {
                self.prepare_list_style(range, style)
            }
            ModelRequest::SetBlockQuote { range, enabled, .. } => {
                if !self.format().is_markdown() || self.projection().range_intersects_table(&range) {
                    return Err(DocumentError::UnsupportedFormatting.into());
                }
                self.prepare_markdown_quote_style(range, enabled)
            }
            ModelRequest::SetAlert { range, kind, .. } => {
                if !self.format().is_markdown() || self.projection().range_intersects_table(&range) {
                    return Err(DocumentError::UnsupportedFormatting.into());
                }
                self.prepare_markdown_alert(range, kind)
            }
            ModelRequest::SetParagraphStyle { range, style, .. } => {
                self.prepare_markdown_paragraph_style(range, style)
            }
            ModelRequest::AssignNamedStyle {
                range,
                namespace,
                style,
                ..
            } => {
                if style.is_internal_in(namespace) {
                    return Err(DocumentError::UnsupportedFormatting.into());
                }
                let range =
                    TextRange::new(self.text_point(range.start)?, self.text_point(range.end)?)?;
                let intent = match namespace {
                    super::StyleNamespace::Block => PersistedStyleIntent::AssignBlockStyle {
                        range,
                        style,
                    },
                    super::StyleNamespace::Character => {
                        return self.prepare_character_style_choice(
                            range.start().offset()..range.end().offset(),
                            style,
                        );
                    }
                };
                self.prepare_persisted_style_intent(intent)
            }
            ModelRequest::JoinEmptyListItem { at, .. } => self.prepare_empty_list_item_join(at),
            ModelRequest::ContinueList { at, .. } => self.prepare_structural_list_enter(at),
            ModelRequest::ExitCodeBlock { at, .. } => self.prepare_code_block_exit(at),
            ModelRequest::ExitTable { at, remove_empty_row, .. } => self.prepare_table_exit(at, remove_empty_row),
            ModelRequest::InsertListParagraph { at, affinity, .. } => {
                self.prepare_list_paragraph(at, affinity)
            }
            ModelRequest::InsertHardBreak { at, affinity, .. } => {
                self.prepare_intra_paragraph_break(at, affinity)
            }
            ModelRequest::OpenLine {
                at, origin, after, ..
            } => self.prepare_open_line(at, origin, after),
            ModelRequest::SetFileFormat { target, .. } => self.prepare_file_format(target),

            ModelRequest::SetViewFormat { target, .. } => self.prepare_view_format_change(target),
            ModelRequest::SetEncoding { target, .. } => self.prepare_encoding(target),
            ModelRequest::SetBomPolicy { policy, .. } => self.prepare_bom_policy(policy),
            ModelRequest::ReorderHardLines {
                source_lines,
                order,
                ..
            } => match super::reorder::plan(self, source_lines, order)? {
                Some(plan) => self.prepare_hard_line_transfer_plan(plan),
                None => Ok(self.no_op_prepared()),
            },
            ModelRequest::TransferHardLines {
                operation,
                source_lines,
                destination,
                ..
            } => self.prepare_hard_line_transfer(operation, source_lines, destination),
            ModelRequest::NavigateHistory { navigation, .. } => {
                self.prepare_history_navigation(navigation)
            }
        }?;
        let mut prepared = if let Some(range) = numbering {
            self.prepare_markdown_numbering(prepared, range)?
        } else { prepared };
        if structural_paragraph { self.record_structural_placeholders(&mut prepared)?; }
        self.attach_prepared_source_map(&mut prepared)?;
        Ok(prepared)
    }

    /// Prepare a typed style operation against one exact formatted snapshot.
    /// Persisted-content operations validate their Markdown representation.
    /// Generated configuration operations use their distinct authority and
    /// never modify source bytes.
    pub fn prepare_style_request(
        &self,
        request: StyleModelRequest,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if matches!(request.intent, StyleModelIntent::Persisted(_)) {
            self.require_modifiable()?;
        }
        if self.format().is_code() {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        if request.document != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: request.document,
            });
        }
        if request.revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: request.revision,
                actual: self.revision(),
            });
        }
        let mut prepared = match request.intent {
            StyleModelIntent::Persisted(intent) => self.prepare_persisted_style_intent(intent),
            StyleModelIntent::Configuration(intent) => {
                self.prepare_configuration_style_intent(intent)
            }
        }?;
        self.attach_prepared_source_map(&mut prepared)?;
        Ok(prepared)
    }

    pub fn apply_style_request(
        &mut self,
        request: StyleModelRequest,
    ) -> Result<CommittedModelTransaction, ModelTransactionError> {
        let prepared = self.prepare_style_request(request)?;
        self.commit_model_transaction(prepared)
    }

    /// Reuse verified source/projection work after the coordinator closes an
    /// Insert/Replace undo group. Closing a group changes publication grouping,
    /// not source, projection, allocation, revision, or history-node identity.
    /// Every other captured precondition remains exact; this is not a rebase.
    pub(crate) fn rebind_prepared_after_group_close(
        &self,
        mut prepared: PreparedModelTransaction,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if prepared.document != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: prepared.document,
            });
        }
        if prepared.before_revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: prepared.before_revision,
                actual: self.revision(),
            });
        }
        if self.edit_group_depth != 0
            || prepared.expected_next_revision != self.next_revision
            || prepared.expected_next_projected_block_id != self.next_projected_block_id
            || prepared.expected_history != self.history.status().current
            || prepared.expected_edit_group_generation != self.edit_group_generation
            || !matches!(prepared.publication, PreparedPublication::State(_) | PreparedPublication::Lineage(_))
        {
            return Err(ModelTransactionError::StaleDocumentState);
        }
        prepared.expected_edit_group_depth = 0;
        Ok(prepared)
    }

    pub(crate) fn attach_prepared_source_map(&self, prepared: &mut PreparedModelTransaction)
        -> Result<(), ModelTransactionError> {
        if prepared.text_position_map.source_position_map().is_some() { return Ok(()); }
        let source_len = self.source_byte_len();
        let mut target_len = source_len;
        let mut splices = Vec::new();
        for patch in prepared.summary.source_patches() {
            if patch.part() != SourcePartId::PRIMARY { continue; }
            let range = patch.range();
            target_len = target_len.checked_sub(range.len())
                .and_then(|len| len.checked_add(patch.replacement().len()))
                .ok_or(PositionError::ArithmeticOverflow)?;
            splices.push(Splice::new(range, patch.replacement().len())?);
        }
        let map = PositionMap::for_source_part(self.id(), SourcePartId::PRIMARY,
            prepared.before_revision, prepared.after_revision, source_len, target_len, splices)?;
        prepared.text_position_map = prepared.text_position_map.clone().with_source_position_map(map);
        Ok(())
    }

    /// Install an already verified candidate after checking all captured model
    /// preconditions. No decoding, projection, adapter, provider, or callback
    /// work occurs after the first mutation.
    pub fn commit_model_transaction(
        &mut self,
        mut prepared: PreparedModelTransaction,
    ) -> Result<CommittedModelTransaction, ModelTransactionError> {
        if prepared.document != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: prepared.document,
            });
        }
        if prepared.before_revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: prepared.before_revision,
                actual: self.revision(),
            });
        }
        if prepared.expected_next_revision != self.next_revision
            || prepared.expected_next_projected_block_id != self.next_projected_block_id
            || prepared.expected_history != self.history.status().current
            || prepared.expected_edit_group_depth != self.edit_group_depth
            || prepared.expected_edit_group_generation != self.edit_group_generation
        {
            return Err(ModelTransactionError::StaleDocumentState);
        }

        if !self.is_modifiable() {
            match &prepared.publication {
                PreparedPublication::History { .. } => self.require_modifiable()?,
                PreparedPublication::State(state)
                    if state.source.identity() != self.state().source.identity()
                        || state.encoding != self.encoding()
                        || state.file_format != self.file_format()
                        || state.has_bom != self.has_bom() => self.require_modifiable()?,
                _ => {}
            }
        }

        // Verify the final composition, including authored syntax, clipboard
        // payloads and source reprojections. Intermediate patches can lack
        // the paragraph style that a subsequent step of this edit restores.
        markdown_split::verify_inserted_breaks(self, &prepared)?;

        // Validate every remaining fallible condition before publishing.
        if let PreparedPublication::History { target, .. } = &prepared.publication {
            if self.history.state_at_node(*target).is_none() {
                return Err(ModelTransactionError::History(HistoryError::NodeNotFound(
                    *target,
                )));
            }
        }
        // A new projection takes the next revision: an edit, a lineage
        // swap, or a history node reached by following its source.
        let allocates_revision = prepared.after_revision.0 == self.next_revision;
        let incremented_revision = match &prepared.publication {
            PreparedPublication::State(_) | PreparedPublication::Lineage(_) => Some(
                self.next_revision
                    .checked_add(1)
                    .ok_or(ModelTransactionError::RevisionExhausted)?,
            ),
            PreparedPublication::History { .. } if allocates_revision => Some(
                self.next_revision
                    .checked_add(1)
                    .ok_or(ModelTransactionError::RevisionExhausted)?,
            ),
            PreparedPublication::NoOp | PreparedPublication::History { .. } => None,
        };
        match &prepared.publication {
            PreparedPublication::State(_) | PreparedPublication::Lineage(_) | PreparedPublication::History { .. }
                if prepared.next_projected_block_id_after
                    < prepared.expected_next_projected_block_id =>
            {
                return Err(ModelTransactionError::StaleDocumentState);
            }
            PreparedPublication::NoOp
                if prepared.next_projected_block_id_after
                    != prepared.expected_next_projected_block_id =>
            {
                return Err(ModelTransactionError::StaleDocumentState);
            }
            _ => {}
        }
        // Every other live lineage catches up with the new source before
        // anything publishes, so all live projections share one history
        // position. A follower's revisions follow the acting one's.
        let followers = match &prepared.publication {
            PreparedPublication::State(candidate) => {
                let source = super::lineage::SourceState::of(candidate);
                self.prepare_followers(super::lineage::FollowTarget::Source(&source),
                    candidate.revision.0 + 1, prepared.next_projected_block_id_after)?
            }
            PreparedPublication::History { target, state } => self.prepare_followers(
                super::lineage::FollowTarget::Node(*target),
                self.next_revision.max(state.revision.0 + 1), prepared.next_projected_block_id_after)?,
            PreparedPublication::NoOp | PreparedPublication::Lineage(_) => Vec::new(),
        };
        // A compatibility command may issue several independently prepared
        // model operations during one input event (for example a macro). Fold
        // this transition into the coordinator's short-lived capture before
        // the first authoritative mutation so publication remains infallible.
        self.attach_prepared_source_map(&mut prepared)?;
        let next_position_capture = self.composed_position_capture(&prepared.text_position_map)?;
        let old_line_count = self.projection().presentation_line_count();
        let history_record = match &prepared.publication {
            PreparedPublication::State(_) => Some((
                history_transaction_summary(
                    prepared.before_revision,
                    prepared.after_revision,
                    &prepared.summary,
                    prepared.layout_invalidation.clone(),
                )
                .expect("a state publication has a source-changing semantic kind"),
                self.default_history_restoration(&prepared.summary, &prepared.text_position_map)?,
            )),
            PreparedPublication::NoOp | PreparedPublication::History { .. } | PreparedPublication::Lineage(_) => None,
        };

        let history_navigation = match prepared.publication {
            PreparedPublication::NoOp => None,
            PreparedPublication::State(candidate) => {
                debug_assert_eq!(candidate.revision, prepared.after_revision);
                let (transaction, restoration) =
                    history_record.expect("a state publication prepared history metadata");
                let candidate = std::sync::Arc::new(candidate);
                let record = super::lineage::HistoryState::recording_all(
                    std::iter::once(&candidate).chain(followers.iter().map(|follower| &follower.state)));
                let maps = followers.iter().fold(
                    super::lineage::LineageMaps::single(candidate.kind, prepared.text_position_map.clone()),
                    |maps, follower| maps.with(follower.state.kind, follower.map.clone()));
                self.history.commit_with_maps(
                    record,
                    self.edit_group_depth > 0,
                    maps,
                    transaction,
                    restoration,
                )?;
                self.live_mut().state = candidate;
                self.next_revision =
                    incremented_revision.expect("state commit increments revision");
                self.next_projected_block_id = prepared.next_projected_block_id_after;
                self.publish_followers(followers, false);
                None
            }
            PreparedPublication::History { target, state } => {
                self.edit_group_depth = 0;
                self.history.end_group();
                let navigation = self.history
                    .select_node(target)
                    .expect("history target was validated before publication");
                self.install_live_state(state);
                if let Some(next) = incremented_revision { self.next_revision = next; }
                self.next_projected_block_id = prepared.next_projected_block_id_after;
                self.publish_followers(followers, true);
                Some(navigation)
            }
            PreparedPublication::Lineage(state) => {
                // A buffer-wide switch: every view now shows `kind`, so the
                // other lineages and the projections they cached are dropped.
                let kind = state.kind;
                self.install_live_state(state);
                for other in [super::ProjectionKind::Literal, super::ProjectionKind::Preview] {
                    if other != kind { self.release_lineage(other); }
                }
                self.next_revision = incremented_revision.expect("a lineage swap takes a revision");
                self.next_projected_block_id = prepared.next_projected_block_id_after;
                None
            }
        };
        self.refresh_configuration();
        self.live_mut().position_map_capture = next_position_capture;
        self.advance_code_presentation(&prepared.text_position_map);
        if prepared.after_revision != prepared.before_revision {
            let local = local_layout_change(&prepared.summary, prepared.layout_invalidation.as_ref(),
                old_line_count, self.projection().presentation_line_count());
            self.record_layout_change(super::LayoutChangeRecord {
                before: prepared.before_revision,
                after: prepared.after_revision,
                local,
            });
        }

        debug_assert_eq!(self.revision(), prepared.after_revision);
        super::work_statistics::record(|stats| stats.transaction_commits += 1);
        Ok(CommittedModelTransaction {
            before_revision: prepared.before_revision,
            after_revision: prepared.after_revision,
            summary: prepared.summary,
            text_position_map: prepared.text_position_map,
            history_navigation,
        })
    }

    /// Convenience for non-coordinator callers that do not need a publication
    /// gap. Coordinators should retain the explicit prepare/commit boundary.
    pub fn apply_model_request(
        &mut self,
        request: ModelRequest,
    ) -> Result<CommittedModelTransaction, ModelTransactionError> {
        let prepared = self.prepare_model_request(request)?;
        self.commit_model_transaction(prepared)
    }

    /// Prepare a revision-bound set of structured formatted-text replacements.
    /// Preparation verifies both flat UTF-8 and semantic hard-break identity
    /// before returning a publishable transaction.
    pub fn prepare_formatted_payload_request(
        &self,
        request: FormattedPayloadEditRequest,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.require_modifiable()?;
        if request.document != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: request.document,
            });
        }
        if request.revision != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: request.revision,
                actual: self.revision(),
            });
        }
        for edit in &request.edits {
            if edit.payload.document() != self.id {
                return Err(ModelTransactionError::WrongDocument {
                    expected: self.id,
                    actual: edit.payload.document(),
                });
            }
            if edit.payload.revision() != self.revision() {
                return Err(ModelTransactionError::StaleRevision {
                    expected: edit.payload.revision(),
                    actual: self.revision(),
                });
            }
        }
        let mut prepared = self.prepare_formatted_payload_edits(request.edits)?;
        self.attach_prepared_source_map(&mut prepared)?;
        Ok(prepared)
    }

    pub fn apply_formatted_payload_request(
        &mut self,
        request: FormattedPayloadEditRequest,
    ) -> Result<CommittedModelTransaction, ModelTransactionError> {
        let prepared = self.prepare_formatted_payload_request(request)?;
        self.commit_model_transaction(prepared)
    }

    pub(super) fn execute_compat_request(
        &mut self,
        request: ModelRequest,
    ) -> Result<(), DocumentError> {
        self.apply_model_request(request)
            .map(|_| ())
            .map_err(compat_document_error)
    }

    pub(super) fn execute_compat_formatted_payload_request(
        &mut self,
        request: FormattedPayloadEditRequest,
    ) -> Result<(), DocumentError> {
        self.apply_formatted_payload_request(request)
            .map(|_| ())
            .map_err(compat_document_error)
    }

    /// Prepare a source-metadata-only candidate used by explicit artifact
    /// operations such as BOM policy changes. The formatted projection must
    /// remain semantically and structurally identical.
    pub(super) fn prepare_source_metadata_candidate(
        &self,
        source: super::source::SourceSnapshot,
        file_format: FileFormat,
        expected_text: String,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if source.bytes() == self.state().source.bytes() && file_format == self.state().file_format
        {
            return Ok(self.no_op_prepared());
        }
        let after_revision = Revision(self.next_revision);
        let bytes = source.bytes();
        let decoded = self.state().encoding.decode(&bytes)?;
        let evidence = detect(&decoded.text).1;
        let mut candidate = build_state_from_decoded(
            source,
            decoded,
            self.state().structure_format(),
            file_format,
            self.state().file_format_origin,
            evidence,
            after_revision,
        )?;
        if candidate.projection.text() != expected_text
            || !candidate
                .projection
                .has_same_hard_line_structure(self.projection())
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        candidate
            .projection
            .install_unchanged_text_storage(self.projection())
            .map_err(DocumentError::FormattedTextStorage)?;
        candidate
            .projection
            .install_unchanged_block_ids(self.projection())
            .map_err(super::block_identity_document_error)?;
        let projection_work = ProjectionWorkStatistics::full(&candidate);
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::SourceMetadata,
                source_patches: byte_difference(
                    &self.state().source.bytes(),
                    &candidate.source.bytes(),
                ),
                formatted_splices: Vec::new(),
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            self.next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }

    fn validate_request_target(&self, request: &ModelRequest) -> Result<(), ModelTransactionError> {
        if request.document() != self.id {
            return Err(ModelTransactionError::WrongDocument {
                expected: self.id,
                actual: request.document(),
            });
        }
        if request.revision() != self.revision() {
            return Err(ModelTransactionError::StaleRevision {
                expected: request.revision(),
                actual: self.revision(),
            });
        }
        Ok(())
    }

    fn prepared(
        &self,
        after_revision: Revision,
        summary: ModelChangeSummary,
        text_position_map: PositionMap,
        planned_history_navigation: Option<HistoryNavigation>,
        next_projected_block_id_after: u64,
        mut publication: PreparedPublication,
    ) -> PreparedModelTransaction {
        if let PreparedPublication::State(state) = &mut publication {
            state.transient_list_separator = self.state().transient_list_separator.as_ref()
                .filter(|range| !summary.source_patches.iter().any(|patch|
                    patch.range.start < range.end && range.start < patch.range.end))
                .and_then(|range| Some(
                    rebase_source_boundary(range.start, &summary.source_patches, Association::AfterInsertion).ok()?
                    ..rebase_source_boundary(range.end, &summary.source_patches, Association::BeforeInsertion).ok()?
                ));
        }
        PreparedModelTransaction {
            document: self.id,
            before_revision: self.revision(),
            after_revision,
            expected_next_revision: self.next_revision,
            expected_next_projected_block_id: self.next_projected_block_id,
            next_projected_block_id_after,
            expected_history: self.history.status().current,
            expected_edit_group_depth: self.edit_group_depth,
            expected_edit_group_generation: self.edit_group_generation,
            summary,
            text_position_map,
            insertion_caret: None,
            layout_invalidation: None,
            reprojected_region: None,
            planned_history_navigation,
            publication,
        }
    }

    /// Seed a complete stable-anchor restoration record for model-only users.
    /// The serial command coordinator replaces this deterministic fallback
    /// with the invoking command's authentic cursor and mark snapshots before
    /// the turn is published.
    fn default_history_restoration(
        &self,
        summary: &ModelChangeSummary,
        map: &PositionMap,
    ) -> Result<HistoryRestoration, ModelTransactionError> {
        let offset = summary
            .formatted_splices
            .first()
            .map(|splice| splice.old_range().start)
            .unwrap_or(0);
        let before = self.text_anchor(
            self.text_point(offset)?,
            Association::AfterInsertion,
            BoundaryAffinity::Downstream,
            DeletionRecovery::PreferFollowingThenPreceding,
        )?;
        let after = match map.map_text_anchor(before)? {
            MappingOutcome::Exact(anchor)
            | MappingOutcome::Moved(anchor)
            | MappingOutcome::CollapsedByDeletion(anchor)
            | MappingOutcome::RecoveredFromProvenance(anchor) => anchor,
            MappingOutcome::Ambiguous(_) | MappingOutcome::Unresolvable(_) => {
                return Err(ModelTransactionError::StaleDocumentState);
            }
        };
        Ok(HistoryRestoration::new(
            HistoryRestorationSnapshot::new(before, BTreeMap::new()),
            HistoryRestorationSnapshot::new(after, BTreeMap::new()),
        ))
    }

    fn no_op_prepared(&self) -> PreparedModelTransaction {
        self.prepared(
            self.revision(),
            ModelChangeSummary {
                kind: ModelChangeKind::NoOp,
                source_patches: Vec::new(),
                formatted_splices: Vec::new(),
                projection_work: ProjectionWorkStatistics::none(),
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            PositionMap::identity(
                self.id,
                super::PositionDomain::FormattedText,
                self.revision(),
                self.projection().text_tree().byte_len(),
            ),
            None,
            self.next_projected_block_id,
            PreparedPublication::NoOp,
        )
    }

    fn prepare_persisted_style_intent(
        &self,
        intent: PersistedStyleIntent,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.require_modifiable()?;
        if matches!(&intent, PersistedStyleIntent::AssignCharacterStyle { style, .. } if style.is_internal_in(crate::document::StyleNamespace::Character))
            || matches!(&intent, PersistedStyleIntent::AssignBlockStyle { style, .. } if style.is_internal_in(crate::document::StyleNamespace::Block))
        {
            return Err(DocumentError::UnsupportedFormatting.into());
        }

        if self.format().is_markdown() {
            if let PersistedStyleIntent::AssignCharacterStyle { range, style } = &intent {
                if style.is_comment() {
                    self.validate_style_text_range(*range)?;
                    return self.prepare_comment_choice(range.start().offset()..range.end().offset());
                }
                if style.0 == "Code" || style.0.is_empty() {
                    self.validate_style_text_range(*range)?;
                    return self.prepare_markdown_named_character(
                        range.start().offset()..range.end().offset(),
                        style,
                    );
                }
            }
            if let PersistedStyleIntent::AssignBlockStyle {
                range,
                style,
            } = &intent
            {
                self.validate_style_text_range(*range)?;
                return self.prepare_markdown_paragraph_style(
                    range.start().offset()..range.end().offset(),
                    style.clone(),
                );
            }
        }
        let range = match intent {
            PersistedStyleIntent::AssignBlockStyle { range, .. }
            | PersistedStyleIntent::AssignCharacterStyle { range, .. } => range,
        };
        self.validate_style_text_range(range)?;
        Err(ModelTransactionError::Style(StyleTransactionError::Unsupported {
            format: self.format(),
            reason: if self.format() == Format::PlainText {
                UnsupportedEditReason::PlainTextHasNoRichStyleStorage
            } else {
                UnsupportedEditReason::FormatHasNoNamedStyleStorage
            },
        }))
    }

    pub(super) fn validate_style_text_range(
        &self,
        range: TextRange,
    ) -> Result<(), ModelTransactionError> {
        for point in [range.start(), range.end()] {
            if point.document() != self.id {
                return Err(PositionError::WrongDocument {
                    expected: self.id,
                    actual: point.document(),
                }
                .into());
            }
            if point.revision() != self.revision() {
                return Err(PositionError::WrongSnapshot {
                    expected: self.revision(),
                    actual: point.revision(),
                }
                .into());
            }
            self.text_point(point.offset())?;
        }
        Ok(())
    }

    fn prepare_configuration_style_intent(
        &self,
        intent: ConfigurationStyleIntent,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let after_revision = Revision(self.next_revision);
        let style_sheet_revision = after_revision
            .0
            .checked_add(1)
            .map(StyleSheetRevision)
            .ok_or(StyleError::StyleSheetRevisionExhausted)?;
        let before_sheet = self.projection().style_sheet();
        let before_assignment = self.projection().document_style();
        let mut style_sheet = before_sheet.clone();
        let mut document_style = before_assignment.clone();
        let mut configured_projection = self.projection().clone();

        let changed = match &intent {
            ConfigurationStyleIntent::EditDefinition(edit) => {
                let has_assignment = if edit.is_block() {
                    self.projection()
                        .has_block_style_assignment(edit.style_id())
                } else {
                    self.projection()
                        .has_character_style_assignment(edit.style_id())
                };
                let deleting = matches!(
                    edit,
                    StyleDefinitionEdit::DeleteBlock(_) | StyleDefinitionEdit::DeleteCharacter(_)
                );
                if deleting {
                    style_sheet.rebase_definition_references_for_delete(edit, style_sheet_revision)?;
                    configured_projection.reassign_deleted_style(edit.style_id(), edit.is_block());
                    if document_style.style == *edit.style_id() {
                        document_style.style = style_sheet.base_paragraph.clone();
                    }
                }
                style_sheet.apply_configuration_edit(
                    edit,
                    style_sheet_revision,
                    has_assignment && !deleting,
                )?
            }
            ConfigurationStyleIntent::AssignDocumentStyle(style) => {
                if document_style.style == *style {
                    false
                } else {
                    document_style.style.clone_from(style);
                    style_sheet.set_configuration_revision(style_sheet_revision);
                    true
                }
            }
            ConfigurationStyleIntent::SetDocumentCanvas(properties) => {
                let before = document_style.direct_canvas.clone();
                document_style.direct_canvas.merge_declarations(properties);
                let changed = before != document_style.direct_canvas;
                if changed {
                    style_sheet.set_configuration_revision(style_sheet_revision);
                }
                changed
            }
            ConfigurationStyleIntent::ClearDocumentCanvas(properties) => {
                let before = document_style.direct_canvas.clone();
                clear_block_properties(
                    &mut document_style.direct_canvas,
                    properties,
                    StylePropertyTarget::DocumentCanvas,
                )?;
                let changed = before != document_style.direct_canvas;
                if changed {
                    style_sheet.set_configuration_revision(style_sheet_revision);
                }
                changed
            }
            ConfigurationStyleIntent::SetDocumentDefaultCharacter(properties) => {
                let before = document_style.direct_default_character.clone();
                merge_character_properties(
                    &mut document_style.direct_default_character,
                    properties,
                );
                let changed = before != document_style.direct_default_character;
                if changed {
                    style_sheet.set_configuration_revision(style_sheet_revision);
                }
                changed
            }
            ConfigurationStyleIntent::ClearDocumentDefaultCharacter(properties) => {
                let before = document_style.direct_default_character.clone();
                clear_character_properties(
                    &mut document_style.direct_default_character,
                    properties,
                    StylePropertyTarget::Character,
                )?;
                let changed = before != document_style.direct_default_character;
                if changed {
                    style_sheet.set_configuration_revision(style_sheet_revision);
                }
                changed
            }
        };
        if !changed {
            return Ok(self.no_op_prepared());
        }

        validate_projection_style_configuration(
            &configured_projection,
            &style_sheet,
            &document_style,
        )?;
        let style_change = configuration_style_change_summary(
            self.projection(),
            before_sheet,
            &style_sheet,
            before_assignment,
            &document_style,
            &intent,
        )?;

        let mut candidate = self.state().clone();
        candidate.revision = after_revision;
        candidate.projection = configured_projection;
        candidate.projection.install_configuration_styles(
            after_revision,
            style_sheet,
            document_style,
        );
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::ConfigurationStyle,
                source_patches: Vec::new(),
                formatted_splices: Vec::new(),
                projection_work: ProjectionWorkStatistics::none(),
                style_change: Some(style_change),
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            self.next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }

    pub(super) fn prepare_line_deletion(
        &self,
        range: Range<usize>,
        last_visual_row: Option<usize>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        let selected = range.clone();
        let range = self.line_deletion_text_range(range);
        // A linewise range includes the separator before the next cell.
        // Count only selected content when deciding whether the last cell,
        // its row or the whole table was selected, including at EOF.
        let text = self.projection().text_tree();
        let trailing_cell = range.end == text.byte_len()
            && last_visual_row.is_some_and(|at| at < range.end)
            && self.projection().table_cell_at(range.end).is_some_and(|(_, _, cell)| cell.range.is_empty());
        if !trailing_cell && range == (0..text.byte_len()) {
            return self.prepare_clear_document_content();
        }
        let content_end = range.end - usize::from(!range.is_empty()
            && (range.end < text.byte_len() || trailing_cell)
            && text.byte_chunk_at(range.end - 1).first() == Some(&b'\n'));
        if let Some(prepared) = self.prepare_table_line_deletion(&range, content_end)? { return Ok(prepared); }
        if self.format() == Format::Markdown {
            let markers = self.deleted_alert_marker_patches(&range)?;
            if !markers.is_empty() {
                return self.prepare_markdown_supporting_patches(markers, |scratch|
                    scratch.prepare_line_deletion(selected.clone(), last_visual_row));
            }
            let support = self.markdown_structural_support(&[TextEdit::new(range.clone(), "")], Some(&selected))?;
            if !support.is_empty() {
                return self.prepare_markdown_supporting_patches(support, |scratch|
                    scratch.prepare_line_deletion(selected.clone(), last_visual_row));
            }
        }
        if self.format() == Format::Markdown {
            // A partial code-tail deletion retains the outside paragraph break.
            // Removing the preceding internal break yields the same visible
            // text, while the code adapter keeps its own enclosing syntax.
            let lines = self.hard_line_snapshot();
            if let Some(code) = self.projection().blocks_for_region(&selected).into_iter().find(|block|
                block.style.is_code_block() && block.range.start < selected.start
                    && selected.start <= block.range.end && selected.end == block.range.end + 1)
            {
                if super::markdown_code::fenced_source(self, &code)?.is_none() {
                    let line = lines.line_at_offset(selected.start).map_err(|_| DocumentError::AmbiguousProjection)?;
                    if line.content_range().start == selected.start {
                        let previous = lines.line(line.index() - 1).ok_or(DocumentError::AmbiguousProjection)?;
                        let separator = previous.separator_range().ok_or(DocumentError::AmbiguousProjection)?;
                        let prepared = self.prepare_text_edits(vec![TextEdit::new(separator.start..code.range.end, "")])?;
                        // Keep the original selection's position map and history;
                        // only borrow the verified, body-local source patches.
                        return self.prepare_text_edits_with_patches(
                            vec![TextEdit::new(range, "")], Some(prepared.summary().source_patches().to_vec()),
                        );
                    }
                }
            }
        }
        let patches = if self.format() == Format::Markdown {
            match markdown_list_structure::deletion_patches(self, &range, true)? {
                Some(patches) => Some(patches),
                None => self.markdown_complete_row_deletion_patches(&range, &selected)?,
            }
        } else {
            None
        };
        self.prepare_text_edits_with_patches(vec![TextEdit::new(range, "")], patches)
    }

    fn prepare_text_edits(
        &self,
        edits: Vec<TextEdit>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_text_edits_with_patches(edits, None)
    }

    /// Literal text edits with their exact source patches, for a follower
    /// lineage catching up with an edit made through another projection.
    pub(super) fn prepare_text_edits_for_follow(&self, edits: Vec<TextEdit>, patches: Vec<SourcePatch>)
        -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_text_edits_with_patches(edits, Some(patches))
    }

    fn validate_formatted_replacement_characters(&self, range: &Range<usize>, text: &str) -> Result<(), DocumentError> {
        let unrepresentable = if self.file_format() == FileFormat::Mac
            && text.contains('\r')
        {
            // The shared line-ending stage consumes every literal source CR
            // before these projections run. Literal formats and the current
            // Markdown adapter have no escape that can recreate a literal CR.
            Some('\r')
        } else if self.format() == Format::Markdown && text.contains('\0')
            && self.projection().blocks_for_region(range).iter().any(|block| block.markdown_html)
        {
            // HTML shows NUL, and every reference spelling of it, as U+FFFD.
            Some('\0')
        } else {
            None
        };
        if let Some(character) = unrepresentable {
            return Err(DocumentError::UnrepresentableFormattedCharacter {
                format: self.format(),
                character,
            });
        }
        Ok(())
    }

    fn prepare_text_edits_with_patches(
        &self,
        edits: Vec<TextEdit>,
        explicit_source_patches: Option<Vec<SourcePatch>>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_text_edits_with_patch_policy(edits, explicit_source_patches, false)
    }

    pub(super) fn prepare_text_edits_with_patch_policy(
        &self,
        edits: Vec<TextEdit>,
        explicit_source_patches: Option<Vec<SourcePatch>>,
        authored_syntax: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        // Spelling cleanup proves an unescaped bracket literal only within
        // the edited paragraphs. When a definition elsewhere resolves it, the
        // complete verification fails and the bracket escapes stay instead.
        let retry = (!authored_syntax && self.format() == Format::Markdown
            && edits.iter().any(|edit| edit.replacement.contains(['[', ']'])))
            .then(|| (edits.clone(), explicit_source_patches.clone()));
        let prepared = self.prepare_text_edits_with_spelling(
            edits, explicit_source_patches, authored_syntax, BracketEscapes::Simplify);
        match (prepared, retry) {
            (Err(ModelTransactionError::Document(DocumentError::VerificationFailed)), Some((edits, patches))) =>
                self.prepare_text_edits_with_spelling(edits, patches, authored_syntax, BracketEscapes::Keep),
            (prepared, _) => prepared,
        }
    }

    fn prepare_text_edits_with_spelling(
        &self,
        mut edits: Vec<TextEdit>,
        explicit_source_patches: Option<Vec<SourcePatch>>,
        authored_syntax: bool,
        brackets: BracketEscapes,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if authored_syntax && edits.is_empty() {
            if let Some(patch) = explicit_source_patches.as_ref().and_then(|patches| patches.first()) {
                let at = self.projection().map_source_boundary(self.revision(), patch.range.start, BoundaryAffinity::Downstream)
                    .map_err(|_| DocumentError::AmbiguousProjection)?.formatted_offset;
                // A real source/style change with unchanged visible text still
                // needs a local verification window, not a full-buffer copy.
                edits.push(TextEdit::new(at..at, ""));
            }
        }
        if edits.is_empty() {
            if let Some(patches) = explicit_source_patches {
                return self.prepare_source_only_patches(patches);
            }
            return Ok(self.no_op_prepared());
        }
        for edit in &edits {
            self.validate_range(&edit.range)?;
            self.validate_formatted_replacement_characters(&edit.range, &edit.replacement)?;
        }

        edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
        for pair in edits.windows(2) {
            let first = &pair[0].range;
            let second = &pair[1].range;
            if first.end > second.start
                || (first.is_empty() && second.is_empty() && first.start == second.start)
            {
                return Err(DocumentError::OverlappingEdits.into());
            }
        }

        let mut retained = Vec::with_capacity(edits.len());
        let mut formatted_text_changed = false;
        for edit in edits {
            let current = self
                .projection()
                .text_tree()
                .slice(edit.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let changes_text = current != edit.replacement;
            if changes_text || authored_syntax
                || self
                    .projection()
                    .has_decoding_diagnostic_overlapping(&edit.range)
            {
                formatted_text_changed |= changes_text;
                retained.push(edit);
            }
        }
        edits = retained;
        if edits.is_empty() {
            if let Some(patches) = explicit_source_patches {
                return self.prepare_source_only_patches(patches);
            }
            return Ok(self.no_op_prepared());
        }

        if explicit_source_patches.is_none() {
            let support = self.markdown_structural_support(&edits, None)?;
            if !support.is_empty() {
                return self.prepare_markdown_supporting_patches(support, |doc| {
                    doc.prepare_text_edits(edits.clone())
                });
            }
            if let Some(prepared) = self.prepare_markdown_html_text_edits(&edits)? {
                return Ok(prepared);
            }
            if let Some(prepared) = self.prepare_indented_code_text_edits(&edits)? {
                return Ok(prepared);
            }

            if let Some(prepared) = self.prepare_structural_text_batch(&edits)? {
                return Ok(prepared);
            }
        }
        let translate_source = explicit_source_patches.is_none();
        let mut source_patches = match explicit_source_patches {
            Some(patches) => patches,
            None => self.translate_source_edits(edits.iter().map(|edit| (edit, None)))?,
        };
        if translate_source {
            self.preserve_markdown_edit_boundaries(
                &edits,
                edits
                    .iter()
                    .filter(|edit| edit.replacement.contains('\n'))
                    .map(|edit| &edit.range),
                &mut source_patches,
            )?;
        }
        if !authored_syntax && !translate_source && self.format() == Format::Markdown {
            markdown_block_styles::preserve_edited_paragraph_boundaries(
                self, &edits, &mut source_patches,
            )?;
            markdown_split::remove_empty_emphasis(self, &edits, &mut source_patches)?;
            markdown_block_styles::preserve_retained_literals(self, &edits, &mut source_patches)?;
            markdown_split::repair_flanking(self, &edits, &mut source_patches)?;
            self.repair_markdown_authored_spaces(&edits, &mut source_patches)?;
            self.repair_markdown_reference_spaces(&edits, &mut source_patches)?;
            markdown_list_structure::preserve_empty_item_boundaries(
                self, &edits, &mut source_patches,
            )?;
        }
        markdown_list_structure::retire_supporting_separator(self, &edits, &mut source_patches)?;
        // Hidden blank-line whitespace is trivia for authored syntax too.
        markdown_block_styles::absorb_blank_line_trivia(self, &mut source_patches)?;
        if !authored_syntax {
            self.repair_markdown_reference_dependents(&edits, &mut source_patches)?;
            self.simplify_markdown_edit_spelling(&edits, &mut source_patches, brackets)?;
        }
        self.repair_reference_label_edits(&edits, &mut source_patches)?;
        let repaired_utf16 =
            self.repair_incomplete_utf16_insertions(&edits, &mut source_patches)?;
        validate_source_patches(&mut source_patches)?;
        let added_bom = self.protect_leading_feff(&mut source_patches)?;
        self.prevent_accidental_front_matter(&mut source_patches)?;

        let persistent_edits = edits
            .iter()
            .map(|edit| (edit.range.clone(), edit.replacement.as_str()))
            .collect::<Vec<_>>();
        let (target_text, text_splice_work) = self
            .projection()
            .text_tree()
            .splice_prevalidated_batch_with_stats(&persistent_edits)
            .map_err(DocumentError::FormattedTextStorage)?;

        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let built = if added_bom {
            // A new BOM shifts every content offset; verify it completely.
            self.build_verified_candidate(source, self.file_format(), self.state().file_format_origin,
                after_revision, CandidateVerification {
                    expected_text: target_text.slice(0..target_text.byte_len())
                        .map_err(DocumentError::FormattedTextStorage)?,
                    expected_hard_breaks: None,
                    mismatch_error: DocumentError::VerificationFailed,
                }).map(|state| TextEditCandidate {
                    work: ProjectionWorkStatistics::full(&state),
                    state,
                    reprojected_region: None,
                    block_ids_already_reconciled: false,
                    next_projected_block_id: self.next_projected_block_id,
                })
        } else {
            self.build_verified_text_edit_candidate(
                source,
                after_revision,
                &target_text,
                text_splice_work,
                &edits,
                &source_patches,
                authored_syntax,
                None,
            )
        };
        let TextEditCandidate {
            state: mut candidate,
            work: projection_work,
            reprojected_region,
            block_ids_already_reconciled,
            next_projected_block_id: reconciled_next_projected_block_id,
        } = built?;
        if formatted_text_changed && !block_ids_already_reconciled {
            candidate
                .projection
                .install_persistent_text_edits(self.projection(), &edits)
                .map_err(DocumentError::FormattedTextStorage)?;
        }
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map_splices =
            grapheme_closed_snapshot_map_splices(self.projection(), &candidate.projection, &edits)?;
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            map_splices,
        )?;
        let next_projected_block_id = if !formatted_text_changed || block_ids_already_reconciled {
            reconciled_next_projected_block_id
        } else {
            candidate
                .projection
                .install_reconciled_format_block_ids(
                    self.format(),
                    self.projection(),
                    &edits,
                    &text_position_map,
                    self.next_projected_block_id,
                    &source_patches,
                )
                .map_err(super::block_identity_document_error)?
        };
        let mut prepared = self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::TextEdits,
                source_patches,
                formatted_splices,
                projection_work,
                style_change: None,
                conversion_warnings: if repaired_utf16 {
                    vec![super::ConversionWarning::RepairedTruncatedUtf16]
                } else {
                    Vec::new()
                },
            },
            text_position_map,
            None,
            next_projected_block_id,
            PreparedPublication::State(candidate),
        );
        prepared.reprojected_region = reprojected_region;
        if !authored_syntax && edits.iter().all(|edit| edit.replacement.is_empty()) {
            self.record_structural_placeholders(&mut prepared)?;
        }
        Ok(prepared)
    }

    /// Preserve existing hard-break syntax when a multiline replacement keeps
    /// the same boundaries. Re-serializing every break as a paragraph separator
    /// changes indented lines and can consume neighboring list/inline syntax.
    fn markdown_retained_break_rewrite_patches(
        &self,
        range: &Range<usize>,
        replacement: &str,
        replacement_breaks: &[usize],
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        if self.format() != Format::Markdown || replacement_breaks.is_empty() {
            return Ok(None);
        }
        let old = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let breaks = self.projection().hard_breaks_for_region(range);
        // Literal LF content in a Mac file is not a hard-line boundary.
        if breaks.len() != replacement_breaks.len()
            || old.matches('\n').count() != breaks.len()
            || replacement.matches('\n').count() != replacement_breaks.len()
        {
            return Ok(None);
        }
        let mut patches = Vec::new();
        let mut old_at = range.start;
        let mut replacement_at = 0;
        for (old_end, replacement_end) in breaks.iter().copied().chain([range.end]).zip(
            replacement_breaks
                .iter()
                .copied()
                .chain([replacement.len()]),
        ) {
            let segment = &replacement[replacement_at..replacement_end];
            let old_segment = old_at..old_end;
            if &old[old_at - range.start..old_end - range.start] != segment {
                if old_segment.is_empty() {
                    if let Some(empty) = markdown_list_structure::empty_insertion_patches(
                        self,
                        &old_segment,
                        segment,
                    )? {
                        patches.extend(empty);
                    } else {
                        let Some(at) = self.projection().source_insertion_point(old_at, true)
                        else {
                            return Ok(None);
                        };
                        let syntax = self.escape_markdown_source_text(at, segment)?;
                        patches.push(SourcePatch::primary(
                            at..at,
                            self.encoding().encode_fragment(&syntax)?,
                        ));
                    }
                } else if let Some(local) =
                    self.markdown_line_local_text_rewrite_patches(&old_segment, segment)?
                {
                    patches.extend(local);
                } else {
                    return Ok(None);
                }
            }
            if old_end < range.end && segment.is_empty() {
                // A retained two-space hard break becomes an ordinary blank
                // line once its preceding body disappears. An explicit break
                // keeps its original inline role and exact visible boundary.
                if let Some(source) = self.projection().source_range(old_end..old_end + 1) {
                    let bytes = self
                        .state()
                        .source
                        .bytes_in(source.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    let decoded = self.encoding().decode_region(&bytes, source.start)?;
                    let normalized = normalize(&decoded, self.file_format());
                    if normalized.text == "  \n" || normalized.text == "\\\n" {
                        let syntax = "<br>";
                        patches.push(SourcePatch::primary(
                            source,
                            self.encoding().encode_fragment(&syntax)?,
                        ));
                    }
                }
            }
            old_at = old_end + 1;
            replacement_at = replacement_end + 1;
        }
        Ok(Some(patches))
    }

    /// Translate one line-local Markdown replacement through its discontiguous
    /// visible provenance. Replacement graphemes occupy the original visible
    /// runs from left to right; the last run absorbs any additional graphemes.
    /// This preserves the maximum possible prefix of existing style boundaries
    /// while leaving every hidden delimiter byte outside the patch set.
    fn markdown_line_local_text_rewrite_patches(
        &self,
        formatted_range: &Range<usize>,
        replacement: &str,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        let Some(runs) = self
            .projection()
            .line_local_visible_source_runs(formatted_range.clone())
        else {
            return Ok(None);
        };
        let replacement_graphemes = replacement.graphemes(true).collect::<Vec<_>>();
        let mut replacement_at = 0usize;
        let mut patches = Vec::with_capacity(runs.len());
        let last_run = runs.len() - 1;
        for (index, run) in runs.into_iter().enumerate() {
            let remaining = replacement_graphemes.len() - replacement_at;
            let take = if index == last_run {
                remaining
            } else {
                let original = self
                    .projection()
                    .text_tree()
                    .slice(run.formatted.clone())
                    .map_err(DocumentError::FormattedTextStorage)?;
                original.graphemes(true).count().min(remaining)
            };
            let segment = replacement_graphemes[replacement_at..replacement_at + take].concat();
            replacement_at += take;
            let in_code = self
                .projection()
                .markdown_replacement_begins_in_code(&run.formatted);
            let syntax = if in_code {
                segment
            } else if !segment.is_empty()
                && segment.chars().all(|ch| matches!(ch, ' ' | '\t'))
                && self
                    .projection()
                    .hard_line_at_offset(run.formatted.start)
                    .and_then(|index| self.projection().hard_line_range(index))
                    .is_some_and(|line| {
                        formatted_range.start <= line.start && line.end <= formatted_range.end
                    })
            {
                // Whitespace replacing a complete visible line is authored
                // text, not an empty physical line or hard-break padding.
                segment
                    .chars()
                    .map(|ch| if ch == ' ' { "&#32;" } else { "&#9;" })
                    .collect()
            } else {
                self.escape_markdown_source_text(run.source.start, &segment)?
            };
            patches.push(SourcePatch::primary(
                run.source,
                self.state().encoding.encode_fragment(&syntax)?,
            ));
        }
        debug_assert_eq!(replacement_at, replacement_graphemes.len());
        Ok(Some(patches))
    }

    /// Escape an authored list-looking prefix on a physical continuation line.
    /// Its displayed position can be mid-paragraph even though Markdown parses
    /// the underlying source at line start. Inspect only a bounded prefix;
    /// deeper indentation uses a conservative escaped authored punctuation.
    pub(super) fn escape_markdown_source_text(
        &self,
        source_at: usize,
        text: &str,
    ) -> Result<String, DocumentError> {
        let mut escaped = escape_markdown_prose_in_encoding(
            self.autolink_prefix(source_at)?.as_deref(), text, self.encoding());
        if self.format()==Format::Markdown {
            let tables = self.projection().tables();
            let cell = tables.partition_point(|table| table.source_range.start <= source_at)
                .checked_sub(1).and_then(|index| tables.get(index))
                .filter(|table| source_at <= table.source_range.end)
                .and_then(|table| table.rows.partition_point(|row| row.source_range.start <= source_at)
                    .checked_sub(1).and_then(|index| table.rows.get(index)))
                .and_then(|row| row.cells.get(row.cells.partition_point(|cell| cell.source_range.end < source_at)))
                .filter(|cell| cell.source_range.start <= source_at && source_at <= cell.source_range.end);
            if let Some(cell)=cell {
                escaped=escaped.replace('|',"\\|").replace('\n',"<br>");
                if source_at==cell.source_range.start || source_at==cell.source_range.end {
                    let leading=escaped.len()-escaped.trim_start_matches([' ','\t']).len();
                    let trailing=escaped.trim_end_matches([' ','\t']).len().max(leading);
                    let protect=|value:&str|value.chars().map(|ch|if ch==' ' {"&#32;"}else{"&#9;"}).collect::<String>();
                    escaped=format!("{}{}{}",protect(&escaped[..leading]),&escaped[leading..trailing],protect(&escaped[trailing..]));
                }
                return Ok(escaped);
            }
        }
        let Some(line) = self.state().source_hard_lines.line_at_offset(source_at) else {
            return Err(DocumentError::AmbiguousProjection);
        };
        let physical = self
            .state()
            .source_hard_lines
            .get(line)
            .ok_or(DocumentError::AmbiguousProjection)?;
        let prefix = if source_at - physical.start <= 128 {
            let bytes = self
                .state()
                .source
                .bytes_in(physical.start..source_at)
                .ok_or(DocumentError::AmbiguousProjection)?;
            self.encoding().decode_region(&bytes, physical.start)?.text
        } else {
            // No whole-line prefix scan for late edits in a giant source line.
            // Escaping punctuation authored at this boundary is semantically
            // harmless even when the inaccessible prefix was ordinary prose.
            String::new()
        };
        let mut body_start = super::markdown_quotes::prefix(&prefix);
        while let Some(marker) = super::markdown_blocks::marker_prefix_length(&prefix[body_start..]) {
            body_start += marker;
            body_start += super::markdown_quotes::prefix(&prefix[body_start..]);
            if let Some(task) = super::markdown_blocks::task_prefix_length(&prefix[body_start..]) {
                body_start += task;
                break;
            }
        }
        let body_prefix = &prefix[body_start..];
        let list_padding = super::markdown_blocks::marker_prefix_length(body_prefix)
            == Some(body_prefix.len())
            || (body_prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
                && self
                    .projection()
                    .map_source_boundary(self.revision(), source_at, BoundaryAffinity::Downstream)
                    .ok()
                    .is_some_and(|point| {
                        super::edit_boundary::paragraph_at(self, point.formatted_offset)
                            .ok()
                            .flatten()
                            .is_some_and(|block| {
                                matches!(block.kind, super::BlockKind::ListItem { .. })
                            })
                    }));
        let leading = escaped.len() - escaped.trim_start_matches([' ', '\t']).len();
        let begins_indented_code = body_prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
            && body_prefix
                .bytes()
                .chain(escaped[..leading].bytes())
                .fold(0usize, |column, byte| {
                    column + if byte == b'\t' { 4 - column % 4 } else { 1 }
                })
                >= 4;
        if list_padding || begins_indented_code || body_prefix.trim().is_empty() {
            // Indentation must not reinterpret authored prose as code. List
            // indentation and marker padding are also hidden source syntax.
            // Authored body-leading whitespace must be content instead of
            // extending that padding; references preserve exact characters.
            if leading > 0 {
                let mut body = String::new();
                for whitespace in escaped[..leading].bytes() {
                    body.push_str(if whitespace == b' ' { "&#32;" } else { "&#9;" });
                }
                body.push_str(&escaped[leading..]);
                escaped = body;
            }
        }
        if escaped.ends_with([' ', '\t']) && physical.end - source_at <= 128 {
            let bytes = self
                .state()
                .source
                .bytes_in(source_at..physical.end)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let tail = self.encoding().decode_region(&bytes, source_at)?.text;
            let tail = tail.trim_end_matches(['\r', '\n']);
            if tail == "\\"
                || tail.len() >= 2 && tail.bytes().all(|b| b == b' ')
                || line + 1 < self.state().source_hard_lines.len()
                    && self.file_format() != FileFormat::Mac
                    && tail.trim().is_empty()
                || body_prefix.trim_start().starts_with('#')
                    && tail.trim().bytes().all(|byte| byte == b'#')
            {
                let end = escaped.trim_end_matches([' ', '\t']).len();
                let spaces = escaped[end..]
                    .bytes()
                    .map(|b| if b == b' ' { "&#32;" } else { "&#9;" })
                    .collect::<String>();
                escaped.truncate(end);
                escaped.push_str(&spaces);
            }
        }
        let prefix = body_prefix.trim_start_matches([' ', '\t']);
        if prefix.is_empty() {
            let whitespace = escaped.len() - escaped.trim_start_matches([' ', '\t']).len();
            let body = &escaped[whitespace..];
            let digits = body.bytes().take_while(u8::is_ascii_digit).count();
            let punctuation = if body.starts_with(['-', '+']) {
                Some(whitespace)
            } else if (1..=9).contains(&digits)
                && matches!(body.as_bytes().get(digits), Some(b'.' | b')'))
            {
                Some(whitespace + digits)
            } else {
                None
            };
            if let Some(at) = punctuation {
                escaped.insert(at, '\\');
            }
        } else if prefix.len() <= 9
            && prefix.bytes().all(|byte| byte.is_ascii_digit())
            && escaped.starts_with(['.', ')'])
        {
            escaped.insert(0, '\\');
        }
        if self.format() == Format::Markdown && escaped.contains('\n') {
            escaped = escape_interior_line_starts(&escaped);
        }
        Ok(escaped)
    }

    /// The source from the last whitespace or `<` before `source_at` on its
    /// physical line, which decides whether an insertion there continues or
    /// begins an extended autolink. `None` means an unbroken run longer than
    /// the bounded scan.
    pub(super) fn autolink_prefix(&self, source_at: usize) -> Result<Option<String>, DocumentError> {
        const MAX_AUTOLINK_PREFIX_BYTES: usize = 2048;
        let lines = &self.state().source_hard_lines;
        let Some(physical) = lines.line_at_offset(source_at).and_then(|line| lines.get(line)) else {
            return Ok(None);
        };
        let mut start = source_at.saturating_sub(MAX_AUTOLINK_PREFIX_BYTES).max(physical.start);
        if matches!(self.encoding(), super::Encoding::Utf16Le | super::Encoding::Utf16Be) {
            start += (source_at - start) % 2;
        }
        let bytes = self.state().source.bytes_in(start..source_at).ok_or(DocumentError::AmbiguousProjection)?;
        let prefix = self.encoding().decode_region(&bytes, start)?.text;
        Ok(match prefix.rfind(|c: char| c.is_whitespace() || c == '<') {
            Some(at) => Some(prefix[at..].to_owned()),
            None => (start == physical.start).then_some(prefix),
        })
    }

    pub(super) fn prepare_formatted_payload_edits(
        &self,
        mut edits: Vec<FormattedPayloadEdit>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if edits.is_empty() {
            return Ok(self.no_op_prepared());
        }
        for edit in &edits {
            self.validate_range(&edit.range)?;
            self.validate_formatted_replacement_characters(&edit.range, edit.payload.text())?;
        }
        edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
        for pair in edits.windows(2) {
            let first = &pair[0].range;
            let second = &pair[1].range;
            if first.end > second.start
                || (first.is_empty() && second.is_empty() && first.start == second.start)
            {
                return Err(DocumentError::OverlappingEdits.into());
            }
        }

        let snapshot = self.hard_line_snapshot();
        let mut only_text_changing_payloads = true;
        edits.retain(|edit| {
            let captured = snapshot
                .capture(edit.range.clone())
                .expect("document range validation also validates payload capture boundaries");
            let changes_text = captured.text() != edit.payload.text();
            let keep = changes_text
                || captured.break_offsets() != edit.payload.break_offsets()
                || self
                    .decoding_diagnostics()
                    .iter()
                    .any(|diagnostic| ranges_overlap(&edit.range, &diagnostic.formatted_range));
            if keep && !changes_text {
                only_text_changing_payloads = false;
            }
            keep
        });
        if edits.is_empty() {
            return Ok(self.no_op_prepared());
        }

        let logical_edits = edits
            .iter()
            .map(FormattedPayloadEdit::text_edit)
            .collect::<Vec<_>>();
        let support = self.markdown_structural_support(&logical_edits, None)?;
        if !support.is_empty() {
            return self.prepare_markdown_supporting_patches(support, |doc| {
                doc.prepare_formatted_payload_edits(edits.clone())
            });
        }
        if edits.len() == 1 && !edits[0].payload.break_offsets().is_empty() {
            let edit = &edits[0];
            if let Some(prepared) = self.prepare_structural_replacement(
                edit.range.clone(), edit.payload.text(), |scratch, at| {
                    // A replaced paragraph boundary owns its following hidden
                    // prefixes even when the new payload supplies other breaks.
                    // Delete through the structural adapter before inserting in
                    // the surviving first paragraph's context.
                    let payload = FormattedTextPayload::new(&scratch.hard_line_snapshot(),
                        edit.payload.text(), edit.payload.break_offsets().to_vec())
                        .map_err(|_| DocumentError::FormattedPayloadCannotReproject)?;
                    scratch.prepare_formatted_payload_edits(vec![FormattedPayloadEdit::new(at..at, payload)])
                },
            )? { return Ok(prepared); }
        }
        if edits.iter().all(|edit| {
            edit.payload.break_offsets().iter().copied().eq(edit
                .payload
                .text()
                .match_indices('\n')
                .map(|(at, _)| at))
        }) {
            if let Some(prepared) = self.prepare_markdown_html_text_edits(&logical_edits)? {
                return Ok(prepared);
            }
        }
        let indented = self.indented_code_requiring_fences(&logical_edits)?;
        if !indented.is_empty() {
            return self.prepare_with_fenced_indented_code(&indented, |scratch| {
                let mut rebound = edits.clone();
                for edit in &mut rebound {
                    edit.payload = super::FormattedTextPayload::new(
                        &scratch.hard_line_snapshot(),
                        edit.payload.text(),
                        edit.payload.break_offsets().to_vec(),
                    )
                    .expect("rebinding preserves validated payload boundaries");
                }
                scratch.prepare_formatted_payload_edits(rebound)
            });
        }

        // Literal payloads with ordinary logical newlines have the same
        // graph as a text splice. Keep typing, IME and paste on the persistent
        // regional path; rich-payload verification must not flatten/reproject
        // an entire buffer for every inserted character or newline.
        if self.format().is_literal()
            && only_text_changing_payloads
            && edits.iter().all(|edit| {
                !edit.payload.text().contains('\r')
                    && edit.payload.break_offsets().iter().copied().eq(edit
                        .payload
                        .text()
                        .match_indices('\n')
                        .map(|(at, _)| at))
            })
        {
            let patches = self.translate_source_edits(
                logical_edits
                    .iter()
                    .zip(&edits)
                    .map(|(text, payload)| (text, Some(payload))),
            )?;
            return self.prepare_text_edits_with_patches(logical_edits, Some(patches));
        }

        let without_breaks = edits.iter().all(|edit| {
            !edit.payload.text().contains('\n') && edit.payload.break_offsets().is_empty()
        });
        if self.format().is_markdown() && without_breaks {
            if let Some(prepared) = self.prepare_structural_text_batch(&logical_edits)? {
                return Ok(prepared);
            }
            let patches = self.translate_source_edits(
                logical_edits
                    .iter()
                    .zip(&edits)
                    .map(|(text, payload)| (text, Some(payload))),
            )?;

            // Markdown reaches its bounded regional candidates through the same
            // text-edit preparation. An edit that route cannot verify, such as
            // a delimiter typed into a fenced list item, keeps the complete
            // reparse below as its reference behavior.
            if let Ok(prepared) =
                self.prepare_text_edits_with_patches(logical_edits.clone(), Some(patches))
            {
                return Ok(prepared);
            }
        }

        let text_edits = logical_edits;
        let persistent_edits = text_edits.iter()
            .map(|edit| (edit.range.clone(), edit.replacement.as_str()))
            .collect::<Vec<_>>();
        let (target_text, text_work) = self.projection().text_tree()
            .splice_prevalidated_batch_with_stats(&persistent_edits)
            .map_err(DocumentError::FormattedTextStorage)?;

        let mut source_patches = self.translate_source_edits(
            text_edits
                .iter()
                .zip(&edits)
                .map(|(text, payload)| (text, Some(payload))),
        )?;
        self.preserve_markdown_edit_boundaries(
            &text_edits,
            edits
                .iter()
                .filter(|edit| !edit.payload.break_offsets().is_empty())
                .map(|edit| &edit.range),
            &mut source_patches,
        )?;
        self.simplify_markdown_edit_spelling(&text_edits, &mut source_patches, BracketEscapes::Simplify)?;
        let repaired_utf16 =
            self.repair_incomplete_utf16_insertions(&text_edits, &mut source_patches)?;
        validate_source_patches(&mut source_patches)?;
        self.prevent_accidental_front_matter(&mut source_patches)?;
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let built = self.build_verified_text_edit_candidate(
            source,
            after_revision,
            &target_text,
            text_work,
            &text_edits,
            &source_patches,
            false,
            Some(&edits),
        ).map_err(|error| match error {
            ModelTransactionError::Document(DocumentError::VerificationFailed) =>
                ModelTransactionError::Document(DocumentError::FormattedPayloadCannotReproject),
            error => error,
        })?;
        // Text equality alone cannot distinguish literal LF from logical
        // hard-line boundaries. Verify the payload's break intention within
        // the proven parser window, including all retained breaks there.
        // A candidate without a contiguous window still needs the complete
        // check, including a batch of separately verified literal regions.
        {
            let (old_region, new_region) = built.reprojected_region.clone().unwrap_or_else(||
                (0..self.projection().text_tree().byte_len(), 0..target_text.byte_len()));
            let expected_hard_breaks = apply_payload_break_edits(
                &self.projection().hard_breaks_for_region(&old_region),
                &edits,
                &old_region,
                &new_region,
            )?;
            if built.state.projection.hard_breaks_for_region(&new_region) != expected_hard_breaks {
                return Err(DocumentError::FormattedPayloadCannotReproject.into());
            }
        }
        let mut candidate = built.state;
        if !built.block_ids_already_reconciled {
            candidate
                .projection
                .install_persistent_text_edits(self.projection(), &text_edits)
                .map_err(DocumentError::FormattedTextStorage)?;
        }
        let formatted_splices = text_edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map_splices = grapheme_closed_snapshot_map_splices(
            self.projection(),
            &candidate.projection,
            &text_edits,
        )?;
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            map_splices,
        )?;
        let next_projected_block_id = if built.block_ids_already_reconciled {
            built.next_projected_block_id
        } else { candidate
            .projection
            .install_reconciled_format_block_ids(
                self.format(),
                self.projection(),
                &text_edits,
                &text_position_map,
                self.next_projected_block_id,
                &source_patches,
            )
            .map_err(super::block_identity_document_error)? };
        let mut prepared = self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::TextEdits,
                source_patches,
                formatted_splices,
                projection_work: built.work,
                style_change: None,
                conversion_warnings: if repaired_utf16 {
                    vec![super::ConversionWarning::RepairedTruncatedUtf16]
                } else {
                    Vec::new()
                },
            },
            text_position_map,
            None,
            next_projected_block_id,
            PreparedPublication::State(candidate),
        );
        prepared.reprojected_region = built.reprojected_region;
        if text_edits.iter().all(|edit| edit.replacement.is_empty()) {
            self.record_structural_placeholders(&mut prepared)?;
        }
        Ok(prepared)
    }

    fn prepare_hard_line_transfer(
        &self,
        operation: HardLineTransfer,
        source_lines: Range<usize>,
        destination: usize,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let Some(plan) = transfer::plan(self, operation, source_lines, destination)? else {
            return Ok(self.no_op_prepared());
        };
        self.prepare_hard_line_transfer_plan(plan)
    }

    fn prepare_hard_line_transfer_plan(
        &self,
        mut plan: transfer::HardLineTransferPlan,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let mut source_patches = plan
            .source_patches
            .drain(..)
            .map(|patch| SourcePatch::primary(patch.range, patch.replacement))
            .collect::<Vec<_>>();
        validate_source_patches(&mut source_patches)?;
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let mut candidate = self.build_verified_candidate(
            source,
            self.state().file_format,
            self.state().file_format_origin,
            after_revision,
            CandidateVerification {
                expected_text: plan.expected_text.clone(),
                expected_hard_breaks: Some(&plan.expected_hard_breaks),
                mismatch_error: DocumentError::HardLineTransferProjectionMismatch,
            },
        )?;
        transfer::verify_projection(&candidate.projection, &plan)?;
        candidate
            .projection
            .install_persistent_text_edits(self.projection(), &plan.text_edits)
            .map_err(DocumentError::FormattedTextStorage)?;

        let formatted_splices = plan
            .text_edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map_splices = grapheme_closed_snapshot_map_splices(
            self.projection(),
            &candidate.projection,
            &plan.text_edits,
        )?;
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            map_splices,
        )?;
        let source_mode_styles = plan.expected_signatures.is_none().then(|| {
            (
                candidate.projection.style_sheet().clone(),
                candidate.projection.document_style().clone(),
            )
        });
        let next_projected_block_id = candidate
            .projection
            .install_transferred_block_ids(
                self.projection(),
                &plan.origins,
                self.next_projected_block_id,
            )
            .map_err(super::block_identity_document_error)?;
        if let Some((sheet, document_style)) = source_mode_styles {
            candidate.projection.install_configuration_styles(
                after_revision,
                sheet,
                document_style,
            );
        }
        let projection_work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::HardLineTransfer,
                source_patches,
                formatted_splices,
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }

    /// Decoding treats an encoded U+FEFF at the start of the source as a BOM.
    /// When an edit leaves visible U+FEFF content first in a document without
    /// a BOM, also write a BOM so that character reopens as displayed.
    fn protect_leading_feff(&self, patches: &mut Vec<SourcePatch>) -> Result<bool, ModelTransactionError> {
        let bom = self.encoding().bom_bytes();
        if bom.is_empty() || self.state().has_bom
            || !patches.iter().any(|patch| patch.part == SourcePartId::PRIMARY && patch.range.start < bom.len())
        {
            return Ok(false);
        }
        let mut ordered = patches.clone();
        if validate_source_patches(&mut ordered).is_err() {
            return Ok(false);
        }
        let Ok(source) = apply_source_patches(&self.state().source, &ordered) else { return Ok(false) };
        if source.bytes_in(0..bom.len().min(source.len())).as_deref() != Some(bom) {
            return Ok(false);
        }
        match patches.iter_mut().find(|patch| patch.part == SourcePartId::PRIMARY && patch.range.start == 0) {
            Some(first) => {
                let mut replacement = bom.to_vec();
                replacement.extend_from_slice(&first.replacement);
                first.replacement = replacement;
            }
            None => patches.insert(0, SourcePatch::primary(0..0, bom.to_vec())),
        }
        Ok(true)
    }

    fn prepare_source_only_patches(
        &self,
        mut patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if patches.is_empty() {
            return Ok(self.no_op_prepared());
        }
        validate_source_patches(&mut patches)?;
        self.prevent_accidental_front_matter(&mut patches)?;
        let source = apply_source_patches(&self.state().source, &patches)?;
        let revision = Revision(self.next_revision);
        let candidate = self.build_verified_candidate(
            source,
            self.file_format(),
            self.state().file_format_origin,
            revision,
            CandidateVerification {
                expected_text: self.text().to_owned(),
                expected_hard_breaks: None,
                mismatch_error: DocumentError::VerificationFailed,
            },
        )?;
        let map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        let work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            revision,
            ModelChangeSummary {
                kind: ModelChangeKind::SemanticStyle,
                source_patches: patches,
                formatted_splices: Vec::new(),
                projection_work: work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            map,
            None,
            self.next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }

    pub(super) fn prepare_visible_source_patches(
        &self,
        patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.prepare_visible_source_patches_with_policy(patches, false)
    }

    pub(super) fn prepare_visible_source_patches_with_policy(
        &self,
        patches: Vec<SourcePatch>,
        authored_syntax: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let mut edits = Vec::new();
        for patch in &patches {
            let start = self
                .projection()
                .map_source_boundary(
                    self.revision(),
                    patch.range.start,
                    BoundaryAffinity::Downstream,
                )
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            let end = self
                .projection()
                .map_source_boundary(self.revision(), patch.range.end, BoundaryAffinity::Upstream)
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            let decoded = self
                .encoding()
                .decode_region(&patch.replacement, patch.range.start)?;
            edits.push(TextEdit::new(
                start..end,
                normalize(&decoded, self.file_format()).text,
            ));
        }
        self.prepare_text_edits_with_patch_policy(edits, Some(patches), authored_syntax)
    }

    fn prepare_markdown_paragraph_style(
        &self,
        range: Range<usize>,
        style: StyleId,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        if !self.can_set_paragraph_style(range.clone(), &style) {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        if self.format().is_markdown() {
            if let Some(prepared) = self.prepare_exclusive_structural_style(
                range.clone(),
                structural_style::Assignment::Paragraph(style.clone()),
            )? {
                return Ok(prepared);
            }
        }
        self.prepare_markdown_paragraph_style_raw(range, style)
    }

    /// Resolve and decode the source hard line backing one projected hard line.
    ///
    /// Markdown's projection hides syntax, so a projected line maps through an
    /// insertion point rather than by index; every other format keeps them in
    /// step. Paragraph-style and list-style rewriting both need this and must
    /// agree on which source line they are about to edit.
    fn decoded_source_hard_line(
        &self,
        line: &Range<usize>,
        index: usize,
    ) -> Result<(Range<usize>, super::DecodedText), DocumentError> {
        let source_index = if self.format().is_markdown() {
            let source_at = self
                .projection()
                .source_insertion_point(line.start, true)
                .ok_or(DocumentError::AmbiguousProjection)?;
            self.state()
                .source_hard_lines
                .line_at_offset(source_at)
                .ok_or(DocumentError::AmbiguousProjection)?
        } else {
            index
        };
        let source_line = self
            .state()
            .source_hard_lines
            .get(source_index)
            .ok_or(DocumentError::VerificationFailed)?;
        let bytes = self
            .state()
            .source
            .bytes_in(source_line.clone())
            .ok_or(DocumentError::VerificationFailed)?;
        let decoded = self
            .state()
            .encoding
            .decode_region(&bytes, source_line.start)?;
        Ok((source_line, decoded))
    }

    fn prepare_markdown_paragraph_style_raw(
        &self,
        mut range: Range<usize>,
        style: StyleId,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {

        self.validate_range(&range)?;
        if !self.format().is_markdown() || !style.supports_markdown_paragraph_assignment() {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        // Alert styles name a quote treatment, as Block quote does; choosing
        // Block quote in an alert keeps the quote and removes the marker.
        if let Some(kind) = super::AlertKind::from_style(&style) {
            return self.prepare_markdown_alert(range, Some(kind));
        }
        if style.is_block_quote() && structural_style::selected_blocks(self, &range).iter()
            .any(|block| block.containers.first().is_some_and(|member| member.container.alert.is_some())) {
            return self.prepare_markdown_alert(range, None);
        }
        // A heading, code block, or list reset no longer owns a GFM task
        // marker. Remove that hidden syntax in the same transaction before
        // changing its leaf treatment. Wrapping the item in a quote retains it.
        if !style.is_block_quote() {
            let patches = structural_style::selected_blocks(self, &range).iter()
                .filter(|block| block.task_checkbox.is_some())
                .map(|block| self.remove_checkbox_source_patches(block))
                .collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect::<Vec<_>>();
            if !patches.is_empty() {
                return self.prepare_markdown_supporting_patches(patches, |document|
                    document.prepare_markdown_paragraph_style_raw(range.clone(), style.clone()));
            }
        }
        if style.is_code_block() {
            return self.prepare_markdown_code_style(&range, true);
        }
        if self.format() == Format::Markdown {
            let selected = structural_style::selected_blocks(self, &range);
            if !selected.is_empty() && selected.iter().all(|block| block.style == style
                && (style != self.projection().style_sheet().base_paragraph
                    || block.quote_depth == 0 && matches!(block.kind, super::BlockKind::Paragraph)
                        && !block.thematic_break)) {
                return Ok(self.no_op_prepared());
            }
            let identity = selected.iter().filter(|block| matches!(block.kind, super::BlockKind::Heading(_)))
                .map(|block| TextEdit::new(block.range.clone(), self.text()[block.range.clone()].to_owned()))
                .collect::<Vec<_>>();
            let support = self.markdown_structural_support(&identity, None)?;
            if !support.is_empty() {
                return self.prepare_markdown_supporting_patches(support, |scratch|
                    scratch.prepare_markdown_paragraph_style_raw(range.clone(), style.clone()));
            }
        }
        if self.format() == Format::Markdown {
            let selected = self
                .projection()
                .blocks_for_region(&range)
                .into_iter()
                .filter(|block| {
                    if range.is_empty() {
                        block.range.start <= range.start && range.start <= block.range.end
                    } else {
                        block.range.start < range.end && range.start < block.range.end
                    }
                })
                .collect::<Vec<_>>();
            if let (Some(first), Some(last)) = (selected.first(), selected.last()) {
                range = first.range.start..last.range.end;
            }
        }
        if style == self.projection().style_sheet().base_paragraph
            && !structural_style::selected_blocks(self, &range)
                .iter()
                .any(|block| block.style.0.starts_with("Heading"))
        {
            if let Some(prepared) = self.prepare_markdown_list_as_prose(&range)? {
                return Ok(prepared);
            }
            if structural_style::selected_blocks(self, &range)
                .iter()
                .any(|block| matches!(block.kind, super::BlockKind::ListItem { .. }))
            {
                return self.prepare_list_style_raw(range, None);
            }
        }
        if style.is_block_quote()
            || style.0 == "Paragraph"
                && self
                    .projection()
                    .blocks_for_region(&range)
                    .iter()
                    .any(|block| {
                        (block.style.is_block_quote() || block.quote_depth > 0)
                            && matches!(block.kind, super::BlockKind::Paragraph)
                            && !block.style.is_code_block()
                    })
        {
            return self.prepare_markdown_quote_style(range, style.is_block_quote());
        }
        let level = if style.0 == "Paragraph" {
            0
        } else {
            style
                .0
                .strip_prefix("Heading")
                .and_then(|level| level.parse::<u8>().ok())
                .filter(|level| (1..=6).contains(level))
                .ok_or(DocumentError::UnsupportedFormatting)?
        };
        let first = self
            .projection()
            .hard_line_at_offset(range.start)
            .ok_or(DocumentError::VerificationFailed)?;
        let prefix = if level == 0 {
            String::new()
        } else {
            format!("{} ", "#".repeat(usize::from(level)))
        };
        let mut edits = Vec::new();
        let mut patches = if self.format().is_markdown() {
            markdown_block_styles::support_patches(
                self,
                &range,
                self.format() == Format::Markdown && level > 0,
                level == 0,
            )?
        } else {
            Vec::new()
        };
        if self.format() == Format::Markdown && level > 0 {
            patches.extend(markdown_block_styles::protect_structured_body(self, &range, true)?);
        }
        let mut styled_source_lines = BTreeSet::new();
        for index in first..self.projection().hard_line_count() {
            let line = self
                .projection()
                .hard_line_range(index)
                .ok_or(DocumentError::VerificationFailed)?;
            if index != first && line.start >= range.end {
                break;
            }
            let (source_line, decoded) = self.decoded_source_hard_line(&line, index)?;
            if !styled_source_lines.insert(source_line.start) { continue; }
            let mut container_prefix = super::markdown_quotes::prefix(&decoded.text);
            let in_list = self
                .projection()
                .blocks_for_region(&line)
                .iter()
                .any(|block| matches!(block.kind, super::BlockKind::ListItem { .. }));
            if in_list {
                container_prefix = super::markdown_quotes::container_prefix(&decoded.text);
            }
            let body = &decoded.text[container_prefix..];
            let (old_prefix, _) = super::projection::markdown_block_prefix(body, 0, body.len());
            let old_prefix =
                super::markdown_blocks::marker_prefix_length(body).unwrap_or(old_prefix);
            // The parsed heading owner also admits a tab delimiter and a bare
            // opening marker. Keep those valid empty headings editable without
            // interpreting a literal prose prefix as structural syntax.
            let old_prefix = if self.projection().blocks_for_region(&line).iter()
                .any(|block| block.style.0.starts_with("Heading")) {
                let indent = body.bytes().take_while(|byte| *byte == b' ').count();
                let hashes = body[indent..].bytes().take_while(|byte| *byte == b'#').count();
                let end = indent + hashes;
                if indent <= 3 && (1..=6).contains(&hashes)
                    && body.as_bytes().get(end).is_none_or(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n')) {
                    end + usize::from(body.as_bytes().get(end).is_some_and(|byte| matches!(byte, b' ' | b'\t')))
                } else { old_prefix }
            } else { old_prefix };
            if level == 0 && self.format() == Format::Markdown {
                let tail = body.trim_end_matches(['\r', '\n', ' ', '\t']);
                let hashes = tail.bytes().rev().take_while(|byte| *byte == b'#').count();
                if hashes > 0 {
                    let before = &tail[..tail.len() - hashes];
                    if before.ends_with([' ', '\t']) {
                        // An empty heading can share the space between its
                        // opening and closing hashes. The prefix patch owns
                        // that space; removing it twice would overlap patches.
                        let closing_start = before.trim_end_matches([' ', '\t']).len().max(old_prefix);
                        let start = decoded.source_boundary(container_prefix + closing_start)
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        let end = decoded.source_boundary(container_prefix + body.trim_end_matches(['\r', '\n']).len())
                            .ok_or(DocumentError::AmbiguousProjection)?;
                        if !self.projection().provenance_contained_in_source(&(start..end)).iter()
                            .any(|span| !span.formatted.is_empty()) {
                            patches.push(SourcePatch::primary(start..end, Vec::new()));
                        }
                    }
                }
            }
            if body[..old_prefix] == prefix {
                continue;
            }
            let source_start = source_line.start
                + self
                    .encoding()
                    .encode_fragment(&decoded.text[..container_prefix])?
                    .len();
            let removed_bytes = self.encoding().encode_fragment(&body[..old_prefix])?.len();
            let inserted_prefix = if in_list && container_prefix > 0
                && !decoded.text[..container_prefix].ends_with([' ', '\t']) && !prefix.is_empty() {
                format!(" {prefix}")
            } else { prefix.clone() };
            patches.push(SourcePatch::primary(
                source_start..source_start + removed_bytes,
                self.state().encoding.encode_fragment(&inserted_prefix)?,
            ));
            // Block prefixes are hidden syntax: the visible row is unchanged.
            edits.push(TextEdit::new(line.start..line.start, String::new()));
        }
        if self.format() == Format::Markdown && level > 0 {
            self.prepare_markdown_heading_patches(patches, &range, &style)
        } else {
            self.prepare_text_edits_with_patches(edits, Some(patches))
        }
    }

    fn prepare_list_style(
        &self,
        range: Range<usize>,
        style: Option<super::ListStyle>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        if let Some(prepared) = self.prepare_task_list_style(&range, style)? { return Ok(prepared); }
        if style.is_none() && self.format().is_markdown()
            && structural_style::selected_blocks(self, &range).iter()
                .all(|block| !matches!(block.kind, super::BlockKind::ListItem { .. }))
        {
            return Ok(self.no_op_prepared());
        }
        if let Some(prepared) = self.prepare_exclusive_structural_style(
            range.clone(),
            structural_style::Assignment::List(style),
        )? {
            return Ok(prepared);
        }
        self.prepare_list_style_raw(range, style)
    }

    fn prepare_list_style_raw(
        &self,
        range: Range<usize>,
        style: Option<super::ListStyle>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        // Raw assignments are also used by contextual Paragraph resets and
        // code-style normalization, so marker removal belongs at this boundary.
        if style.is_none() && self.format().is_markdown() {
            let patches = structural_style::selected_blocks(self, &range).iter()
                .filter(|block| block.task_checkbox.is_some())
                .map(|block| self.remove_checkbox_source_patches(block))
                .collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect::<Vec<_>>();
            if !patches.is_empty() {
                return self.prepare_markdown_supporting_patches(patches, |document|
                    document.prepare_list_style_raw(range.clone(), style));
            }
        }
        if self.format() == Format::Markdown && style.is_some() {
            let identity = structural_style::selected_blocks(self, &range).into_iter()
                .filter(|block| matches!(block.kind, super::BlockKind::Heading(_)))
                .map(|block| TextEdit::new(block.range.clone(), self.text()[block.range.clone()].to_owned()))
                .collect::<Vec<_>>();
            let support = self.markdown_structural_support(&identity, None)?;
            if !support.is_empty() {
                return self.prepare_markdown_supporting_patches(support, |scratch|
                    scratch.prepare_list_style_raw(range.clone(), style));
            }
        }
        if style.is_none() {
            if let Some(prepared) = self.prepare_markdown_list_as_prose(&range)? {
                return Ok(prepared);
            }
        }

        if !matches!(
            self.format(),
            Format::PlainText | Format::Markdown
        ) {
            return Err(DocumentError::UnsupportedFormatting.into());
        }
        let first = self
            .projection()
            .hard_line_at_offset(range.start)
            .ok_or(DocumentError::VerificationFailed)?;
        let mut edits = Vec::new();
        let mut patches = if self.format().is_markdown() {
            markdown_block_styles::support_patches(
                self,
                &range,
                self.format() == Format::Markdown && style.is_some(),
                style.is_none(),
            )?
        } else {
            Vec::new()
        };
        if self.format() == Format::Markdown && style.is_some() {
            for block in structural_style::selected_blocks(self, &range) {
                if !matches!(block.kind, super::BlockKind::Paragraph) { continue; }
                let following = block.range.end + 1;
                if let Some(table) = self.projection().table_at(following)
                    .filter(|table| table.range.start == following) {
                    let body = self.projection().source_range(block.range.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    let row = self.state().source_hard_lines.line_at_offset(body.end)
                        .and_then(|index| self.state().source_hard_lines.get(index))
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    if row.end == table.source_range.start {
                        patches.push(SourcePatch::primary(row.end..row.end,
                            self.encoding().encode_fragment(self.file_format().spelling())?));
                    }
                }
            }
        }
        let mut ordinal = 1usize;
        let mut wrapped_code = BTreeSet::new();
        if self.format() == Format::Markdown && style.is_some() {
            patches.extend(markdown_block_styles::protect_structured_body(self, &range, false)?);
        }
        for index in first..self.projection().hard_line_count() {
            let line = self
                .projection()
                .hard_line_range(index)
                .ok_or(DocumentError::VerificationFailed)?;
            if index != first && line.start >= range.end {
                break;
            }
            if self.format() == Format::Markdown {
                if let Some(style) = style {
                    if let Some(block) = self.projection().blocks_for_region(&line).into_iter()
                        .find(|block| block.range.start <= line.start && line.end <= block.range.end
                            && block.style.is_code_block()
                            && !matches!(block.kind, super::BlockKind::ListItem { .. }))
                    {
                        if wrapped_code.insert(block.id) {
                            let prefix = match style {
                                super::ListStyle::Bullet => "- ".to_owned(),
                                super::ListStyle::Numbered => format!("{ordinal}. "),
                                super::ListStyle::Task => return Err(DocumentError::UnsupportedFormatting.into()),
                            };
                            for (range, text) in super::markdown_code::list_wrapper_patches(self, &block, &prefix)? {
                                patches.push(SourcePatch::primary(range,
                                    self.encoding().encode_fragment(&text)?));
                            }
                            ordinal += 1;
                        }
                        continue;
                    }
                }
            }
            let visible = self
                .projection()
                .text_tree()
                .slice(line.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let visible_body = visible.as_str();
            let (visible_prefix, visible_kind) =
                super::projection::markdown_block_prefix(visible_body, 0, visible_body.len());
            let indent = visible_body
                .bytes()
                .take_while(|byte| *byte == b' ')
                .count();
            let already_list = self
                .projection()
                .blocks_for_region(&line)
                .iter()
                .any(|block| {
                    block.range.start <= line.start
                        && line.end <= block.range.end
                        && matches!(block.kind, super::BlockKind::ListItem { .. })
                });
            let remove_visible = if self.format() == Format::Markdown {
                0
            } else if matches!(visible_kind, super::BlockKind::ListItem { .. })
            {
                visible_prefix
            } else if style.is_some() {
                indent
            } else {
                0
            };
            let prefix = match style {
                Some(_) if self.format() == Format::Markdown => String::new(),
                Some(super::ListStyle::Bullet) => format!("{}- ", " ".repeat(indent)),
                Some(super::ListStyle::Numbered) => format!("{}{ordinal}. ", " ".repeat(indent)),
                Some(super::ListStyle::Task) => return Err(DocumentError::UnsupportedFormatting.into()),
                None => {
                    if remove_visible > 0 && self.format() != Format::Markdown {
                        " ".repeat(indent)
                    } else {
                        String::new()
                    }
                }
            };
            ordinal += 1;
            if self.format() != Format::Markdown && visible_body[..remove_visible] == prefix {
                continue;
            }
            let (source_line, decoded) = self.decoded_source_hard_line(&line, index)?;
            let source_container = if self.format().is_markdown() {
                super::markdown_quotes::prefix(&decoded.text)
            } else {
                0
            };
            let source_body = &decoded.text[source_container..];
            let (source_prefix, source_kind) =
                super::projection::markdown_block_prefix(source_body, 0, source_body.len());
            let complete_marker = super::markdown_blocks::marker_prefix_length(source_body);
            let visible_indentation = self.format() == Format::Markdown && !already_list && indent > 0;
            let remove_source = if let Some(prefix) = complete_marker {
                prefix
            } else if matches!(source_kind, super::BlockKind::ListItem { .. })
            {
                source_prefix
            } else if style.is_some() && !visible_indentation {
                source_body.bytes().take_while(|byte| *byte == b' ').count()
            } else {
                0
            };
            // Five or more columns after a marker leave all but one of them
            // as visible text. A paragraph would trim that leading whitespace
            // or read it as indentation, so removal spells it as references.
            let visible_leading = if self.format() == Format::Markdown && style.is_none()
                && complete_marker.is_some()
                && !self.projection().blocks_for_region(&line).iter().any(|block| block.style.is_code_block())
            {
                source_body[remove_source..].bytes().take_while(|byte| matches!(byte, b' ' | b'\t')).count()
            } else {
                0
            };
            let removed_bytes = self
                .state()
                .encoding
                .encode_fragment(&source_body[..remove_source + visible_leading])?
                .len();
            let source_prefix = if self.format() == Format::Markdown {
                let indent = if visible_indentation { 0 } else {
                    source_body.bytes().take_while(|byte| *byte == b' ').count()
                };
                match style {
                    Some(super::ListStyle::Bullet) => format!("{}- ", " ".repeat(indent)),
                    Some(super::ListStyle::Numbered) => {
                        format!("{}{}. ", " ".repeat(indent), ordinal - 1)
                    }
                    Some(super::ListStyle::Task) => return Err(DocumentError::UnsupportedFormatting.into()),
                    None if index == first && line.is_empty() && complete_marker.is_some()
                        && source_body[remove_source..].bytes()
                            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                        && self.projection().blocks_for_region(&line).iter()
                        .any(|block| block.containers.iter().any(|member|
                            matches!(member.container.kind, super::ContainerKind::List { .. })
                                && !member.starts_here)) => {
                        // Bare blank rows after an item still belong to that
                        // list. Give the exited paragraph an explicit body so
                        // it immediately loses its list owner and indentation,
                        // including when another list item follows it.
                        format!("{}<span></span>", " ".repeat(indent))
                    }
                    None => " ".repeat(indent) + &source_body[remove_source..remove_source + visible_leading]
                        .bytes().map(|byte| if byte == b' ' { "&#32;" } else { "&#9;" }).collect::<String>(),
                }
            } else {
                prefix.clone()
            };
            if source_body[..remove_source] == source_prefix {
                continue;
            }
            let source_start = source_line.start
                + self
                    .encoding()
                    .encode_fragment(&decoded.text[..source_container])?
                    .len();
            patches.push(SourcePatch::primary(
                source_start..source_start + removed_bytes,
                self.state().encoding.encode_fragment(&source_prefix)?,
            ));
            edits.push(TextEdit::new(
                line.start..line.start + remove_visible,
                prefix,
            ));
        }
        patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
        let mut combined: Vec<SourcePatch> = Vec::new();
        for patch in patches {
            if let Some(previous) = combined.last_mut().filter(|previous| {
                previous.range.is_empty() && previous.range.start == patch.range.start
            }) {
                previous.range.end = patch.range.end;
                previous.replacement.extend(patch.replacement);
            } else {
                combined.push(patch);
            }
        }
        self.prepare_text_edits_with_patches(edits, Some(combined))
    }

    fn prepare_structural_list_enter(
        &self, at: usize,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if self.format() == Format::Markdown {
            if self.projection().table_cell_at(at).is_none()
                && super::edit_boundary::paragraph_at(self, at)?.is_some_and(|block| block.markdown_html)
            {
                return self.prepare_passive_html_break(at);
            }
            if let Some(prepared) = self.prepare_markdown_enter_at_block_start(at)? {
                return Ok(prepared);
            }
        }
        if let Some(prepared) = self.prepare_enter_at_folded_ending(at)? {
            return Ok(prepared);
        }
        if let Some(prepared) = self.prepare_markdown_quote_enter(at)? {
            return Ok(prepared);
        }
        if self.format() == Format::Markdown {
            return self.prepare_markdown_list_enter(at);
        }
        Err(DocumentError::UnsupportedFormatting.into())
    }

    fn prepare_semantic_style(
        &self,
        range: Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.validate_range(&range)?;
        if self.format() == Format::Markdown && !range.is_empty()
            && self.projection().table_cell_at(range.start).is_some_and(|(_,_,cell)| range.end <= cell.range.end)
            && (matches!(style, SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis)
                || self.raw_table_prose(&range)) {
            return self.prepare_table_semantic_style(range, style, enabled);
        }

        let code = style == SemanticInlineStyle::Code && enabled;
        if self.format() == Format::Markdown && !range.is_empty()
            && (code || matches!(style, SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis))
        {
            // Emphasis cannot cross a link label's boundary, so a selection
            // that only partly covers a link is styled on each side of it.
            // Code cannot contain a link at all, so it is split at every
            // link boundary it covers.
            let links = self.projection().style_spans_for_region(&range).into_iter()
                .filter(|span| span.application == StyleApplication::Automatic("Link".into()))
                .collect::<Vec<_>>();
            let mut splits = links.iter()
                .flat_map(|span| [span.range.start, span.range.end])
                .filter(|at| range.start < *at && *at < range.end)
                .collect::<Vec<_>>();
            splits.retain(|at| code || links.iter().any(|span|
                span.range.start == *at && range.end < span.range.end
                    || span.range.end == *at && span.range.start < range.start));
            let bodies = if code { vec![range.clone()] } else {
                self.projection().blocks_for_region(&range).into_iter()
                    .map(|block| range.start.max(block.range.start)..range.end.min(block.range.end))
                    .filter(|fragment| !fragment.is_empty())
                    .collect()
            };
            let fragments = bodies.into_iter()
                .flat_map(|fragment| {
                    let mut bounds = vec![fragment.start];
                    bounds.extend(splits.iter().copied().filter(|at| fragment.start < *at && *at < fragment.end));
                    bounds.push(fragment.end);
                    bounds.sort_unstable();
                    bounds.windows(2).map(|pair| pair[0]..pair[1]).collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            if fragments.len() > 1 || fragments.first().is_some_and(|fragment| fragment != &range) {
                let mut scratch = self.scratch_document();
                let mut composition = replacement::PatchComposition::new(self.source_byte_len());
                for fragment in fragments.into_iter().rev() {
                    let prepared = scratch.prepare_semantic_style(fragment, style, enabled)?;
                    for patch in prepared.summary.source_patches.iter().rev() {
                        composition.splice(patch.range(), patch.replacement());
                    }
                    scratch.commit_model_transaction(prepared)?;
                }
                // Paragraph separators have no character treatment. Each
                // selected body is verified separately, then published as one
                // source transaction with the same logical selection.
                let unchanged = self.projection().text_tree().slice(range.clone())
                    .map_err(DocumentError::FormattedTextStorage)?;
                return self.prepare_text_edits_with_patch_policy(
                    vec![TextEdit::new(range, unchanged)], Some(composition.source_patches()), true,
                );
            }
        }


        let Some(mut source_patches) =
            self.semantic_style_source_patches(&range, style, enabled)?
        else {
            return Ok(self.no_op_prepared());
        };
        let mut uncovered_wrap = false;
        if enabled
            && matches!(style, SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis)
        {
            let coverage = semantic_style_coverage(
                &self.projection().style_spans_for_region(&range),
                style,
            );
            uncovered_wrap = !coverage.iter().any(|span| ranges_overlap(span, &range));
            if !uncovered_wrap {
                // Author only the uncovered runs. The typing adapter can move
                // an adjacent closing delimiter, or repair it with passive
                // HTML when Markdown's delimiter rules require that.
                let mut scratch = self.scratch_document();
                let mut sources = replacement::PatchComposition::new(self.source_byte_len());
                for uncovered in subtract_style_coverage(&range, &coverage).into_iter().rev() {
                    let prepared = scratch.prepare_typing_markdown_style(uncovered, style, true)?;
                    for patch in prepared.summary.source_patches.iter().rev() {
                        sources.splice(patch.range(), patch.replacement());
                    }
                    scratch.commit_model_transaction(prepared)?;
                }
                source_patches = sources.source_patches();
            }
        }

        let prepared = self.prepare_semantic_style_patches(&range, style, enabled, source_patches);
        if uncovered_wrap
            && matches!(prepared, Err(ModelTransactionError::Document(DocumentError::VerificationFailed)))
        {
            for patches in self.repaired_semantic_style_wraps(&range, style)? {
                match self.prepare_semantic_style_patches(&range, style, enabled, patches) {
                    Err(ModelTransactionError::Document(DocumentError::VerificationFailed)) => {}
                    result => return result,
                }
            }
            return prepared;
        }
        if enabled || style != SemanticInlineStyle::Code
            || !matches!(prepared, Err(ModelTransactionError::Document(DocumentError::VerificationFailed)))
        {
            return prepared;
        }
        // Without its delimiters, code text can acquire Markdown meaning, such
        // as a label that a definition elsewhere resolves. Keep the characters
        // it showed: escape them, preferring literal spelling where the local
        // simplifier proves an escape unnecessary. That proof sees no
        // definitions outside its paragraph, so brackets may keep their escapes.
        for spelling in [CodeRemovalSpelling::Simplified, CodeRemovalSpelling::SimplifiedBrackets,
            CodeRemovalSpelling::Escaped]
        {
            let Some(patches) = self.escaped_code_removal_patches(&range, spelling)? else { break; };
            match self.prepare_semantic_style_patches(&range, style, enabled, patches) {
                Err(ModelTransactionError::Document(DocumentError::VerificationFailed)) => {}
                result => return result,
            }
        }
        prepared
    }

    /// Punctuation at a selection's edges decides whether new markers can
    /// open and close there, and literal `*` or `_` can join them into
    /// different runs. Escape those delimiter characters, or use passive HTML
    /// as for a selection with surrounding whitespace, escaping them there
    /// too only if they would still pair with each other.
    fn repaired_semantic_style_wraps(
        &self,
        range: &Range<usize>,
        style: SemanticInlineStyle,
    ) -> Result<Vec<Vec<SourcePatch>>, ModelTransactionError> {
        let selected = self.projection().text_tree().slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        // Other mismatches belong to the caller's own repairs, such as
        // spelling a bare link explicitly.
        let punctuation = |edge: Option<char>| edge.is_some_and(|ch| ch.is_ascii_punctuation());
        if !punctuation(selected.chars().next()) && !punctuation(selected.chars().last()) {
            return Ok(Vec::new());
        }
        let Some(source) = self.projection().source_range(range.clone()) else { return Ok(Vec::new()) };
        let bytes = self.state().source.bytes_in(source.clone()).ok_or(DocumentError::AmbiguousProjection)?;
        let authored = self.encoding().decode_region(&bytes, source.start)?.text;
        let encode = |text: &str| self.encoding().encode_fragment(text);
        let delimiter = |edge: Option<char>| matches!(edge, Some('*' | '_'));
        let (first, last) = (authored.chars().next(), authored.chars().last());
        let escape_first = authored == selected && delimiter(first);
        let escape_last = (authored == selected && delimiter(last) && authored.chars().nth(1).is_some())
            .then(|| encode(&last.unwrap().to_string()).map(|last| source.end - last.len()))
            .transpose()?;
        let wrap = |opening: &str, closing: &str, escaped: bool| -> Result<Vec<SourcePatch>, DocumentError> {
            let first = if escaped && escape_first { "\\" } else { "" };
            let mut patches = vec![SourcePatch::primary(source.start..source.start, encode(&format!("{opening}{first}"))?)];
            if let Some(at) = escape_last.filter(|_| escaped) {
                patches.push(SourcePatch::primary(at..at, encode("\\")?));
            }
            patches.push(SourcePatch::primary(source.end..source.end, encode(closing)?));
            Ok(patches)
        };
        let marker = preferred_markdown_style_marker(style);
        let (opening, closing) = if style == SemanticInlineStyle::Strong { ("<strong>", "</strong>") } else { ("<em>", "</em>") };
        if !escape_first && escape_last.is_none() {
            return Ok(vec![wrap(opening, closing, false)?]);
        }
        Ok(vec![wrap(marker, marker, true)?, wrap(opening, closing, false)?, wrap(opening, closing, true)?])
    }

    /// Replace a code span with its shown text as escaped prose. A span whose
    /// source crosses a line ending shows that ending as a space; rewriting it
    /// on one line would change more source than the treatment owns.
    fn escaped_code_removal_patches(
        &self,
        range: &Range<usize>,
        spelling: CodeRemovalSpelling,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        let source_range = self.projection().source_range(range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let Some((opening, closing)) = super::markdown_code::delimiter_ranges(self, &source_range)? else {
            return Ok(None);
        };
        let bytes = self.state().source.bytes_in(opening.start..closing.end)
            .ok_or(DocumentError::AmbiguousProjection)?;
        if self.encoding().decode_region(&bytes, opening.start)?.text.contains(['\n', '\r']) {
            return Ok(None);
        }
        let shown = self.projection().text_tree().slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let escaped = self.escape_markdown_source_text(opening.start, &shown)?;
        let mut patches = vec![SourcePatch::primary(opening.start..closing.end,
            self.encoding().encode_fragment(&escaped)?)];
        if spelling == CodeRemovalSpelling::Escaped {
            return Ok(Some(patches));
        }
        let brackets = if spelling == CodeRemovalSpelling::SimplifiedBrackets { BracketEscapes::Keep }
            else { BracketEscapes::Simplify };
        self.simplify_markdown_edit_spelling(&[TextEdit::new(range.clone(), shown.to_string())], &mut patches, brackets)?;
        Ok(Some(patches))
    }

    fn prepare_semantic_style_patches(
        &self,
        range: &Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
        mut source_patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let range = range.clone();
        validate_source_patches(&mut source_patches)?;
        self.prevent_accidental_front_matter(&mut source_patches)?;
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let unchanged = self
            .projection()
            .text_tree()
            .slice(range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        let edits = [TextEdit::new(range.clone(), unchanged)];
        let built = self.build_verified_text_edit_candidate(
            source,
            after_revision,
            self.projection().text_tree(),
            FormattedTextSpliceStats::default(),
            &edits,
            &source_patches,
            false,
            None,
        )?;
        let verification_range = if built.work.scope == ProjectionWorkScope::RegionalHardLines {
            self.line_local_projection_region(&edits, &source_patches)?
                .map(|region| region.old_formatted)
        } else {
            None
        };
        let candidate = built.state;
        let before_styles = verification_range
            .as_ref()
            .map(|region| self.projection().style_spans_for_region(region));
        let after_styles = verification_range
            .as_ref()
            .map(|region| candidate.projection.style_spans_for_region(region));
        if !semantic_style_edit_was_exactly_projected(
            before_styles
                .as_deref()
                .unwrap_or_else(|| self.projection().style_spans()),
            after_styles
                .as_deref()
                .unwrap_or_else(|| candidate.projection.style_spans()),
            &range,
            style,
            enabled,
        ) {
            return Err(DocumentError::VerificationFailed.into());
        }
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        let projection_work = built.work;
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::SemanticStyle,
                source_patches,
                formatted_splices: Vec::new(),
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            built.next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }

    /// Cheap, source-aware validation for menu and command presentation. It
    /// performs the exact local capability checks used by preparation without
    /// constructing or projecting a candidate document.
    pub(crate) fn semantic_style_edit_capability(
        &self,
        range: Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
    ) -> Result<(), ModelTransactionError> {

        self.validate_range(&range)?;
        if self.format() == Format::Markdown && !range.is_empty()
            && self.projection().table_cell_at(range.start).is_some_and(|(_,_,cell)| range.end <= cell.range.end)
            && matches!(style, SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis) {
            for fragment in self.table_style_fragments(&range)? {
                let spans = self.projection().style_spans_for_region(&fragment);
                let containing = spans.iter().find(|span|
                    application_has_semantic_style(&span.application, style)
                        && span.range.start <= fragment.start && fragment.end <= span.range.end);
                if enabled == containing.is_some() { continue; }
                if !enabled {
                    let source = self.projection().source_range(containing.unwrap().range.clone())
                        .ok_or(DocumentError::AmbiguousProjection)?;
                    self.markdown_style_removal_patches(&source, style)?;
                } else {
                    self.projection().source_range(fragment.clone()).ok_or(DocumentError::AmbiguousProjection)?;
                    if spans.iter().any(|span| span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
                        && (span.range.start < fragment.start || fragment.end < span.range.end)) {
                        return Err(DocumentError::UnsupportedFormatting.into());
                    }
                }
            }
            return Ok(());
        }
        self.semantic_style_source_patches(&range, style, enabled)
            .map(|_| ())
    }

    /// Return the minimal source patches for an authorized Markdown semantic
    /// style edit. `None` is an already-satisfied or empty no-op.
    fn semantic_style_source_patches(
        &self,
        range: &Range<usize>,
        style: SemanticInlineStyle,
        enabled: bool,
    ) -> Result<Option<Vec<SourcePatch>>, ModelTransactionError> {
        self.validate_range(range)?;
        if range.is_empty() {
            return Ok(None);
        }

        if self.state().kind != super::ProjectionKind::Preview {
            return Err(DocumentError::UnsupportedFormatting.into());
        }

        let spans = self.projection().style_spans_for_region(range);
        let html_body = self.projection().blocks_for_region(range).iter()
            .any(|block| block.markdown_html && block.range.start <= range.start && range.end <= block.range.end);
        if !enabled && html_body
            && matches!(style, SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis)
            && subtract_style_coverage(range, &semantic_style_coverage(&spans, style)).is_empty()
        {
            let mut patches = Vec::new();
            for run in self.markdown_html_style_source_runs(range)? {
                patches.extend(self.markdown_style_removal_patches(&run, style)?);
            }
            return Ok(Some(patches));
        }
        let matching = spans
            .iter()
            .filter(|span| {
                application_has_semantic_style(&span.application, style)
                    && span.range.start <= range.start
                    && range.end <= span.range.end
            })
            .collect::<Vec<_>>();
        if enabled
            && subtract_style_coverage(range, &semantic_style_coverage(&spans, style)).is_empty()
        {
            return Ok(None);
        }
        if !enabled {
            let exact_count = matching.iter().filter(|span| &span.range == range).count();
            match exact_count {
                1 => {}
                0 => return Err(DocumentError::UnsupportedFormatting.into()),
                _ => return Err(DocumentError::AmbiguousProjection.into()),
            }
        }
        if enabled
            && spans
                .iter()
                .any(|span| span.range.start < range.end && range.start < span.range.end
                && (!matches!(style, SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis)
                    || span.application == StyleApplication::Semantic(SemanticInlineStyle::Code))
                // Code may style a link's text from inside its label.
                && !(style == SemanticInlineStyle::Code
                    && span.application == StyleApplication::Automatic("Link".into())
                    && span.range.start <= range.start && range.end <= span.range.end))
        {
            return Err(DocumentError::OverlappingFormatting.into());
        }

        let source_range = self
            .projection()
            .source_range(range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let source_patches = if enabled {
            let selected = self.projection().text_tree().slice(range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            if self.raw_table_prose(range)
                || matches!(style, SemanticInlineStyle::Strong | SemanticInlineStyle::Emphasis)
                    && (selected.trim() != selected || html_body)
            {
                // HTML scopes must be nested inside existing tags. Wrapping
                // each contiguous contributing source run keeps hidden owner
                // boundaries intact, including a selection crossing </ins>.
                let runs = if html_body { self.markdown_html_style_source_runs(range)? }
                    else { vec![source_range] };
                let (opening, closing) = match style {
                    SemanticInlineStyle::Strong => ("<strong>", "</strong>"),
                    SemanticInlineStyle::Emphasis => ("<em>", "</em>"),
                    SemanticInlineStyle::Code => ("<code>", "</code>"),
                };
                let mut patches = Vec::with_capacity(runs.len() * 2);
                for run in runs {
                    patches.push(SourcePatch::primary(run.start..run.start, self.encoding().encode_fragment(opening)?));
                    patches.push(SourcePatch::primary(run.end..run.end, self.encoding().encode_fragment(closing)?));
                }
                return Ok(Some(patches));
            }
            if style == SemanticInlineStyle::Code {
                // Code text is literal: escapes and references in selected
                // prose become the characters they show.
                let bytes = self.state().source.bytes_in(source_range.clone())
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let authored = self.encoding().decode_region(&bytes, source_range.start)?.text;
                if authored != selected && !authored.contains(['\n', '\r']) {
                    let ticks = "`".repeat(selected.split(|ch| ch != '`').map(str::len).max().unwrap_or(0) + 1);
                    let pad = if selected.starts_with('`') || selected.ends_with('`')
                        || selected.starts_with(' ') && selected.ends_with(' ') && !selected.trim().is_empty() { " " } else { "" };
                    return Ok(Some(vec![SourcePatch::primary(source_range,
                        self.encoding().encode_fragment(&format!("{ticks}{pad}{selected}{pad}{ticks}"))?)]));
                }
            }
            let marker_bytes = self
                .state()
                .encoding
                .encode_fragment(preferred_markdown_style_marker(style))?;
            vec![
                SourcePatch::primary(source_range.start..source_range.start, marker_bytes.clone()),
                SourcePatch::primary(source_range.end..source_range.end, marker_bytes.clone()),
            ]
        } else {
            self.markdown_style_removal_patches(&source_range, style)?
        };
        Ok(Some(source_patches))
    }

    fn markdown_html_style_source_runs(&self, range: &Range<usize>) -> Result<Vec<Range<usize>>, DocumentError> {
        let mut runs: Vec<Range<usize>> = Vec::new();
        for span in self.projection().provenance_for_region(range) {
            let visible = span.formatted.start.max(range.start)..span.formatted.end.min(range.end);
            if visible.is_empty() { continue; }
            let source = self.projection().source_range(visible)
                .ok_or(DocumentError::AmbiguousProjection)?;
            if let Some(previous) = runs.last_mut().filter(|previous| previous.end == source.start) {
                previous.end = source.end;
            } else if runs.last() != Some(&source) { runs.push(source); }
        }
        if runs.is_empty() { return Err(DocumentError::AmbiguousProjection); }
        Ok(runs)
    }

    /// Locate the exact delimiter spelling which produced one projected
    /// Markdown style span. The formatted range is first mapped through its
    /// source provenance; only the small adjacent source slices are then
    /// inspected. This deliberately does not infer syntax from flattened
    /// formatted text, which cannot distinguish `**` from `__` (or `*` from
    /// `_`) and is not the persistence authority.
    fn markdown_style_removal_patches(
        &self,
        source_range: &Range<usize>,
        style: SemanticInlineStyle,
    ) -> Result<Vec<SourcePatch>, ModelTransactionError> {
        if style == SemanticInlineStyle::Code {
            if let Some((opening, closing)) = super::markdown_code::delimiter_ranges(self, source_range)? {
                return Ok(vec![
                    SourcePatch::primary(opening, Vec::new()),
                    SourcePatch::primary(closing, Vec::new()),
                ]);
            }
        }
        let mut matches = Vec::new();
        for marker in markdown_style_markers(style) {
            let marker_bytes = self.state().encoding.encode_fragment(marker)?;
            let Some(opening_start) = source_range.start.checked_sub(marker_bytes.len()) else {
                continue;
            };
            let Some(closing_end) = source_range.end.checked_add(marker_bytes.len()) else {
                continue;
            };
            if closing_end > self.state().source.len() {
                continue;
            }
            let opening = opening_start..source_range.start;
            let closing = source_range.end..closing_end;
            let opening_matches = self
                .state()
                .source
                .bytes_in(opening.clone())
                .is_some_and(|bytes| bytes == marker_bytes);
            let closing_matches = self
                .state()
                .source
                .bytes_in(closing.clone())
                .is_some_and(|bytes| bytes == marker_bytes);
            if opening_matches && closing_matches {
                matches.push((opening, closing));
            }
        }

        let tags: &[(&str, &str)] = if style == SemanticInlineStyle::Code {
            &[("<code>", "</code>")]
        } else if style == SemanticInlineStyle::Strong {
            &[("<strong>", "</strong>"), ("<b>", "</b>")]
        } else {
            &[("<em>", "</em>"), ("<i>", "</i>")]
        };
        for (open, close) in tags {
            let a = self.encoding().encode_fragment(open)?;
            let b = self.encoding().encode_fragment(close)?;
            if let Some(start) = source_range.start.checked_sub(a.len()) {
                let opening = start..source_range.start;
                let closing = source_range.end..source_range.end + b.len();
                if self.state().source.bytes_in(opening.clone()).as_ref() == Some(&a)
                    && self.state().source.bytes_in(closing.clone()).as_ref() == Some(&b)
                {
                    matches.push((opening, closing));
                }
            }
        }
        if matches.is_empty() {
            let mut inner = source_range.clone();
            for _ in 0..64 {
                let mut enclosing = None;
                for name in ["strong", "b", "em", "i", "ins", "sup", "sub", "del", "s"] {
                    let opening_bytes = self.encoding().encode_fragment(&format!("<{name}>"))?;
                    let closing_bytes = self.encoding().encode_fragment(&format!("</{name}>"))?;
                    let Some(start) = inner.start.checked_sub(opening_bytes.len()) else { continue; };
                    let opening = start..inner.start;
                    let closing = inner.end..inner.end + closing_bytes.len();
                    if self.state().source.bytes_in(opening.clone()).as_ref() == Some(&opening_bytes)
                        && self.state().source.bytes_in(closing.clone()).as_ref() == Some(&closing_bytes) {
                        enclosing = Some((name, opening, closing));
                        break;
                    }
                }
                let Some((name, opening, closing)) = enclosing else { break; };
                let target = match style {
                    SemanticInlineStyle::Strong => matches!(name, "strong" | "b"),
                    SemanticInlineStyle::Emphasis => matches!(name, "em" | "i"),
                    SemanticInlineStyle::Code => false,
                };
                if target {
                    matches.push((opening, closing));
                    break;
                }
                inner = opening.start..closing.end;
            }
        }
        match matches.as_slice() {
            [(opening, closing)] => Ok(vec![
                SourcePatch::primary(opening.clone(), Vec::new()),
                SourcePatch::primary(closing.clone(), Vec::new()),
            ]),
            [] => Err(DocumentError::UnsupportedFormatting.into()),
            _ => Err(DocumentError::AmbiguousProjection.into()),
        }
    }

    fn prepare_physical_source(
        &self,
        range: Range<usize>,
        replacement: String,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.source_point(range.start)?;
        self.source_point(range.end)?;
        self.reject_byte_order_mark_edit(&range)?;
        if range.start > range.end {
            return Err(DocumentError::InvalidRange {
                start: range.start,
                end: range.end,
                length: self.source_byte_len(),
            }
            .into());
        }
        let encoded = self.encoding().encode_fragment(&replacement.replace(
            "\n",
            match self.file_format() {
                FileFormat::Unix => "\n",
                FileFormat::Dos => "\r\n",
                FileFormat::Mac => "\r",
            },
        ))?;
        if self
            .state()
            .source
            .bytes_in(range.clone())
            .is_some_and(|original| original == encoded)
        {
            return Ok(self.no_op_prepared());
        }
        let patches = vec![SourcePatch::primary(range.clone(), encoded)];
        // Identity text projections use the existing line-local incremental
        // path. Source syntax edits in rich/cooked formats may reinterpret
        // following grammar and therefore require authoritative reprojection.
        if matches!(self.format(), Format::PlainText | Format::Code) {
            let start = self
                .projection()
                .map_source_boundary(self.revision(), range.start, BoundaryAffinity::Downstream)
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            let end = self
                .projection()
                .map_source_boundary(self.revision(), range.end, BoundaryAffinity::Upstream)
                .map_err(|_| DocumentError::AmbiguousProjection)?
                .formatted_offset;
            return self.prepare_text_edits_with_patches(
                vec![TextEdit::new(start..end, replacement)],
                Some(patches),
            );
        }
        self.prepare_reprojected_source_patches(patches)
    }

    /// An artifact's byte-order mark is metadata that only the BOM policy
    /// changes. A source edit beginning inside it would split it or move it
    /// into the text as a visible U+FEFF.
    fn reject_byte_order_mark_edit(&self, range: &Range<usize>) -> Result<(), DocumentError> {
        let bom = if self.state().has_bom { self.encoding().bom_bytes().len() } else { 0 };
        if range.start < bom {
            return Err(DocumentError::InvalidRange { start: range.start, end: range.end, length: self.source_byte_len() });
        }
        Ok(())
    }

    fn prepare_physical_source_patches(
        &self,
        patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        for patch in patches.iter().filter(|patch| patch.part == SourcePartId::PRIMARY) {
            self.reject_byte_order_mark_edit(&patch.range)?;
        }
        if self.format().is_literal() {
            self.prepare_visible_source_patches(patches)
        } else {
            if !self.protect_leading_feff(&mut patches.clone())? {
                if let Ok(Some(prepared)) = self.prepare_regional_wysiwyg_prose_patches(patches.clone()) {
                    return Ok(prepared);
                }
            }
            self.prepare_reprojected_source_patches(patches)
        }
    }

    /// Reordering ordinary prose continuation lines changes folded text, but
    /// cannot affect another owner when both paragraph separators stay intact.
    /// Prove that one bounded body parses independently before deriving the
    /// visible edit; the declared source patches remain the mutation authority.
    fn prepare_regional_wysiwyg_prose_patches(
        &self,
        mut patches: Vec<SourcePatch>,
    ) -> Result<Option<PreparedModelTransaction>, ModelTransactionError> {
        if self.format() != Format::Markdown || patches.is_empty() { return Ok(None); }
        validate_source_patches(&mut patches)?;
        let start = self.visible_point_for_source(patches[0].range.start, false)?;
        let end = self.visible_point_for_source(patches.last().unwrap().range.end, true)?;
        if start > end { return Ok(None); }
        let projection = self.projection();
        let Some(line) = projection.hard_line_at_offset(start) else { return Ok(None); };
        let Some(row) = projection.hard_line_range(line) else { return Ok(None); };
        let Some(owner) = projection.blocks_for_region(&row).into_iter().find(|block|
            block.range == row && !row.is_empty() && block.kind == super::BlockKind::Paragraph
                && block.style.0 == "Paragraph" && block.quote_depth == 0
                && block.containers.is_empty() && !block.markdown_html && !block.thematic_break)
            else { return Ok(None); };
        if end > owner.range.end || owner.range.len() > 32768 { return Ok(None); }
        let Some(contributors) = projection.source_range(owner.range.clone()) else { return Ok(None); };
        if contributors.is_empty() { return Ok(None); }
        let first = self.physical_line_index_at_source(contributors.start)?;
        let last = self.physical_line_index_at_source(contributors.end - 1)?;
        // Include edge delimiters such as emphasis, while excluding the final
        // ending and the following blank separator row from the authored body.
        let body = self.physical_line_ranges(first)?.0.start..self.physical_line_ranges(last)?.1.end;
        if body.len() > 32768 || patches.iter().any(|patch|
            patch.part != SourcePartId::PRIMARY || patch.range.start < body.start || patch.range.end > body.end) {
            return Ok(None);
        }
        let new_end = rebase_source_boundary(body.end, &patches, Association::AfterInsertion)?;
        if new_end < body.start || new_end - body.start > 32768 { return Ok(None); }
        let old_bytes = self.source_bytes_in(body.clone())?;
        let old_decoded = self.encoding().decode_region(&old_bytes, body.start)?;
        // References and passive HTML need surrounding definition/ownership
        // context; this proof deliberately covers ordinary prose only.
        if old_decoded.text.contains(['[', '<']) { return Ok(None); }
        let at_start = body.start == self.projection().source_content_start();
        let old_local = project_band(&normalize(&old_decoded, self.file_format()), Format::Markdown,
            self.revision(), body.start, body.end, at_start);
        let old = projection.text_tree().slice(owner.range.clone())
            .map_err(DocumentError::FormattedTextStorage)?;
        if old_local.text() != old || old_local.block_records().len() != 1
            || old_local.block_records()[0].attributes != owner.attributes
            || markdown_region_signature(projection, &owner.range)
                != markdown_region_signature(&old_local, &(0..old.len())) {
            return Ok(None);
        }
        let source = apply_source_patches(&self.state().source, &patches)?;
        let Some(new_bytes) = source.bytes_in(body.start..new_end) else { return Ok(None); };
        let new_decoded = self.encoding().decode_region(&new_bytes, body.start)?;
        if new_decoded.text.contains(['[', '<']) { return Ok(None); }
        let new_local = project_band(&normalize(&new_decoded, self.file_format()), Format::Markdown,
            Revision(self.next_revision), body.start, new_end, at_start);
        let new = new_local.text();
        if new.is_empty() || new.contains(['\n', '\r']) || new_local.blocks().len() != 1
            || new_local.blocks()[0].attributes != owner.attributes {
            return Ok(None);
        }
        let prefix = old.grapheme_indices(true).zip(new.graphemes(true))
            .take_while(|((_, left), right)| left == right)
            .map(|((at, item), _)| at + item.len()).last().unwrap_or(0);
        let suffix = old[prefix..].graphemes(true).rev().zip(new[prefix..].graphemes(true).rev())
            .take_while(|(left, right)| left == right).map(|(item, _)| item.len()).sum::<usize>();
        let edit = TextEdit::new(owner.range.start + prefix..owner.range.end - suffix,
            &new[prefix..new.len() - suffix]);
        if self.markdown_edit_needs_reference_context(std::slice::from_ref(&edit))
            || self.line_local_projection_region_with_context(std::slice::from_ref(&edit), &patches, true)?.is_none() {
            return Ok(None);
        }
        let prepared = self.prepare_text_edits_with_patch_policy(vec![edit], Some(patches.clone()), true)?;
        if prepared.summary.source_patches != patches { return Ok(None); }
        Ok(Some(prepared))
    }

    fn prepare_physical_source_relocation(
        &self,
        patches: Vec<SourcePatch>,
        relocations: Vec<(Range<usize>, usize)>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        for (source, _) in &relocations {
            self.source_point(source.start)?;
            self.source_point(source.end)?;
            if source.start > source.end {
                return Err(DocumentError::InvalidRange {
                    start: source.start, end: source.end, length: self.source_byte_len(),
                }.into());
            }
        }
        let mut prepared = self.prepare_physical_source_patches(patches)?;
        if prepared.before_revision == prepared.after_revision { return Ok(prepared); }
        let candidate = self.prepared_candidate_document(&prepared)?;
        // A BOM added for leading U+FEFF content shifts every destination.
        let bom_shift = if candidate.has_bom() && !self.has_bom() { self.encoding().bom_bytes().len() } else { 0 };
        let relocations = relocations.into_iter()
            .map(|(source, destination)| (source, destination + bom_shift))
            .collect::<Vec<_>>();
        for (source, destination) in &relocations {
            let destination_end = destination.checked_add(source.len()).ok_or(PositionError::ArithmeticOverflow)?;
            if candidate.source_bytes_in(*destination..destination_end)? != self.source_bytes_in(source.clone())? {
                return Err(DocumentError::HardLineTransferProjectionMismatch.into());
            }
        }
        self.attach_prepared_source_map(&mut prepared)?;
        let source_map = prepared.text_position_map.source_position_map()
            .ok_or(DocumentError::AmbiguousProjection)?.clone()
            .with_relocated_content(relocations.clone())?;

        if self.format().is_literal() {
            // Literal contributors are affine within each selected source
            // interval. Resolve only those local ranges, avoiding flattening
            // the entire document to recover a small moved/sorted region.
            let mut formatted = Vec::new();
            for (source, destination) in relocations {
                let boundary = |projection: &FormattedDocument, revision, at, affinity| {
                    projection.map_source_boundary(revision, at, affinity)
                        .map(|point| point.formatted_offset)
                        .map_err(|_| DocumentError::AmbiguousProjection)
                };
                let start = boundary(self.projection(), self.revision(), source.start, BoundaryAffinity::Downstream)?;
                let end = boundary(self.projection(), self.revision(), source.end, BoundaryAffinity::Upstream)?;
                let new_start = boundary(candidate.projection(), candidate.revision(), destination, BoundaryAffinity::Downstream)?;
                let new_end = boundary(candidate.projection(), candidate.revision(), destination + source.len(), BoundaryAffinity::Upstream)?;
                self.text_point(start)?; self.text_point(end)?;
                candidate.text_point(new_start)?; candidate.text_point(new_end)?;
                if end - start != new_end - new_start
                    || self.projection().text_tree().slice(start..end).map_err(DocumentError::FormattedTextStorage)?
                        != candidate.projection().text_tree().slice(new_start..new_end).map_err(DocumentError::FormattedTextStorage)? {
                    return Err(DocumentError::HardLineTransferProjectionMismatch.into());
                }
                formatted.push((start..end, new_start));
            }
            let mut changed = Vec::new();
            let mut shift = 0i128;
            for patch in &prepared.summary.source_patches {
                let start = usize::try_from(patch.range.start as i128 + shift)
                    .map_err(|_| PositionError::ArithmeticOverflow)?;
                let end = start.checked_add(patch.replacement.len()).ok_or(PositionError::ArithmeticOverflow)?;
                let projection = candidate.projection();
                if let Some((first, last)) = projection.nearest_text_boundary_for_source(start, true)
                    .zip(projection.nearest_text_boundary_for_source(end, false)) {
                    changed.push(first.min(last)..first.max(last));
                }
                shift += patch.replacement.len() as i128 - patch.range.len() as i128;
            }
            if let PreparedPublication::State(state) = &mut prepared.publication {
                state.projection.install_relocated_text_storage(self.projection(), &formatted)
                    .map_err(DocumentError::FormattedTextStorage)?;
                prepared.next_projected_block_id_after = state.projection.install_relocated_literal_line_ids(
                    self.projection(), &formatted, &changed, prepared.next_projected_block_id_after,
                ).map_err(super::block_identity_document_error)?;
            }
            prepared.text_position_map = prepared.text_position_map.clone()
                .with_relocated_content(formatted)?.with_source_position_map(source_map);
            prepared.summary.kind = ModelChangeKind::HardLineTransfer;
            return Ok(prepared);
        }

        // A derived visible edit can also cover unchanged source contributors
        // displaced within the same folded paragraph. Recover them inside the
        // actual changed bands alongside the explicitly relocated bodies;
        // never inspect their unrelated prefix or the gap between bands.
        let mut old_ranges = self.projection().source_grapheme_lookup_ranges(
            relocations.iter().map(|(source, _)| source.clone()),
        ).map_err(DocumentError::FormattedTextStorage)?;
        old_ranges.extend(prepared.summary.formatted_splices.iter().map(Splice::old_range));
        let old_ranges = self.projection().grapheme_lookup_ranges(old_ranges)
            .map_err(DocumentError::FormattedTextStorage)?;
        let mut preserved = Vec::new();
        for range in old_ranges {
            for (at, item, source) in self.projection().source_grapheme_ranges_in(&range)
                .map_err(DocumentError::FormattedTextStorage)? {
                let Some(source) = source else { continue; };
                let Some(mapped) = source_map.preserved_content_ranges(source)? else { continue; };
                let [mapped] = mapped.as_slice() else { continue; };
                preserved.push((at, item, mapped.clone()));
            }
        }
        // An unchanged folded ending may now render just outside the new edit
        // band. Its exact mapped source contributor supplies the lookup scope.
        let new_ranges = candidate.projection().source_grapheme_lookup_ranges(
            preserved.iter().map(|(_, _, source)| source.clone()),
        ).map_err(DocumentError::FormattedTextStorage)?;
        let mut targets = std::collections::HashMap::new();
        for range in new_ranges {
            for (at, item, source) in candidate.projection().source_grapheme_ranges_in(&range)
                .map_err(DocumentError::FormattedTextStorage)? {
                if let Some(source) = source {
                    let key = (source.start, source.end);
                    targets.entry(key).and_modify(|entry| *entry = None)
                        .or_insert(Some((at, item)));
                }
            }
        }
        let mut relocated: Vec<(Range<usize>, usize)> = Vec::new();
        for (at, item, mapped) in preserved {
            let Some(Some((new_at, new_item))) = targets.get(&(mapped.start, mapped.end)) else { continue; };
            if item != *new_item { continue; }
            if let Some((previous, target)) = relocated.last_mut() {
                if previous.end == at && *target + previous.len() == *new_at {
                    previous.end += item.len();
                    continue;
                }
            }
            relocated.push((at..at + item.len(), *new_at));
        }
        if let PreparedPublication::State(state) = &mut prepared.publication {
            state.projection.install_relocated_text_storage(self.projection(), &relocated)
                .map_err(DocumentError::FormattedTextStorage)?;
        }
        prepared.text_position_map = prepared.text_position_map.clone()
            .with_relocated_content(relocated)?.with_source_position_map(source_map);
        prepared.summary.kind = ModelChangeKind::HardLineTransfer;
        Ok(prepared)
    }

    pub(super) fn prepare_reprojected_source_patches(
        &self,
        mut patches: Vec<SourcePatch>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if patches.is_empty() {
            return Ok(self.no_op_prepared());
        }
        validate_source_patches(&mut patches)?;
        // A source intention has no expected formatted text: the bounded
        // reprojection is the result, and complete reprojection is the
        // fallback. Errors from a bounded attempt only decline it. A new BOM
        // shifts every content offset, so it uses complete reprojection.
        let added_bom = self.protect_leading_feff(&mut patches)?;
        if !added_bom {
            if let Attempt::Verified(prepared) = Attempt::optional_or_declined(Strategy::TableLocal,
                self.prepare_table_local_reprojection(&patches), "table reprojection failed")
                .record(Strategy::TableLocal)
            {
                self.shadow_check_source_candidate(Strategy::TableLocal, &prepared, &patches);
                return Ok(prepared);
            }
            if let Attempt::Verified((prepared, _, _)) = Attempt::optional_or_declined(Strategy::IndependentParagraph,
                self.prepare_independent_paragraph_reprojection(&patches, None), "paragraph reprojection failed")
                .record(Strategy::IndependentParagraph)
            {
                self.shadow_check_source_candidate(Strategy::IndependentParagraph, &prepared, &patches);
                return Ok(prepared);
            }
        }
        let _ = Attempt::Verified(()).record(Strategy::Complete);
        let source = apply_source_patches(&self.state().source, &patches)?;
        let decoded = self.encoding().decode(&source.bytes())?;
        let revision = Revision(self.next_revision);
        let candidate = build_state_from_decoded(
            source,
            decoded,
            self.format(),
            self.file_format(),
            self.file_format_origin(),
            self.line_ending_evidence(),
            revision,
        )?;
        self.prepare_reprojected_source_candidate(patches, candidate, ModelChangeKind::TextEdits)
    }

    /// Compare a bounded source-intent reprojection with complete reprojection
    /// when shadow verification is enabled. This never changes the result.
    fn shadow_check_source_candidate(
        &self,
        strategy: Strategy,
        prepared: &PreparedModelTransaction,
        patches: &[SourcePatch],
    ) {
        let PreparedPublication::State(state) = &prepared.publication else { return };
        if !candidate::shadow_enabled(state.source.len()) {
            return;
        }
        let detail = candidate::unobserved(|| -> Option<String> {
            let complete = (|| -> Result<DocumentState, ModelTransactionError> {
                let source = apply_source_patches(&self.state().source, patches)?;
                let decoded = self.encoding().decode(&source.bytes())?;
                Ok(build_state_from_decoded(source, decoded, self.format(), self.file_format(),
                    self.file_format_origin(), self.line_ending_evidence(), state.revision)?)
            })();
            match complete {
                Ok(complete) => state.projection.semantic_difference(&complete.projection),
                Err(error) => Some(format!("complete reprojection failed: {error}")),
            }
        });
        if let Some(detail) = detail {
            candidate::report_shadow_mismatch(strategy, detail);
        }
    }

    /// Replace the complete encoded artifact, including its BOM metadata.
    /// Visible-text insertion must use `prepare_text_edits_with_patches`: a
    /// leading U+FEFF in typed content is not an artifact BOM. Complete imports
    /// intentionally reproject the entire artifact and verify their semantics.
    fn prepare_artifact_replacement(
        &self,
        bytes: Vec<u8>,
        verification: CandidateVerification<'_>,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if self.is_read_only() { return Err(DocumentError::UnsupportedFormatting.into()); }
        let mut patches = vec![SourcePatch::primary(0..self.source_byte_len(), bytes)];
        self.prevent_accidental_front_matter(&mut patches)?;
        let source = apply_source_patches(&self.state().source, &patches)?;
        let candidate = self.build_verified_candidate(source, self.file_format(),
            self.file_format_origin(), Revision(self.next_revision), verification)?;
        self.prepare_reprojected_source_candidate(patches, candidate, ModelChangeKind::TextEdits)
    }

    fn prepare_reprojected_source_candidate(
        &self,
        patches: Vec<SourcePatch>,
        mut candidate: DocumentState,
        kind: ModelChangeKind,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let revision = candidate.revision;
        let edits = source_backed_reprojection_edits_with_patches(
            self.projection(),
            &candidate.projection,
            &patches,
        );
        candidate
            .projection
            .install_persistent_text_edits(self.projection(), &edits)
            .map_err(DocumentError::FormattedTextStorage)?;
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let splices =
            grapheme_closed_snapshot_map_splices(self.projection(), &candidate.projection, &edits)?;
        let map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            &candidate.projection,
            splices,
        )?;
        let next_id = candidate
            .projection
            .install_reconciled_source_block_ids(
                self.projection(),
                &edits,
                &map,
                self.next_projected_block_id,
                &patches,
            )
            .map_err(super::block_identity_document_error)?;
        let work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            revision,
            ModelChangeSummary {
                kind,
                source_patches: patches,
                formatted_splices,
                projection_work: work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            map,
            None,
            next_id,
            PreparedPublication::State(candidate),
        ))
    }

    /// Swap the structure between Literal and Preview. Text and Code are
    /// styling of the same Literal structure, so choosing between them is
    /// never a transaction.
    fn prepare_view_format_change(&self, target: Format) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if target.projection_kind() == self.state().kind { return Ok(self.no_op_prepared()); }
        let target = target.projection_kind().structure_format();
        let revision = Revision(self.next_revision);
        let (mut candidate, edits) = match self.take_prefetched_view_format(target) {
            Some(prefetched) => (prefetched.candidate, prefetched.edits),
            None => {
                let candidate = build_state_from_decoded(
                    self.state().source.clone(),
                    self.encoding().decode(&self.source_bytes())?,
                    target, self.file_format(), self.state().file_format_origin,
                    self.state().line_ending_evidence, revision,
                )?;
                let edits = source_backed_reprojection_edits(self.projection(), &candidate.projection);
                (candidate, edits)
            }
        };
        candidate
            .projection
            .install_persistent_text_edits(self.projection(), &edits)
            .map_err(DocumentError::FormattedTextStorage)?;
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map = self.projection_switch_map(&candidate.projection, revision, &edits)?;
        let next_id = candidate
            .projection
            .install_reconciled_source_block_ids(
                self.projection(),
                &edits,
                &map,
                self.next_projected_block_id,
                &[],
            )
            .map_err(super::block_identity_document_error)?;
        let work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            revision,
            ModelChangeSummary {
                kind: ModelChangeKind::Presentation,
                source_patches: Vec::new(),
                formatted_splices,
                projection_work: work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            map,
            None,
            next_id,
            PreparedPublication::Lineage(std::sync::Arc::new(candidate)),
        ))
    }

    /// The exact map from the focused projection to another projection of
    /// the same source, given the text edits between them.
    fn projection_switch_map(&self, target: &FormattedDocument, revision: Revision, edits: &[TextEdit])
        -> Result<PositionMap, ModelTransactionError> {
        let source_markdown = self.state().kind == super::ProjectionKind::Preview;
        let map_splices = if edits.is_empty() {
            Vec::new()
        } else {
            grapheme_closed_snapshot_map_splices(self.projection(), target, edits)?
        };
        // Empty semantic owners have no grapheme to retain in the source diff.
        // Their exact typing boundaries nevertheless survive this source-only
        // reinterpretation, in both directions and through composed history.
        let (semantic, literal, reverse) = if source_markdown {
            (self.projection(), target, false)
        } else {
            (target, self.projection(), true)
        };
        // One side of a switch is always Preview. Cells a short table row
        // lacks have no source of their own and share the row's end; the
        // literal side keeps only the first of them, the row's next cell.
        let mut boundaries: Vec<(usize, usize)> = Vec::new();
        for point in semantic.empty_paragraph_source_points() {
            let (formatted, source) = point?;
            let mapped = literal.map_source_boundary(literal.revision(), source, BoundaryAffinity::Downstream)
                .map_err(|_| DocumentError::AmbiguousProjection)?.formatted_offset;
            match boundaries.last() {
                Some(&(previous_formatted, previous_literal)) if formatted <= previous_formatted
                    || mapped < previous_literal => return Err(DocumentError::AmbiguousProjection.into()),
                Some(&(_, previous_literal)) if mapped == previous_literal => continue,
                _ => boundaries.push((formatted, mapped)),
            }
        }
        if reverse {
            boundaries.iter_mut().for_each(|pair| *pair = (pair.1, pair.0));
        }
        Ok(PositionMap::for_projection_switch(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            target,
            map_splices,
            boundaries,
        )?)
    }

    /// The exact map from the focused lineage to the live lineage of `to`,
    /// both projections of the current source. A view changing presentation
    /// carries its positions through it.
    pub(crate) fn lineage_translation(&self, to: super::ProjectionKind) -> Result<PositionMap, ModelTransactionError> {
        let target = self.with_kind_focus(to, |document| document.projection().clone());
        let edits = source_backed_reprojection_edits(self.projection(), &target);
        self.projection_switch_map(&target, target.revision(), &edits)
    }

    /// [`Self::lineage_translation`] from the live lineage of `from`.
    pub(crate) fn lineage_translation_from(&self, from: super::ProjectionKind, to: super::ProjectionKind)
        -> Result<PositionMap, ModelTransactionError> {
        self.with_kind_focus(from, |document| document.lineage_translation(to))
    }

    /// [`Self::add_lineage`] built from the live lineage of `from`.
    pub(crate) fn add_lineage_from(&mut self, from: super::ProjectionKind, kind: super::ProjectionKind)
        -> Result<Option<PositionMap>, ModelTransactionError> {
        self.with_kind_focus_mut(from, |document| document.add_lineage(kind))
    }

    /// Build the lineage of `kind` beside the live ones, at the current
    /// history node, and return the map from the focused projection to it.
    /// No history node, revision of another lineage, or source changes.
    pub(crate) fn add_lineage(&mut self, kind: super::ProjectionKind) -> Result<Option<PositionMap>, ModelTransactionError> {
        if self.lineages.has(kind) { return Ok(None); }
        let prepared = self.prepare_view_format_change(kind.structure_format())?;
        let PreparedPublication::Lineage(state) = prepared.publication else { return Ok(None) };
        self.next_revision = state.revision.0 + 1;
        self.next_projected_block_id = prepared.next_projected_block_id_after;
        self.install_live_state(state);
        self.refresh_configuration();
        Ok(Some(prepared.text_position_map))
    }

    fn prepare_bom_policy(&self, policy: super::BomPolicy) -> Result<PreparedModelTransaction, ModelTransactionError> {
        let should_have = match policy {
            super::BomPolicy::Preserve => return Ok(self.no_op_prepared()),
            super::BomPolicy::Always => true,
            super::BomPolicy::Never => false,
        };
        if should_have == self.state().has_bom { return Ok(self.no_op_prepared()); }
        let bom = self.state().encoding.bom_bytes();
        if should_have && bom.is_empty() { return Err(DocumentError::UnsupportedBom(self.state().encoding).into()); }
        let source = if should_have {
            self.state().source.replace(0, 0, bom.to_vec()).unwrap()
        } else {
            self.state().source.replace(0, bom.len(), Vec::new()).unwrap()
        };
        self.prepare_source_metadata_candidate(source, self.state().file_format, self.text().to_owned())
    }

    fn prepare_encoding(
        &self,
        target: super::Encoding,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        if target == self.state().encoding {
            return Ok(self.no_op_prepared());
        }
        let original = self.state().source.bytes();
        let decoded = self.state().encoding.decode(&original)?;
        if let Some(opaque) = decoded.spans.iter().find(|span| span.diagnostic.is_some()) {
            return Err(DocumentError::OpaqueDecodingConflict {
                source_range: opaque.source.clone(),
            }
            .into());
        }
        let mut bytes = if self.state().has_bom {
            target.bom_bytes().to_vec()
        } else {
            Vec::new()
        };
        // Explicit conversion to Latin-1 authorizes substitution. Ordinary
        // edits continue using the strict encoder and never substitute.
        let lost = if target == super::Encoding::Latin1 {
            decoded.text.chars().filter(|c| *c as u32 > 255).count()
        } else {
            0
        };
        let converted_text = if lost > 0 {
            decoded
                .text
                .chars()
                .map(|c| if c as u32 > 255 { '?' } else { c })
                .collect::<String>()
        } else {
            decoded.text.clone()
        };
        bytes.extend(target.encode_fragment(&converted_text)?);
        let source_patches = byte_difference(&original, &bytes);
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let revision = Revision(self.next_revision);
        let new_decoded = target.decode(&bytes)?;
        if new_decoded.text != converted_text {
            return Err(DocumentError::VerificationFailed.into());
        }
        let mut candidate = build_state_from_decoded(
            source,
            new_decoded,
            self.state().structure_format(),
            self.state().file_format,
            self.state().file_format_origin,
            self.state().line_ending_evidence,
            revision,
        )?;
        let edits = formatted_text_difference(self.text(), candidate.projection.text());
        candidate
            .projection
            .install_persistent_text_edits(self.projection(), &edits)
            .map_err(DocumentError::FormattedTextStorage)?;
        let formatted_splices = edits
            .iter()
            .map(|edit| Splice::new(edit.range.clone(), edit.replacement.len()))
            .collect::<Result<Vec<_>, _>>()?;
        let map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            revision,
            self.projection(),
            &candidate.projection,
            formatted_splices.clone(),
        )?;
        let next_id = candidate
            .projection
            .install_reconciled_source_block_ids(
                self.projection(),
                &edits,
                &map,
                self.next_projected_block_id,
                &source_patches,
            )
            .map_err(super::block_identity_document_error)?;
        let work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            revision,
            ModelChangeSummary {
                kind: ModelChangeKind::SourceMetadata,
                source_patches,
                formatted_splices,
                projection_work: work,
                style_change: None,
                conversion_warnings: if lost == 0 {
                    Vec::new()
                } else {
                    vec![super::ConversionWarning::UnrepresentableCharacters {
                        encoding: target,
                        count: lost,
                    }]
                },
            },
            map,
            None,
            next_id,
            PreparedPublication::State(candidate),
        ))
    }

    fn prepare_file_format(
        &self,
        target: FileFormat,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {

        if target == self.state().file_format {
            return Ok(self.no_op_prepared());
        }
        let bytes = self.state().source.bytes();
        let decoded = self.state().encoding.decode(&bytes)?;
        let current = if self.format().is_literal() {
            normalize_literal(&decoded, self.state().file_format)
        } else {
            normalize(&decoded, self.state().file_format)
        };
        debug_assert!(current
            .endings
            .iter()
            .all(|ending| &current.text[ending.normalized.clone()] == "\n"));
        let replacement = self.state().encoding.encode_fragment(target.spelling())?;
        let mut source_patches = current
            .endings
            .iter()
            .filter(|ending| ending.original != target)
            .map(|ending| SourcePatch::primary(ending.source.clone(), replacement.clone()))
            .collect::<Vec<_>>();
        validate_source_patches(&mut source_patches)?;
        let source = apply_source_patches(&self.state().source, &source_patches)?;
        let after_revision = Revision(self.next_revision);
        let candidate = self.build_verified_candidate(
            source,
            target,
            FileFormatOrigin::Forced,
            after_revision,
            CandidateVerification {
                expected_text: self.text().to_owned(),
                expected_hard_breaks: None,
                mismatch_error: DocumentError::LineEndingConversionWouldReinterpretContent,
            },
        )?;
        let text_position_map = PositionMap::for_text_snapshots(
            self.id,
            self.revision(),
            after_revision,
            self.projection(),
            &candidate.projection,
            Vec::new(),
        )?;
        let projection_work = ProjectionWorkStatistics::full(&candidate);
        Ok(self.prepared(
            after_revision,
            ModelChangeSummary {
                kind: ModelChangeKind::FileFormat,
                source_patches,
                formatted_splices: Vec::new(),
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            None,
            self.next_projected_block_id,
            PreparedPublication::State(candidate),
        ))
    }

    /// Visible extent of source-only formatting changed by history. Use the
    /// persistent source diff and indexed provenance, not a whole-paragraph
    /// guess for an inline style change. This query is presentation-only.
    pub(crate) fn history_formatting_change_range(&self, from: HistoryNodeId) -> Option<Range<usize>> {
        let previous = self.history.state_at_node(from)?;
        let changed = previous.source.source.changed_extents(&self.state().source).into_iter()
            .map(|(_, new)| new).reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))?;
        let projection = self.projection();
        let start = projection.nearest_text_boundary_for_source(changed.start, true)?;
        let end = projection.nearest_text_boundary_for_source(changed.end, false)?;
        let range = start.min(end)..start.max(end);
        if range.is_empty() {
            // A changed block prefix has no body bytes of its own, but its
            // treatment affects the containing paragraph or code container.
            if let Some(block) = projection.blocks_for_region(&range).into_iter()
                .find(|block| block.range.start == range.start) {
                return Some(block.range);
            }
        }
        Some(range)
    }

    fn prepare_history_navigation(
        &self,
        request: HistoryNavigationRequest,
    ) -> Result<PreparedModelTransaction, ModelTransactionError> {
        self.require_modifiable()?;
        let current = self.history.status().current;
        let target = match request {
            HistoryNavigationRequest::Undo => self
                .history
                .status()
                .parent
                .ok_or(HistoryError::Boundary(super::HistoryBoundary::Oldest))?,
            HistoryNavigationRequest::Redo => {
                self.history
                    .status()
                    .preferred_redo
                    .ok_or(HistoryError::Boundary(
                        super::HistoryBoundary::NoPreferredRedo,
                    ))?
            }
            HistoryNavigationRequest::SelectNode(node) => self
                .history
                .location_for_node(node)
                .ok_or(HistoryError::NodeNotFound(node))?,
            HistoryNavigationRequest::SelectChange(change) => self
                .history
                .location_for_change(change)
                .ok_or(HistoryError::ChangeNotFound(change))?,
        };
        let resolved = self.resolve_history_node(target.node)?;
        let candidate = resolved.state.clone();
        let old_text = self.projection().text_tree();
        let new_text = candidate.projection.text_tree();
        // History restores persistent snapshots. Only their changed boundary
        // paths need comparison; neither source nor text is flattened for undo.
        let formatted_splices = match old_text.changed_extent(new_text) {
            None => Vec::new(),
            Some((old, new)) => vec![Splice::new(old, new.len())?],
        };
        let text_position_map = resolved.map;
        debug_assert_eq!(text_position_map.target_revision(), candidate.revision);
        debug_assert_eq!(text_position_map.target_len(), new_text.byte_len());
        let source_patches = self
            .state()
            .source
            .changed_extents(&candidate.source)
            .into_iter()
            .map(|(old, new)| {
                SourcePatch::primary(
                    old,
                    candidate
                        .source
                        .bytes_in(new)
                        .expect("validated source difference"),
                )
            })
            .collect();
        let navigation = HistoryNavigation {
            from: current,
            to: target,
        };
        let projection_work = if resolved.followed {
            ProjectionWorkStatistics::full(&candidate)
        } else {
            ProjectionWorkStatistics::none()
        };
        let mut prepared = self.prepared(
            candidate.revision,
            ModelChangeSummary {
                kind: ModelChangeKind::HistoryNavigation,
                source_patches,
                formatted_splices,
                projection_work,
                style_change: None,
                conversion_warnings: Vec::new(),
            },
            text_position_map,
            Some(navigation),
            resolved.next_projected_block_id,
            PreparedPublication::History {
                target: target.node,
                state: candidate,
            },
        );
        if resolved.followed {
            return Ok(prepared);
        }
        prepared.layout_invalidation =
            self.history.layout_invalidation_between(current.node, target.node);
        Ok(prepared)
    }

    fn build_verified_candidate(
        &self,
        source: super::source::SourceSnapshot,
        file_format: FileFormat,
        file_format_origin: FileFormatOrigin,
        revision: Revision,
        verification: CandidateVerification<'_>,
    ) -> Result<DocumentState, ModelTransactionError> {
        let CandidateVerification {
            expected_text,
            expected_hard_breaks,
            mismatch_error,
        } = verification;
        let decoded = self.state().encoding.decode(&source.bytes())?;
        let evidence = detect(&decoded.text).1;
        let mut candidate = build_state_from_decoded(
            source,
            decoded,
            self.state().structure_format(),
            file_format,
            file_format_origin,
            evidence,
            revision,
        )?;
        if candidate.projection.text() != expected_text {
            return Err(mismatch_error.into());
        }
        let preserves_current_hard_lines = candidate
            .projection
            .has_same_hard_line_structure(self.projection());
        if let Some(expected_hard_breaks) = expected_hard_breaks {
            if candidate.projection.hard_break_offsets() != expected_hard_breaks {
                return Err(mismatch_error.into());
            }
        } else if candidate.projection.text() == self.text() && !preserves_current_hard_lines {
            return Err(mismatch_error.into());
        }
        if candidate.projection.text() == self.text() {
            candidate
                .projection
                .install_unchanged_text_storage(self.projection())
                .map_err(DocumentError::FormattedTextStorage)?;
            // Paragraphs joining one code block keep their text and hard
            // lines but not their owners, so their identities are new.
            if preserves_current_hard_lines
                && candidate.projection.block_count() == self.projection().block_count()
            {
                candidate
                    .projection
                    .install_unchanged_block_ids(self.projection())
                    .map_err(super::block_identity_document_error)?;
            }
        }
        Ok(candidate)
    }

    /// Independently changed literal lines must not turn into one document-sized
    /// projection window. Adjacent edits stay together so simultaneous changes
    /// can create graphemes across their boundaries without an invalid interim
    /// caret. Separated groups are verified in reverse source order, then the
    /// outer transaction supplies the one history entry and original batch map.
    fn build_disjoint_literal_edit_candidate(
        &self,
        source: &super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_splice_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
    ) -> Result<Option<TextEditCandidate>, ModelTransactionError> {
        if !self.format().is_literal() || edits.len() < 2 || source_patches.len() != edits.len() {
            return Ok(None);
        }
        let mut groups = Vec::new();
        let mut first = 0;
        let mut previous_last_line: usize = 0;
        let mut previous_end: usize = 0;
        for (index, edit) in edits.iter().enumerate() {
            let start_line = self
                .projection()
                .hard_line_at_offset(edit.range.start)
                .ok_or(DocumentError::VerificationFailed)?;
            let end_line = self
                .projection()
                .hard_line_at_offset(edit.range.end)
                .ok_or(DocumentError::VerificationFailed)?;
            if index > first
                && (start_line > previous_last_line.saturating_add(1)
                    || edit.range.start
                        > previous_end.saturating_add(2 * LITERAL_EDIT_CONTEXT_BYTES))
            {
                groups.push(first..index);
                first = index;
            }
            previous_last_line = end_line;
            previous_end = edit.range.end;
        }
        groups.push(first..edits.len());
        if groups.len() < 2 {
            return Ok(None);
        }
        // Literal text uses monotonic one-patch translations. Keep uncommon
        // supporting patch sets on the existing fully verified path.
        for group in &groups {
            if self
                .line_local_projection_region(
                    &edits[group.clone()],
                    &source_patches[group.clone()],
                )?
                .is_none()
            {
                return Ok(None);
            }
        }
        let mut scratch = self.scratch_document();
        let mut work = ProjectionWorkStatistics::none();
        // The caller already constructed the simultaneous target rope; count
        // that work as well as each regional candidate's persistent updates.
        work.formatted_text_nodes_visited = text_splice_work.nodes_visited;
        work.formatted_text_nodes_copied = text_splice_work.nodes_copied;
        work.formatted_text_leaves_copied = text_splice_work.leaves_copied;
        for group in groups.iter().rev() {
            let prepared = scratch.prepare_text_edits_with_patches(
                edits[group.clone()].to_vec(),
                Some(source_patches[group.clone()].to_vec()),
            )?;
            work.accumulate(prepared.summary.projection_work);
            scratch.commit_model_transaction(prepared)?;
        }
        let mut state = scratch.state().clone();
        if state.projection.text_tree().byte_len() != target_text.byte_len()
            || state.source.len() != source.len()
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        // Regional verification plus reverse-ordered, separated source patches
        // proves the complete batch without flattening either full snapshot.
        state.source = source.clone();
        state.revision = revision;
        state
            .projection
            .order_new_literal_block_ids(
                self.projection().text_tree().byte_len(),
                edits,
                self.next_projected_block_id,
            )
            .map_err(super::block_identity_document_error)?;
        let sheet = state.projection.style_sheet().clone();
        let assignment = state.projection.document_style().clone();
        state
            .projection
            .install_configuration_styles(revision, sheet, assignment);
        Ok(Some(TextEditCandidate {
            state,
            work,
            block_ids_already_reconciled: true,
            next_projected_block_id: scratch.next_projected_block_id,
            reprojected_region: None,
        }))
    }

    fn build_verified_text_edit_candidate(
        &self,
        source: super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_splice_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
        payload_edits: Option<&[FormattedPayloadEdit]>,
    ) -> Result<TextEditCandidate, ModelTransactionError> {
        // Each strategy reports an explicit outcome: a verified candidate, a
        // decline (a broader strategy must try), or a final rejection. Only a
        // verified regional candidate is shadow-checked; see `candidate`.
        macro_rules! attempt {
            ($strategy:expr, $attempt:expr) => {
                match $attempt.record($strategy) {
                    Attempt::Verified(candidate) => {
                        self.shadow_check_text_candidate($strategy, &candidate, &source, revision);
                        return Ok(candidate);
                    }
                    Attempt::Rejected(error) => return Err(error),
                    Attempt::Declined(_) => {}
                }
            };
        }
        // A literal CR may combine with a retained bare LF outside a local
        // line body under DOS interpretation. Keep the complete encoding and
        // hard-break verification until regional captures include that seam.
        // Single-line payloads have already tried the text-edit fast paths.
        // Reaching this payload fallback means those regional proofs were
        // insufficient (for example an empty list body beside literal HTML).
        if payload_edits.is_some_and(|payloads|
            payloads.iter().any(|edit| edit.payload.text().contains('\r'))
                || payloads.iter().all(|edit| !edit.payload.text().contains('\n')
                    && edit.payload.break_offsets().is_empty())) {
            let _ = Attempt::<()>::Declined("payload requires complete verification").record(Strategy::Regional);
            return self.build_complete_candidate_attempt(source, revision, target_text, payload_edits);
        }
        attempt!(Strategy::DisjointLiteral, Attempt::optional(Strategy::DisjointLiteral,
            self.build_disjoint_literal_edit_candidate(&source, revision, target_text, text_splice_work,
                edits, source_patches)));
        attempt!(Strategy::TableRow, Attempt::optional(Strategy::TableRow,
            self.build_table_row_candidate(&source, revision, target_text, text_splice_work, edits,
                source_patches)));
        attempt!(Strategy::StructuredLocal, Attempt::optional(Strategy::StructuredLocal,
            self.build_markdown_structured_local_candidate(&source, revision, target_text,
                text_splice_work, edits, source_patches)));
        // A regional result that cannot be proven exact, or that the splice
        // cannot place, declines to the strategies below.
        let changes_transient_separator = self.state().transient_list_separator.as_ref().is_some_and(|range|
                source_patches.iter().any(|patch| patch.range == *range));
        let region = if changes_transient_separator {
            Attempt::Declined("edit changes a transient list separator")
        } else {
            Attempt::optional(Strategy::LineLocal,
                self.line_local_projection_region_with_context(edits, source_patches, authored_syntax))
        };
        match region {
            Attempt::Verified(region) => {
                let built = self.build_line_local_candidate(region, &source, revision, target_text,
                    text_splice_work, edits, source_patches, authored_syntax);
                attempt!(Strategy::LineLocal, match built {
                    Ok(Some(candidate)) => Attempt::Verified(candidate),
                    Ok(None) => Attempt::Declined("regional source rows could not be verified"),
                    Err(error) => Attempt::Rejected(error),
                });
            }
            Attempt::Rejected(error) => return Err(error),
            declined => { let _ = declined.record(Strategy::LineLocal); }
        }

        // A list split can change loose spacing throughout its bounded
        // owner, while all unrelated paragraphs retain their shared trees.
        // A list proof that cannot cover the edit does not fall back to the
        // independent-paragraph strategy; an unproven list owner does.
        let list = match self.prepare_list_paragraph_reprojection(source_patches, target_text, edits) {
            Ok(Some(markdown_paragraph_projection::ListParagraphReprojection::Candidate(prepared, old, new))) =>
                Attempt::Verified((prepared, old, new)),
            Ok(Some(markdown_paragraph_projection::ListParagraphReprojection::TextMismatch)) =>
                Attempt::Rejected(DocumentError::VerificationFailed.into()),
            Ok(None) => Attempt::optional(Strategy::ListParagraph, Ok(None)),
            Err(_) => Attempt::Declined("list owner reprojection failed"),
        };
        let regional = match list {
            Attempt::Verified(parts) => Some((Strategy::ListParagraph, parts)),
            Attempt::Rejected(error) => {
                let _ = Attempt::<()>::Rejected(error.clone()).record(Strategy::ListParagraph);
                return Err(error);
            }
            declined => {
                let _ = declined.record(Strategy::ListParagraph);
                match Attempt::optional_or_declined(Strategy::IndependentParagraph,
                    self.prepare_independent_paragraph_reprojection(source_patches, Some((edits, target_text))),
                    "paragraph reprojection failed")
                {
                    Attempt::Verified(parts) => Some((Strategy::IndependentParagraph, parts)),
                    declined => { let _ = declined.record(Strategy::IndependentParagraph); None }
                }
            }
        };
        if let Some((strategy, (prepared, old_region, new_region))) = regional {
            attempt!(strategy, self.verify_regional_reprojection(prepared, old_region, new_region,
                edits, target_text)?);
        }
        self.build_complete_candidate_attempt(source, revision, target_text, payload_edits)
    }

    /// Complete reprojection, recorded as the final strategy.
    fn build_complete_candidate_attempt(
        &self,
        source: super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        payload_edits: Option<&[FormattedPayloadEdit]>,
    ) -> Result<TextEditCandidate, ModelTransactionError> {
        let result = self.build_complete_text_edit_candidate(source, revision, target_text, payload_edits);
        let _ = match &result {
            Ok(_) => Attempt::Verified(()),
            Err(error) => Attempt::Rejected(error.clone()),
        }.record(Strategy::Complete);
        result
    }

    /// A regional reprojection proves an edit only when its old region covers
    /// every edit. Within that coverage, a text mismatch is definitive: the
    /// strategy's boundary proof establishes that reparsing the untouched
    /// remainder cannot make the candidate valid. Callers rely on this cheap
    /// rejection to try another formulation of a speculative edit (for
    /// example rich paste), so it must not fall back to complete reprojection.
    /// An unsound proof here is a strategy bug, not a reason to decline.
    fn verify_regional_reprojection(
        &self,
        prepared: PreparedModelTransaction,
        old_region: Range<usize>,
        new_region: Range<usize>,
        edits: &[TextEdit],
        target_text: &FormattedTextTree,
    ) -> Result<Attempt<TextEditCandidate>, ModelTransactionError> {
        let PreparedPublication::State(state) = prepared.publication else {
            return Ok(Attempt::Declined("regional preparation published no state"));
        };
        if !edits.iter().all(|edit| old_region.start <= edit.range.start && edit.range.end <= old_region.end) {
            return Ok(Attempt::Declined("edits extend beyond the reprojected region"));
        }
        if state.projection.text_tree().byte_len() != target_text.byte_len()
            || state.projection.text_tree().slice(new_region.clone())
                .map_err(DocumentError::FormattedTextStorage)?
                != target_text.slice(new_region.clone()).map_err(DocumentError::FormattedTextStorage)?
        {
            return Ok(Attempt::Rejected(DocumentError::VerificationFailed.into()));
        }
        Ok(Attempt::Verified(TextEditCandidate {
            state,
            work: prepared.summary.projection_work,
            block_ids_already_reconciled: true,
            reprojected_region: Some((old_region, new_region)),
            next_projected_block_id: prepared.next_projected_block_id_after,
        }))
    }

    /// Compare a verified regional candidate with complete reprojection when
    /// shadow verification is enabled. This never changes the result.
    fn shadow_check_text_candidate(
        &self,
        strategy: Strategy,
        candidate: &TextEditCandidate,
        source: &super::source::SourceSnapshot,
        revision: Revision,
    ) {
        if !candidate::shadow_enabled(source.len()) {
            return;
        }
        // Rebuild from an independent decode: the complete candidate path
        // caches compatibility views on the current snapshot, which shadow
        // verification must not do.
        let detail = candidate::unobserved(|| -> Option<String> {
            let complete = (|| -> Result<DocumentState, ModelTransactionError> {
                let decoded = self.state().encoding.decode(&source.bytes())?;
                let evidence = detect(&decoded.text).1;
                Ok(build_state_from_decoded(source.clone(), decoded, self.state().structure_format(),
                    self.state().file_format, self.state().file_format_origin, evidence, revision)?)
            })();
            let complete = match complete {
                Ok(complete) => complete,
                Err(error) => return Some(format!("complete reprojection failed: {error}")),
            };
            // Callers verify payload break intent after candidate selection;
            // only the two projections of the same source are compared here.
            candidate.state.projection.semantic_difference(&complete.projection).or_else(|| {
                let (regional, complete) = (&candidate.state.source_hard_lines, &complete.source_hard_lines);
                (!regional.same_lines(complete)).then(|| {
                    let line = (0..regional.len().max(complete.len()))
                        .find(|&line| regional.get(line) != complete.get(line));
                    format!(
                        "physical source line {line:?} differs: regional {:?}, complete {:?}",
                        line.and_then(|line| regional.get(line)),
                        line.and_then(|line| complete.get(line)),
                    )
                })
            })
        });
        if let Some(detail) = detail {
            candidate::report_shadow_mismatch(strategy, detail);
        }
    }

    /// Build the line-local candidate for a proven region. `Ok(None)` means
    /// the regional rows could not be verified.
    #[allow(clippy::too_many_arguments)]
    fn build_line_local_candidate(
        &self,
        region: LineLocalProjectionRegion,
        source: &super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_splice_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
    ) -> Result<Option<TextEditCandidate>, ModelTransactionError> {
        let new_source_end = rebase_source_boundary(
            region.old_source.end,
            source_patches,
            Association::AfterInsertion,
        )?;
        let new_source = region.old_source.start..new_source_end;
        let regional_bytes = source
            .bytes_in(new_source.clone())
            .ok_or(DocumentError::VerificationFailed)?;
        let decoded = self
            .state()
            .encoding
            .decode_region(&regional_bytes, new_source.start)?;
        let normalized = if self.format().is_literal() {
            normalize_literal(&decoded, self.state().file_format)
        } else {
            normalize(&decoded, self.state().file_format)
        };
        // A folded separator can end a regional Source capture exactly
        // at the next physical row; its parser-only terminal row is not
        // one of the source records replaced by this regional edit.
        let unowned_terminal_row = region.retained_separator.is_some()
            && normalized
                .endings
                .last()
                .is_some_and(|ending| ending.source.end == new_source.end);
        let source_rows_change = (self.format().is_markdown() || authored_syntax
            || region.retained_separator.is_some())
            && normalized.endings.len() + usize::from(!unowned_terminal_row)
                != region.source_lines.len();
        if self.format() != Format::Markdown
            && !self.format().is_literal()
            && !source_rows_change
            && normalized.endings.len() + usize::from(!unowned_terminal_row)
                != region.source_lines.len()
        {
            return Err(DocumentError::VerificationFailed.into());
        }
        let retained_separator = region.retained_separator.as_ref().map(|separator| -> Result<_, ModelTransactionError> {
            Ok((separator.clone(),
                rebase_source_boundary(separator.start, source_patches, Association::AfterInsertion)?
                    ..rebase_source_boundary(separator.end, source_patches, Association::AfterInsertion)?))
        }).transpose()?;
        let mut parser_input = normalized.clone();
        if let Some((_, separator)) = &retained_separator {
            let end = parser_input.normalized_at(separator.start);
            parser_input.truncate(end);
        }
        if self.can_inherit_markdown_list_context(edits, source_patches) {
            parser_input = self.markdown_list_region_body_input(
                &parser_input, &region.old_formatted, region.old_source.start, source_patches,
            )?;
        }
        let mut regional_projection = {
            project(
                &parser_input,
                self.state().structure_format(),
                revision,
                new_source.start,
                new_source.end,
            )
        };
        if self.can_inherit_markdown_list_context(edits, source_patches) {
            let old_blocks = self.projection().blocks_for_region(&region.old_formatted);
            let map = |at: usize| {
                let delta: i128 = edits
                    .iter()
                    .filter(|edit| edit.range.end <= at)
                    .map(|edit| edit.replacement.len() as i128 - edit.range.len() as i128)
                    .sum();
                (at as i128 - region.old_formatted.start as i128 + delta) as usize
            };
            // Source syntax can consume an authored character (for
            // example list-marker whitespace). Validate the local text
            // extent before installing a partition over that projection.
            if map(region.old_formatted.end) != regional_projection.text_tree().byte_len() {
                return Err(DocumentError::VerificationFailed.into());
            }
            // Text inserted exactly at a block's start is typed at the
            // beginning of that block's line, so the start stays before it.
            let map_start = |at: usize| {
                let delta: i128 = edits
                    .iter()
                    .filter(|edit| {
                        edit.range.end < at
                            || (edit.range.end == at && !edit.range.is_empty())
                    })
                    .map(|edit| edit.replacement.len() as i128 - edit.range.len() as i128)
                    .sum();
                (at as i128 - region.old_formatted.start as i128 + delta) as usize
            };
            let blocks = old_blocks
                .into_iter()
                .map(|mut block| {
                    let start = block.range.start.max(region.old_formatted.start);
                    let end = block.range.end.min(region.old_formatted.end);
                    block.range = if start == region.old_formatted.start {
                        0
                    } else {
                        map_start(start)
                    }..map(end);
                    // Only the list ancestry is inherited. The new body has
                    // its own delimiters, including a newly filled empty row.
                    if let Some(parsed) = regional_projection.blocks_for_region(&block.range)
                        .into_iter().find(|parsed| parsed.range == block.range)
                    {
                        block.syntax = parsed.syntax.clone();
                    }
                    block
                })
                .collect();
            // Literal body edits retain the validated enclosing list stack.
            // A local restart may not see its ancestor markers; inherit
            // paragraph membership as well as the list's style and ordinal.
            // An inherited partition that no longer covers the new text is
            // not proven, so the caller falls back to a complete reparse.
            regional_projection
                .try_install_paragraph_partition(blocks)
                .map_err(|_| DocumentError::VerificationFailed)?;
        }
        let projected_formatted_bytes = regional_projection.text().len();
        let projected_hard_lines = regional_projection.hard_line_count();
        let new_formatted_end = target_text.byte_len()
            .checked_sub(self.projection().text_tree().byte_len() - region.old_formatted.end)
            .ok_or(DocumentError::VerificationFailed)?;
        let reprojected_region = Some((region.old_formatted.clone(),
            region.old_formatted.start..new_formatted_end));
        let mut next_projected_block_id = self.next_projected_block_id;
        let (projection, splice_work) = splice_line_local_projection(
            if self.format().is_code() {
                &self.state().projection
            } else {
                self.projection()
            },
            regional_projection,
            revision,
            region.hard_lines.clone(),
            region.old_formatted,
            region.old_source,
            new_source.clone(),
            target_text.clone(),
            source.len(),
            false,
            self.format().is_literal(),
            edits,
            source_patches,
            retained_separator,
            &mut next_projected_block_id,
        )
        .map_err(super::block_identity_document_error)?;
        if !self.format().is_literal()
            && projection.hard_line_count() != self.projection().hard_line_count()
        {
            return Err(DocumentError::VerificationFailed.into());
        }

        // Rows come from the new regional source's own delimiters: an edit
        // that keeps the row count can still move breaks (a reflow or a
        // moved line), so rebasing the old row boundaries is not enough.
        let source_hard_lines = if source_rows_change || !self.format().is_literal() {
            let mut start = self
                .state()
                .source_hard_lines
                .get(region.source_lines.start)
                .ok_or(DocumentError::VerificationFailed)?
                .start;
            let mut ranges = Vec::with_capacity(normalized.endings.len() + 1);
            for ending in &normalized.endings {
                ranges.push(start..ending.source.end);
                start = ending.source.end;
            }
            if !unowned_terminal_row {
                let line = region.source_lines.end - 1;
                let trailing = self
                    .state()
                    .source_hard_lines
                    .get(line)
                    .ok_or(DocumentError::VerificationFailed)?;
                let association = if line + 1 == self.state().source_hard_lines.len() {
                    Association::AfterInsertion
                } else {
                    Association::BeforeInsertion
                };
                ranges.push(
                    start
                        ..rebase_source_boundary(
                            trailing.end,
                            source_patches,
                            association,
                        )?,
                );
            }
            ranges
        } else {
            // A chunk can begin inside the first line. Preserve its
            // unchanged source prefix while rebuilding only local breaks.
            let mut start = self
                .state()
                .source_hard_lines
                .get(region.source_lines.start)
                .ok_or(DocumentError::VerificationFailed)?
                .start;
            let mut ranges = Vec::with_capacity(normalized.endings.len() + 1);
            for ending in &normalized.endings {
                ranges.push(start..ending.source.end);
                start = ending.source.end;
            }
            let trailing = self
                .state()
                .source_hard_lines
                .get(region.source_lines.end - 1)
                .unwrap();
            let end = rebase_source_boundary(
                trailing.end,
                source_patches,
                Association::AfterInsertion,
            )?;
            ranges.push(start..end);
            ranges
        };
        let (source_hard_lines, source_line_work) = self
            .state()
            .source_hard_lines
            .replace_ranges_with_stats(region.source_lines.clone(), &source_hard_lines)
            .ok_or(DocumentError::VerificationFailed)?;
        if source_hard_lines.source_end() != source.len() {
            return Err(DocumentError::VerificationFailed.into());
        }

        return Ok(Some(TextEditCandidate {
            state: DocumentState {
                transient_list_separator: None,
                revision,
                source: source.clone(),
                projection,
                source_hard_lines,
                encoding: self.state().encoding,
                kind: self.state().kind,
                file_format: self.state().file_format,
                file_format_origin: self.state().file_format_origin,
                line_ending_evidence: self.state().line_ending_evidence,
                has_bom: self.state().has_bom,
            },
            work: ProjectionWorkStatistics::regional(
                regional_bytes.len(),
                projected_formatted_bytes,
                projected_hard_lines,
                text_splice_work,
                splice_work,
                source_line_work,
            ),
            block_ids_already_reconciled: true,
            next_projected_block_id,
            reprojected_region,
        }));
    }

    fn build_complete_text_edit_candidate(
        &self,
        source: super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        payload_edits: Option<&[FormattedPayloadEdit]>,
    ) -> Result<TextEditCandidate, ModelTransactionError> {
        let expected_hard_breaks = payload_edits.map(|payloads| apply_payload_break_edits(
            &self.projection().hard_break_offsets(), payloads,
            &(0..self.projection().text_tree().byte_len()), &(0..target_text.byte_len()),
        )).transpose()?;
        let state = self.build_verified_candidate(
            source,
            self.state().file_format,
            self.state().file_format_origin,
            revision,
            CandidateVerification {
                expected_text: target_text.flatten(),
                expected_hard_breaks: expected_hard_breaks.as_deref(),
                mismatch_error: DocumentError::VerificationFailed,
            },
        )?;
        let work = ProjectionWorkStatistics::full(&state);
        Ok(TextEditCandidate {
            state,
            work,
            block_ids_already_reconciled: false,
            next_projected_block_id: self.next_projected_block_id,
            reprojected_region: None,
        })
    }

    /// Verify a Markdown code/list edit in its affected paragraph while
    /// preserving the existing semantic style.
    fn build_markdown_structured_local_candidate(
        &self,
        source: &super::source::SourceSnapshot,
        revision: Revision,
        target_text: &FormattedTextTree,
        text_work: FormattedTextSpliceStats,
        edits: &[TextEdit],
        patches: &[SourcePatch],
    ) -> Result<Option<TextEditCandidate>, ModelTransactionError> {
        if self.markdown_edits_fill_empty_list_item(edits) {
            return Ok(None);
        }
        if markdown_html_edit::edit_changes_literal_html_grammar(self, edits)? {
            return Ok(None);
        }
        if self.markdown_edit_needs_reference_context(edits) {
            return Ok(None);
        }
        if self.format() == Format::Markdown
            && edits.iter().any(|edit| {
                edit.replacement.is_empty()
                    && self
                        .projection()
                        .blocks_for_region(&edit.range)
                        .iter()
                        .any(|block| {
                            matches!(block.kind, super::BlockKind::ListItem { .. })
                                && !block.range.is_empty()
                                && edit.range.start <= block.range.start
                                && block.range.end <= edit.range.end
                        })
            })
        {
            return Ok(None);
        }
        if !self.format().is_markdown() || edits.len() != 1 || patches.len() != 1 {
            return Ok(None);
        }
        let (edit, patch) = (&edits[0], &patches[0]);
        let markdown_table = self.projection().table_cell_at(edit.range.start).is_some_and(|(table,_,cell)| {
            table.html.is_none() && edit.range.end <= cell.range.end
                && !edit.replacement.chars().any(|ch| !ch.is_alphanumeric())
                && self.table_source_text(cell.source_range.clone()).is_ok_and(|text| text.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '\t')))
        });
        if markdown_table && self.format() == Format::Markdown {
            let (_, _, cell) = self.projection().table_cell_at(edit.range.start).unwrap();
            let mut text = self.projection().text_tree().slice(cell.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            text.replace_range(edit.range.start - cell.range.start..edit.range.end - cell.range.start, &edit.replacement);
            if text.is_empty() || text.starts_with([' ', '\t']) || text.ends_with([' ', '\t']) {
                // Reparse edge padding. When a cell becomes empty its caret
                // belongs before that padding, even if the old text began later.
                return Ok(None);
            }
        }
        let markdown_code = self.format() == Format::Markdown;
        let inline_sample = edit.range.start.saturating_sub(1)
            ..(edit.range.end + 1).min(self.projection().text_tree().byte_len());
        let markdown_inline_code = markdown_code
            && self.projection().style_spans_for_region(&inline_sample).iter().any(|span| {
                span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)
                    && span.range.start <= edit.range.start && edit.range.end <= span.range.end
                    && self.projection().source_range(span.range.clone()).is_some_and(|source| {
                        super::markdown_code::delimiter_ranges(self, &source).is_ok_and(|delimiters| {
                            delimiters.is_some_and(|(opening, closing)| {
                                let Ok(ending) = self.encoding().encode_fragment(self.file_format().spelling()) else { return false; };
                                // A trimmed multiline scope can restart on a
                                // body row without its backticks. Ordinary
                                // inline scopes retain their parsing path.
                                opening.len() >= ending.len() && closing.len() >= ending.len()
                                    && self.state().source.bytes_in(opening.end - ending.len()..opening.end).as_deref() == Some(ending.as_slice())
                                    && self.state().source.bytes_in(closing.start..closing.start + ending.len()).as_deref() == Some(ending.as_slice())
                            })
                        })
                    })
            });
        let markdown_list = markdown_code
            && self
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| {
                    !block.style.is_code_block()
                        && matches!(block.kind, super::BlockKind::ListItem { .. })
                        && self
                            .projection()
                            .list_marker_range_for_block(block)
                            .map_or(true, |marker| edit.range.start >= marker.end)
                });
        if markdown_code
            && (!self
                .projection()
                .blocks_for_region(&edit.range)
                .iter()
                .any(|block| block.style.is_code_block())
                && !markdown_list && !markdown_table && !markdown_inline_code
                || edit.replacement.contains(['`', '~'])
                || markdown_list && (edit.replacement.contains(['*', '_', '#', '\\'])
                    || !self.can_inherit_markdown_list_context(edits, patches)))
        {
            return Ok(None);
        }
        // Explicit/inverse patches may restore plain text while removing its
        // old formatting wrapper. Escaped replacement syntax alone does not
        // prove that the removed bytes preserve parser state. Require one
        // uninterrupted visible source run covering exactly the replaced
        // formatted extent before inheriting any old character context.
        if edit.range.is_empty() {
            if !patch.range.is_empty() {
                return Ok(None);
            }
        } else {
            let mut text_at = edit.range.start;
            let mut source_at = patch.range.start;
            for span in self.projection().provenance_for_region(&edit.range) {
                if span.formatted.start != text_at
                    || span.formatted.end > edit.range.end
                    || span.source.start != source_at
                    || span.source.is_empty()
                {
                    return Ok(None);
                }
                text_at = span.formatted.end;
                source_at = span.source.end;
            }
            if text_at != edit.range.end || source_at != patch.range.end {
                return Ok(None);
            }
        }
        // Context inheritance is valid only for ordinary escaped text. List
        // and paragraph intents may produce identical text while changing the
        // enclosing state, and must pass through a structural reparse.
        let canonical = edit.replacement.clone();
        let Ok(canonical_bytes) = self.state().encoding.encode_fragment(&canonical) else {
            // A prose character reference may be representable even though
            // its decoded text is not. This literal-fragment fast path cannot
            // prove that edit; let ordinary source parsing verify it instead.
            return Ok(None);
        };
        if patch.replacement != canonical_bytes {
            return Ok(None);
        }
        // Markdown strips whitespace beside a folded source line ending, so
        // whitespace that meets one is not ordinary inherited text.
        if markdown_code {
            let text = self.projection().text_tree();
            let folded_break = |at: usize| {
                text.slice(at..at + 1).is_ok_and(|character| character == " ")
                    && self.projection().source_range(at..at + 1).is_some_and(|source| {
                        self.state().source.bytes_in(source.clone())
                            .and_then(|bytes| self.encoding().decode_region(&bytes, source.start).ok())
                            .is_some_and(|decoded| decoded.text.contains(['\n', '\r']))
                    })
            };
            let blank = |at: usize| text.slice(at..at + 1).is_ok_and(|character| matches!(character.as_str(), " " | "\t"));
            let ends_blank = edit.replacement.ends_with([' ', '\t'])
                || edit.replacement.is_empty() && edit.range.start > 0 && blank(edit.range.start - 1);
            let starts_blank = edit.replacement.starts_with([' ', '\t'])
                || edit.replacement.is_empty() && blank(edit.range.end);
            if ends_blank && folded_break(edit.range.end)
                || starts_blank && edit.range.start > 0 && folded_break(edit.range.start - 1)
            {
                return Ok(None);
            }
        }

        let Some(line) = self.projection().hard_line_at_offset(edit.range.start) else {
            return Ok(None);
        };
        let Some(edited_line) = self.projection().hard_line_range(line) else {
            return Ok(None);
        };
        let mut blocks = self.projection().blocks_for_region(&edited_line);
        blocks.retain(|block| {
            block.range.start <= edited_line.start && edited_line.end <= block.range.end
        });
        let Some(mut block) = blocks.pop() else {
            return Ok(None);
        };

        // Deleting the first contributor can turn an interior hidden gap
        // into leading syntax. Moving spans alone cannot discover that new
        // paragraph body offset, even if the original had no delimiters.
        if edit.range.start == block.range.start && !edit.range.is_empty()
            && edit.replacement.is_empty() && edit.range.end < block.range.end
            && self.projection().source_boundary_downstream(edit.range.end) != Some(patch.range.end)
        {
            return Ok(None);
        }

        // This strategy moves contributors without parsing. An edit inside
        // recorded delimiters must also refresh their relative coordinates.
        if let Some(syntax) = &block.syntax {
            // A trimmed multiline code span cannot be reparsed from the
            // edited physical row. Its literal body absorbs the edit, while
            // the closing delimiter moves in source coordinates.
            if !markdown_inline_code || syntax.pairs.len() != 1 || edited_line != block.range {
                return Ok(None);
            }
            let mut syntax = (**syntax).clone();
            let pair = &mut syntax.pairs[0];
            let body = self.markdown_body_start(&block)?;
            if patch.range.start < body + pair.opening.end || patch.range.end > body + pair.closing.start
                || edit.range.start < block.range.start + pair.text.start
                || edit.range.end > block.range.start + pair.text.end
                || edit.range.len() == pair.text.len() && edit.replacement.is_empty()
            {
                return Ok(None);
            }
            pair.text.end = pair.text.end - edit.range.len() + edit.replacement.len();
            pair.max_end = pair.text.end;
            pair.closing = pair.closing.start - patch.range.len() + patch.replacement.len()
                ..pair.closing.end - patch.range.len() + patch.replacement.len();
            block.syntax = Some(std::sync::Arc::new(syntax));
        }
        let old_line = if markdown_code && !markdown_list && !markdown_table {
            edited_line.clone()
        } else {
            block.range.clone()
        };

        let first_line = self
            .projection()
            .hard_line_at_offset(old_line.start)
            .ok_or(DocumentError::VerificationFailed)?;
        let last_line = self
            .projection()
            .hard_line_at_offset(old_line.end)
            .ok_or(DocumentError::VerificationFailed)?;
        if edit.range.end > edited_line.end
            || edit.replacement.contains(['\r', '\n'])
            || self
                .projection()
                .has_decoding_diagnostic_overlapping(&old_line)
        {
            return Ok(None);
        }
        let old_provenance = self
            .projection()
            .provenance_touching(&old_line)
            .into_iter()
            .filter(|span| {
                old_line.start <= span.formatted.start && span.formatted.end <= old_line.end
            })
            .collect::<Vec<_>>();
        let insertion_has_character_sample = old_provenance.iter().any(|span| {
            !span.formatted.is_empty()
                && (span.source.start == patch.range.start || span.source.end == patch.range.start)
        });

        let verified_empty_code = markdown_code && !markdown_list && block.range.is_empty()
            && super::markdown_code::fenced_source(self, &block)?.is_some_and(|fence| fence.body == patch.range);
        if edit.range.is_empty() && !insertion_has_character_sample && !verified_empty_code && !markdown_table {
            // Empty formatting elements expose a valid typing anchor but no
            // character sample. Parse their active source context explicitly.
            return Ok(None);
        }
        let (Some(first), Some(last)) = (old_provenance.first(), old_provenance.last()) else {
            return Ok(None);
        };
        let old_source = first.source.start..last.source.end;

        if patch.range.start < old_source.start || patch.range.end > old_source.end {
            return Ok(None);
        }
        let Some(physical_line) = self
            .state()
            .source_hard_lines
            .line_at_offset(patch.range.start)
        else {
            return Ok(None);
        };
        let physical = self
            .state()
            .source_hard_lines
            .get(physical_line)
            .ok_or(DocumentError::VerificationFailed)?;
        if patch.range.end >= physical.end
            && physical_line + 1 != self.state().source_hard_lines.len()
        {
            return Ok(None);
        }
        let old_patch_bytes = self
            .state()
            .source
            .bytes_in(patch.range.clone())
            .ok_or(DocumentError::VerificationFailed)?;
        let decoded_old_patch = self
            .state()
            .encoding
            .decode_region(&old_patch_bytes, patch.range.start)?;
        if decoded_old_patch.text.contains(['\r', '\n']) {
            return Ok(None);
        }
        let new_source_end =
            rebase_source_boundary(old_source.end, patches, Association::AfterInsertion)?;
        let new_source = old_source.start..new_source_end;
        let new_line_end = old_line.end - edit.range.len() + edit.replacement.len();
        let new_text = target_text
            .slice(old_line.start..new_line_end)
            .map_err(DocumentError::FormattedTextStorage)?;
        if markdown_list {
            // Inherited character context cannot show an extended autolink
            // appearing, growing or ending. Its recognition depends on the
            // whole whitespace-delimited word around the edit.
            let old_text = self.projection().text_tree().slice(old_line.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            let start = edit.range.start - old_line.start;
            let word = |text: &str, end: usize| -> bool {
                let start = text[..start].trim_end_matches(|c: char| !c.is_whitespace()).len();
                let end = text[end..].find(char::is_whitespace).map_or(text.len(), |at| end + at);
                !super::markdown_syntax::autolink_literal_ranges(Some(""), &text[start..end]).is_empty()
            };
            if word(&old_text, start + edit.range.len()) || word(&new_text, start + edit.replacement.len()) {
                return Ok(None);
            }
        }
        if markdown_code && !markdown_list && !markdown_table {
            if let Some(fence) = super::markdown_code::fenced_source(self, &block)? {
                let opening = self.state().source.bytes_in(fence.opening.clone())
                    .ok_or(DocumentError::VerificationFailed)?;
                let opening = self.encoding().decode_region(&opening, fence.opening.start)?.text;
                let quote = super::markdown_quotes::prefix(&opening);
                let indent = if matches!(block.kind, super::BlockKind::ListItem { .. }) { 0 } else {
                    opening[quote..].bytes().take_while(|byte| *byte == b' ').count()
                };
                let line_start = rebase_source_boundary(physical.start, patches, Association::BeforeInsertion)?;
                let line_end = rebase_source_boundary(physical.end, patches, Association::AfterInsertion)?;
                let bytes = source.bytes_in(line_start..line_end).ok_or(DocumentError::VerificationFailed)?;
                let decoded = self.encoding().decode_region(&bytes, line_start)?;
                let normalized = normalize(&decoded, self.file_format());
                let raw = normalized.text.trim_end_matches('\n');
                let quote = if block.quote_depth > 0 { super::markdown_quotes::prefix(raw) } else { 0 };
                let raw = &raw[quote..];
                let container = if matches!(block.kind, super::BlockKind::ListItem { .. }) {
                    fence.body_prefix[super::markdown_quotes::prefix(&fence.body_prefix)..].len()
                } else { 0 };
                let skip = raw.bytes().take(container).take_while(|byte| *byte == b' ').count();
                let raw = &raw[skip..];
                let trim = raw.bytes().take(indent).take_while(|byte| *byte == b' ').count();
                if super::markdown_syntax::fence_close(raw, fence.delimiter, fence.width)
                    || raw[trim..] != new_text
                {
                    return Ok(None);
                }
            }
        }
        let old_styles = self.projection().style_spans_for_region(&old_line);
        if old_styles
            .iter()
            .any(|span| span.range.start < old_line.start || span.range.end > old_line.end)
        {
            return Ok(None);
        }

        block.range = 0..new_text.len();
        let mut provenance;
        let decoded_bytes;

        {
            let (parsed_provenance, parsed_bytes) = {
                let decoded = self
                    .state()
                    .encoding
                    .decode_region(&patch.replacement, patch.range.start)?;
                let normalized = normalize(&decoded, self.state().file_format);
                if normalized.text != edit.replacement {
                    return Ok(None);
                }
                // One contributor per replacement scalar, like the parser's.
                let spans = normalized.units()
                    .map(|unit| super::ProvenanceSpan { formatted: unit.normalized, source: unit.source })
                    .collect::<Vec<_>>();
                (spans, patch.replacement.len())
            };
            provenance = Vec::new();
            for mut span in old_provenance {
                if span.formatted.end <= edit.range.start {
                    span.formatted =
                        span.formatted.start - old_line.start..span.formatted.end - old_line.start;
                } else if span.formatted.start >= edit.range.end {
                    span.formatted = span.formatted.start - edit.range.len()
                        + edit.replacement.len()
                        - old_line.start
                        ..span.formatted.end - edit.range.len() + edit.replacement.len()
                            - old_line.start;
                    span.source = rebase_source_boundary(
                        span.source.start,
                        patches,
                        Association::AfterInsertion,
                    )?
                        ..rebase_source_boundary(
                            span.source.end,
                            patches,
                            Association::AfterInsertion,
                        )?;
                } else {
                    continue;
                }
                provenance.push(span);
            }
            for mut span in parsed_provenance {
                span.formatted = span.formatted.start + edit.range.start - old_line.start
                    ..span.formatted.end + edit.range.start - old_line.start;
                provenance.push(span);
            }
            if new_text.is_empty() && provenance.is_empty() {
                // A fully deleted code-body line still has a real insertion
                // point inside its owner. Keep the same empty caret seed that
                // a fresh parse of the resulting fence supplies.
                provenance.push(super::ProvenanceSpan {
                    formatted: 0..0,
                    source: new_source.start..new_source.start,
                });
            }
            provenance.sort_by_key(|span| span.formatted.start);
            decoded_bytes = parsed_bytes + old_patch_bytes.len();
        }

        let sampled_at = if edit.range.is_empty() && edit.range.start == edited_line.start {
            // A hard row's start has only its body-side character context.
            // The preceding source ending is not a Code character sample.
            edit.range.start
        } else if edit.range.is_empty() {
            self.projection()
                .provenance_for_region(
                    &(edit.range.start.saturating_sub(4)
                        ..edit.range.start.saturating_add(4).min(edited_line.end)),
                )
                .iter()
                .find(|span| span.source.end == patch.range.start && !span.formatted.is_empty())
                .map(|span| span.formatted.end - 1)
                .unwrap_or(edit.range.start)
        } else if edit.range.start == edited_line.end {
            edited_line.end.saturating_sub(1)
        } else {
            edit.range.start
        };

        let mut insertion_styles = old_styles
            .iter()
            .filter(|span| span.range.contains(&sampled_at))
            .map(|span| span.application.clone())
            .collect::<Vec<_>>();
        if verified_empty_code && !insertion_styles.contains(&StyleApplication::Semantic(SemanticInlineStyle::Code)) {
            insertion_styles.push(StyleApplication::Semantic(SemanticInlineStyle::Code));
        }

        let mut styles = Vec::new();
        for span in old_styles {
            let prefix_end = edit.range.start;
            if span.range.start < prefix_end {
                let end = span.range.end.min(prefix_end);
                styles.push(StyleSpan {
                    range: span.range.start - old_line.start..end - old_line.start,
                    application: span.application.clone(),
                });
            }
            if span.range.end > edit.range.end {
                let start = span.range.start.max(edit.range.end);
                styles.push(StyleSpan {
                    range: start - edit.range.len() + edit.replacement.len() - old_line.start
                        ..span.range.end - edit.range.len() + edit.replacement.len()
                            - old_line.start,
                    application: span.application,
                });
            }
        }
        if !edit.replacement.is_empty() {
            for application in insertion_styles {
                styles.push(StyleSpan {
                    range: edit.range.start - old_line.start
                        ..edit.range.start - old_line.start + edit.replacement.len(),
                    application,
                });
            }
        }

        // Several applications (for example semantic Code and the named Code
        // style) interleave in start order. Join each split span with its own
        // predecessor so the result has a fresh parse's canonical spans.
        styles.sort_by_key(|span| span.range.start);
        let mut merged: Vec<StyleSpan> = Vec::new();
        for span in styles {
            if span.range.is_empty() {
                continue;
            }
            if let Some(previous) = merged.iter_mut().rev().find(|previous| {
                previous.range.end == span.range.start && previous.application == span.application
            }) {
                previous.range.end = span.range.end;
            } else {
                merged.push(span);
            }
        }
        let mut regional = FormattedDocument::from_parts(
            revision,
            new_text,
            vec![block],
            merged,
            provenance,
            Vec::new(),
            self.projection().style_sheet().clone(),
            new_source.start,
            new_source.end,
        );
        let hard_line_ranges = {
            (first_line..=last_line)
                .map(|index| {
                    let range = self
                        .projection()
                        .hard_line_range(index)
                        .ok_or(DocumentError::VerificationFailed)?;
                    let start = if index > line {
                        range.start - edit.range.len() + edit.replacement.len()
                    } else {
                        range.start
                    };
                    let end = if index >= line {
                        range.end - edit.range.len() + edit.replacement.len()
                    } else {
                        range.end
                    };
                    Ok(start - old_line.start..end - old_line.start)
                })
                .collect::<Result<Vec<_>, DocumentError>>()?
        };
        regional.install_hard_line_partition(hard_line_ranges);
        let projected_bytes = regional.text().len();
        let previous_projection = self.projection();
        let reprojected_region = Some((old_line.clone(),
            old_line.start..old_line.end - edit.range.len() + edit.replacement.len()));
        let mut next_projected_block_id = self.next_projected_block_id;
        let (projection, range_work) = match splice_line_local_projection(
            previous_projection,
            regional,
            revision,
            first_line..last_line + 1,
            old_line,
            old_source,
            new_source,
            target_text.clone(),
            source.len(),
            false,
            false,
            edits,
            patches,
            None,
            &mut next_projected_block_id,
        ) {
            Ok(value) => value,
            Err(_) => return Ok(None),
        };

        let physical_end =
            rebase_source_boundary(physical.end, patches, Association::AfterInsertion)?;
        let (source_hard_lines, source_line_work) = self
            .state()
            .source_hard_lines
            .replace_ranges_with_stats(
                physical_line..physical_line + 1,
                &[physical.start..physical_end],
            )
            .ok_or(DocumentError::VerificationFailed)?;
        let state = DocumentState {
            transient_list_separator: None,
            revision,
            source: source.clone(),
            projection,
            source_hard_lines,
            encoding: self.state().encoding,
            kind: self.state().kind,
            file_format: self.state().file_format,
            file_format_origin: self.state().file_format_origin,
            line_ending_evidence: self.state().line_ending_evidence,
            has_bom: self.state().has_bom,
        };
        let mut work = ProjectionWorkStatistics::regional(
            decoded_bytes,
            projected_bytes,
            last_line - first_line + 1,
            text_work,
            range_work,
            source_line_work,
        );
        work.source_decode_passes = 2;
        work.source_hard_line_records_rebuilt = 1;
        Ok(Some(TextEditCandidate {
            state,
            work,
            block_ids_already_reconciled: true,
            next_projected_block_id,
            reprojected_region,
        }))
    }

    fn markdown_edits_fill_empty_list_item(&self, edits: &[TextEdit]) -> bool {
        self.format() == Format::Markdown && edits.iter().any(|edit| {
            // A structural break in an empty first body can split its item
            // while moving retained continuation ownership to the new marker.
            // The former paragraph-local classifier cannot prove that change.
            edit.replacement.contains('\n') && edit.range.is_empty()
                && self.projection().blocks_for_region(&edit.range).iter().any(|block| {
                    block.range == edit.range
                        && matches!(block.kind, super::BlockKind::ListItem { item_start: true, .. })
                })
                || edit.range.is_empty() && !edit.replacement.trim().is_empty()
                    && self.projection().blocks_for_region(&edit.range).iter().any(|block| {
                        if block.range != edit.range
                            || !matches!(block.kind, super::BlockKind::ListItem { item_start: true, .. }) {
                            return false;
                        }
                        // Filling an empty item beside a blank separator can
                        // change looseness in either direction, including in
                        // ancestor lists as continuation ownership changes.
                        // Retaining any old looseness is unsound here.
                        let at = block.range.start;
                        let length = self.projection().text_tree().byte_len();
                        [at.checked_sub(1).map(|before| (before, before)),
                            (at < length).then_some((at + 1, at))]
                            .into_iter().flatten().any(|(neighbor, boundary)| {
                                self.projection().blocks_for_region(&(neighbor..neighbor)).iter()
                                    .any(|neighbor| neighbor.list_level().is_some())
                                    && self.markdown_source_separator_count(boundary..boundary + 1)
                                        .map_or(true, |count| count > 1)
                            })
                    })
                || markdown_list_structure::empty_insertion_patches(self, &edit.range, &edit.replacement)
                .is_ok_and(|patches| patches.is_some())
                || edit.range.is_empty() && !edit.replacement.is_empty()
                    && self.projection().blocks_for_region(&edit.range).iter().any(|block| {
                        block.range == edit.range
                            && matches!(block.kind, super::BlockKind::ListItem { .. })
                    })
                    // An empty item may leave a following indented paragraph
                    // outside its list. Filling it can absorb that paragraph
                    // and change looseness across the enclosing list.
                    && self.projection().blocks_for_region(&(
                        edit.range.start..edit.range.start.saturating_add(1)
                            .min(self.projection().text_tree().byte_len())
                    )).iter().any(|block| {
                        block.range.start == edit.range.start + 1
                            && !matches!(block.kind, super::BlockKind::ListItem { .. })
                    })
        })
    }

    fn can_inherit_markdown_list_context(
        &self,
        edits: &[TextEdit],
        patches: &[SourcePatch],
    ) -> bool {
        if self.format() != Format::Markdown || edits.is_empty()
            || self.markdown_edits_fill_empty_list_item(edits) {
            return false;
        }
        let mut source_bodies = Vec::new();
        for (index, edit) in edits.iter().enumerate() {
            if markdown_list_structure::empty_insertion_patches(self, &edit.range, &edit.replacement)
                .is_ok_and(|patches| patches.is_some())
            {
                return false;
            }
            let Some(block) = self
                .projection()
                .blocks_for_region(&edit.range)
                .into_iter()
                .find(|block| {
                    block.range.start <= edit.range.start
                        && edit.range.end <= block.range.end
                        && !block.style.is_code_block()
                        && matches!(block.kind, super::BlockKind::ListItem { .. })
                })
            else {
                return false;
            };
            if markdown_block_styles::empties_body(&edits[index..], &block.range) {
                // An empty item can change the enclosing list's looseness.
                return false;
            }
            let Some(body) = self.projection().source_range(block.range) else {
                return false;
            };
            source_bodies.push(body);
        }
        // Cooked body patches retain the source labels. Their enclosing list
        // stack may begin before this local parse region, so retain its already
        // validated level, ordinal, and paragraph membership.
        patches.iter().all(|patch| {
            source_bodies
                .iter()
                .any(|body| {
                    if body.start > patch.range.start || patch.range.end > body.end {
                        return false;
                    }
                    // An authored prefix can create another list/quote/heading
                    // inside the retained item. Its old container partition is
                    // no longer proof of the candidate's structure, even though
                    // the patch lies entirely inside the old visible body.
                    let Ok(replacement) = self.encoding().decode_region(&patch.replacement, patch.range.start) else {
                        return false;
                    };
                    if replacement.text.contains(['\r', '\n']) {
                        return false;
                    }
                    if patch.range.start == body.start {
                        if replacement.text.starts_with([' ', '\t']) {
                            // Raw clipboard source is not necessarily escaped
                            // like typed prose. Leading whitespace may become
                            // list padding, so require the parsed candidate.
                            return false;
                        }
                        let prefix = replacement.text.trim_start_matches([' ', '\t']);
                        let begins_item = super::markdown_blocks::marker_prefix_geometry(prefix)
                            .is_some_and(|(content, _)| {
                                content < prefix.len()
                                    || prefix.ends_with([' ', '\t'])
                                    || patch.range.end == body.end
                            });
                        let rule = prefix.len() >= 3
                            && ['-', '*', '_'].iter().any(|marker| prefix.chars().all(|ch| ch == *marker));
                        let task = prefix.as_bytes();
                        let begins_task = task.first() == Some(&b'[')
                            && task.get(1).is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'x' | b'X'))
                            && task.get(2) == Some(&b']')
                            && task.get(3).is_some_and(|byte| byte.is_ascii_whitespace());
                        if begins_item || begins_task || rule
                            || prefix.starts_with('>')
                            || prefix.trim_start_matches('#').starts_with([' ', '\t'])
                                && prefix.starts_with('#')
                            || prefix.starts_with("```")
                            || prefix.starts_with("~~~")
                        {
                            return false;
                        }
                    }
                    true
                })
        })
    }

    /// Ancestor list markers can lie before the regional restart. Remove only
    /// the old prose body's hidden indentation, keeping source coordinates and
    /// all visible contributors. Otherwise a continuation is parsed as code
    /// before its validated list ownership is restored.
    fn markdown_list_region_body_input(
        &self,
        input: &super::line_endings::NormalizedText,
        old_formatted: &Range<usize>,
        old_source_start: usize,
        patches: &[SourcePatch],
    ) -> Result<super::line_endings::NormalizedText, ModelTransactionError> {
        let Some(first_source) = input.first_unit().map(|unit| unit.source.start) else {
            return Ok(input.clone());
        };
        let Ok(capture_start) = self.projection().map_source_boundary(
            self.revision(), old_source_start, BoundaryAffinity::Downstream,
        ) else { return Ok(input.clone()); };
        let blocks = self.projection().blocks_for_region(
            &(capture_start.formatted_offset.min(old_formatted.start)..old_formatted.end),
        );
        let mut omitted_items = std::collections::BTreeMap::new();
        for block in &blocks {
            let Some(item) = block.containers.iter().rev()
                .find(|member| member.container.kind == super::ContainerKind::ListItem)
            else { continue; };
            let omitted = omitted_items.entry(item.container.id).or_insert(true);
            if item.starts_here {
                let at = self.projection().source_insertion_point(block.range.start, true)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let row = self.state().source_hard_lines.line_at_offset(at)
                    .and_then(|index| self.state().source_hard_lines.get(index))
                    .ok_or(DocumentError::AmbiguousProjection)?;
                let row_start = rebase_source_boundary(row.start, patches, Association::BeforeInsertion)?;
                if row_start >= first_source {
                    *omitted = false;
                }
            }
        }
        let mut prefixes = std::collections::BTreeMap::new();
        // An empty continuation has a real source caret but no character
        // contributor. Its hidden item indentation still needs the same
        // parser-only removal when the first character is inserted; otherwise
        // a tab or four spaces at this restart falsely gives it Code style.
        for block in &blocks {
            if !block.range.is_empty() || block.range.start < old_formatted.start
                || block.range.end > old_formatted.end || block.style.is_code_block()
                || !matches!(block.kind, super::BlockKind::ListItem { .. })
                || !block.containers.iter().rev()
                    .find(|member| member.container.kind == super::ContainerKind::ListItem)
                    .is_some_and(|member| omitted_items.get(&member.container.id) == Some(&true))
            { continue; }
            let at = self.projection().source_insertion_point(block.range.start, true)
                .ok_or(DocumentError::AmbiguousProjection)?;
            let row = self.state().source_hard_lines.line_at_offset(at)
                .and_then(|index| self.state().source_hard_lines.get(index))
                .ok_or(DocumentError::AmbiguousProjection)?;
            prefixes.insert(row.start, at);
        }
        for span in self.projection().provenance_for_region(old_formatted) {
            let owner = blocks.partition_point(|block| block.range.start <= span.formatted.start)
                .checked_sub(1).and_then(|index| blocks.get(index));
            if span.formatted.is_empty() || span.source.is_empty()
                || !owner.is_some_and(|block| {
                    span.formatted.end <= block.range.end && !block.style.is_code_block()
                        && matches!(block.kind, super::BlockKind::ListItem { .. })
                        && block.containers.iter().rev()
                            .find(|member| member.container.kind == super::ContainerKind::ListItem)
                            .is_some_and(|member| omitted_items.get(&member.container.id) == Some(&true))
                })
            {
                continue;
            }
            let Some(index) = self.state().source_hard_lines.line_at_offset(span.source.start) else { continue; };
            let row = self.state().source_hard_lines.get(index).ok_or(DocumentError::VerificationFailed)?;
            if span.source.end > row.end || prefixes.contains_key(&row.start) {
                continue;
            }
            if self.projection().text_tree().slice(span.formatted.clone())
                .map_err(DocumentError::FormattedTextStorage)?.chars().all(|ch| ch == '\n')
            {
                continue;
            }
            prefixes.insert(row.start, span.source.start);
        }
        let mut removed = Vec::new();
        // A captured item marker can retain indentation from ancestors outside
        // this regional restart. Remove the common ancestor indentation only
        // from parser input; its source bytes and restored list owners remain.
        let lines = super::paragraph_flow::source_lines(input);
        if let Some(first) = lines.iter().find(|line| !input.text[(*line).clone()].trim().is_empty()) {
            let row = &input.text[first.clone()];
            let indentation = row.bytes().take_while(|byte| *byte == b' ').count();
            if indentation > 0 && super::markdown_blocks::marker_prefix_length(&row[indentation..]).is_some() {
                let common = lines.iter().filter(|line| !input.text[(*line).clone()].trim().is_empty())
                    .map(|line| input.text[line.clone()].bytes().take_while(|byte| *byte == b' ').count())
                    .min().unwrap_or(0);
                if common > 0 {
                    removed.extend(lines.iter().filter(|line| !input.text[(*line).clone()].trim().is_empty())
                        .map(|line| line.start..line.start + common));
                }
            }
        }
        for (start, visible) in prefixes {
            let start = rebase_source_boundary(start, patches, Association::BeforeInsertion)?;
            let visible = rebase_source_boundary(visible, patches, Association::BeforeInsertion)?;
            let first = input.unit_partition_point(|unit| unit.source.start < start);
            let end = input.unit_partition_point(|unit| unit.source.end <= visible);
            if first >= end { continue; }
            let first = input.unit(first).unwrap().normalized.start;
            let prefix = &input.text[first..input.unit(end - 1).unwrap().normalized.end];
            let quote = super::markdown_quotes::prefix(prefix);
            let white = prefix[quote..].bytes().take_while(|byte| matches!(byte, b' ' | b'\t')).count();
            if white > 0 {
                let at = first + quote;
                removed.push(at..at + white);
            }
        }
        removed.sort_by_key(|range| range.start);
        let mut merged: Vec<Range<usize>> = Vec::new();
        for range in removed {
            if let Some(last) = merged.last_mut().filter(|last| range.start <= last.end) {
                last.end = last.end.max(range.end);
            } else { merged.push(range); }
        }
        let removed = merged;
        let mut result = super::line_endings::NormalizedText::new(input.encoding);
        result.endings.reserve(input.endings.len());
        let mut ending = 0;
        let mut hidden = 0;
        for unit in input.units() {
            while hidden < removed.len() && removed[hidden].end <= unit.normalized.start { hidden += 1; }
            if removed.get(hidden).is_some_and(|range| range.contains(&unit.normalized.start)) { continue; }
            let start = result.text.len();
            result.text.push_str(&input.text[unit.normalized.clone()]);
            let mut next = unit.clone();
            next.normalized = start..result.text.len();
            while ending < input.endings.len() && input.endings[ending].normalized.start < unit.normalized.start {
                ending += 1;
            }
            if let Some(original) = input.endings.get(ending).filter(|ending| ending.normalized == unit.normalized) {
                let mut original = original.clone();
                original.normalized = next.normalized.clone();
                result.endings.push(original);
            }
            result.push_unit(next);
        }
        Ok(result)
    }

    fn markdown_edit_needs_reference_context(&self, edits: &[TextEdit]) -> bool {
        if !self.format().is_markdown() {
            return false;
        }
        // Many edits can share one long row; scan each row once.
        let mut rows = std::collections::BTreeSet::new();
        edits.iter().any(|edit| {
            if self.markdown_range_has_references(&edit.range) || edit.replacement.contains('[') {
                return true;
            }
            self.projection()
                .hard_line_at_offset(edit.range.start)
                .filter(|&row| rows.insert(row))
                .and_then(|i| self.projection().hard_line_range(i))
                .is_some_and(|range| {
                    self.projection()
                        .text_tree()
                        .slice(range)
                        .is_ok_and(|text| super::markdown_syntax::needs_reference_context(&text))
                })
        })
    }

    /// Projected references in or beside `range`. Formatted text hides code
    /// span and task-marker syntax, so a bounded parse that checks its own
    /// old and new source with `source_needs_reference_context` needs only
    /// this projection check, not the formatted-text bracket check.
    pub(super) fn markdown_range_has_references(&self, range: &Range<usize>) -> bool {
        if !self.format().is_markdown() {
            return false;
        }
        // A reference image hides its brackets in WYSIWYG, but its
        // destination still depends on definitions outside this paragraph.
        // Regional reparsing must retain that global grammar dependency.
        if self.projection().blocks_for_region(range).iter().any(|block|
            self.projection().inline_images_for_region(&block.range).iter().any(|image| !image.inline && !image.html)) {
            return true;
        }
        let reference = |span: &StyleSpan| span.application == StyleApplication::Automatic("Markdown reference".into());
        // Reference definitions may span several physical rows. A
        // continuation row has no bracket of its own, but carries the
        // same global dependency; boundary insertions touch it too.
        self.projection()
            .style_spans_for_region(&(range.start.saturating_sub(1)
                ..range.end.saturating_add(1).min(self.projection().text_tree().byte_len())))
            .iter().any(reference)
            || self.projection().blocks_for_region(range).iter().any(|block|
                self.projection().style_spans_for_region(&block.range).iter().any(reference))
    }

    /// Whether a heading block takes its level from an underline row rather
    /// than ATX markers on its own row.
    fn markdown_setext_heading(&self, block: &super::Block) -> Result<bool, DocumentError> {
        let content = self.projection().source_range(block.range.clone())
            .ok_or(DocumentError::AmbiguousProjection)?;
        let lines = &self.state().source_hard_lines;
        let line = lines.line_at_offset(content.end.saturating_sub(1).max(content.start))
            .ok_or(DocumentError::AmbiguousProjection)?;
        let Some(next) = lines.get(line + 1) else { return Ok(false) };
        if next.len() > 4096 {
            return Ok(false);
        }
        let bytes = self.state().source.bytes_in(next.clone()).ok_or(DocumentError::AmbiguousProjection)?;
        let row = self.encoding().decode_region(&bytes, next.start)?.text;
        let underline = super::markdown_quotes::prefix(&row);
        let underline = row[underline..].trim();
        Ok(!underline.is_empty() && (underline.bytes().all(|byte| byte == b'=')
            || underline.bytes().all(|byte| byte == b'-')))
    }

    fn line_local_projection_region(
        &self,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
    ) -> Result<Option<LineLocalProjectionRegion>, ModelTransactionError> {
        self.line_local_projection_region_with_context(edits, source_patches, false)
    }

    /// Whether a patch adds or removes a quote marker in its row's container
    /// prefix: only whitespace and quote markers precede it there.
    fn patches_change_row_quote_prefix(&self, patches: &[SourcePatch]) -> Result<bool, DocumentError> {
        const PREFIX_LIMIT: usize = 64;
        for patch in patches {
            let Some(row) = self.state().source_hard_lines.line_at_offset(patch.range.start)
                .and_then(|line| self.state().source_hard_lines.get(line)) else { continue; };
            if patch.range.start - row.start > PREFIX_LIMIT { continue; }
            let before = self.state().source.bytes_in(row.start..patch.range.start)
                .ok_or(DocumentError::AmbiguousProjection)?;
            if !self.encoding().decode_region(&before, row.start)?.text.chars().all(|c| matches!(c, ' ' | '\t' | '>')) {
                continue;
            }
            let old = self.state().source.bytes_in(patch.range.start..patch.range.end.min(patch.range.start + PREFIX_LIMIT))
                .ok_or(DocumentError::AmbiguousProjection)?;
            let new = &patch.replacement[..patch.replacement.len().min(PREFIX_LIMIT)];
            for bytes in [&old[..], new] {
                // A bounded slice may end inside an encoded scalar.
                let text = match self.encoding().decode_region(bytes, patch.range.start) {
                    Ok(decoded) => decoded.text,
                    Err(_) => return Ok(true),
                };
                if text.trim_start_matches([' ', '\t']).starts_with('>') {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn line_local_projection_region_with_context(
        &self,
        edits: &[TextEdit],
        source_patches: &[SourcePatch],
        authored_syntax: bool,
    ) -> Result<Option<LineLocalProjectionRegion>, ModelTransactionError> {
        if markdown_html_edit::edit_changes_literal_html_grammar(self, edits)? {
            return candidate::decline(Strategy::LineLocal, "edit changes literal HTML grammar");
        }
        if self.markdown_edit_needs_reference_context(edits) {
            return candidate::decline(Strategy::LineLocal, "edit needs reference definitions");
        }
        if edits.iter().any(|edit| self.projection().table_at(edit.range.start).is_some() || self.projection().table_at(edit.range.end).is_some()) { return candidate::decline(Strategy::LineLocal, "edit touches a table"); }
        let fills_empty_item = self.markdown_edits_fill_empty_list_item(edits);
        if self.format() == Format::Markdown && edits.iter().any(|edit| {
            // Unclosed HTML can own text beyond the regional list context.
            self.projection().blocks_for_region(&edit.range).iter().any(|block| {
                block.range.is_empty() && block.kind == super::BlockKind::Paragraph
                    && self.projection().blocks_for_region(&(
                        block.range.start.saturating_sub(1)
                            ..block.range.end.saturating_add(1).min(self.projection().text_tree().byte_len())
                    )).iter().any(|neighbor| neighbor.markdown_html)
            })
        }) { return candidate::decline(Strategy::LineLocal, "empty paragraph beside unclosed HTML"); }
        // An explicit prose separator proves independence from the following
        // paragraph. Capture its small source contributor, never that body's
        // potentially unbounded physical line.
        let mut retained_separator = if self.format() == Format::Markdown {
            edits.first().and_then(|edit| {
                let line = self.projection().hard_line_at_offset(edit.range.start)?;
                let row = self.projection().hard_line_range(line)?;
                if !edits.iter().all(|edit| row.start <= edit.range.start
                    && edit.range.end <= row.end && !edit.replacement.contains(['\n', '\r'])) {
                    return None;
                }
                let blocks = self.projection().blocks_for_region(&row);
                if !blocks.iter().any(|block| block.range == row
                    && block.kind == super::BlockKind::Paragraph && block.quote_depth == 0
                    && !block.markdown_html) {
                    return None;
                }
                self.projection().provenance_for_region(&(row.end..row.end + 1))
                    .into_iter().find(|span| span.formatted == (row.end..row.end + 1)
                        && !span.source.is_empty()).map(|span| span.source)
            }).filter(|boundary| markdown_block_styles::explicit_paragraph_separator(
                self, boundary, source_patches).unwrap_or(false))
        } else {
            None
        };
        if self.format() == Format::Markdown {
            for patch in source_patches.iter().filter(|_| !authored_syntax) {
                let old = self
                    .state()
                    .source
                    .bytes_in(patch.range.clone())
                    .ok_or(DocumentError::VerificationFailed)?;
                for bytes in [&old, &patch.replacement] {
                    let decoded = self.encoding().decode_region(bytes, patch.range.start)?;
                    if !normalize(&decoded, self.file_format()).endings.is_empty() {
                        if !fills_empty_item && !retained_separator.as_ref().is_some_and(|separator| {
                            separator.start < patch.range.start
                                && patch.range.end <= separator.end
                        }) {
                            return candidate::decline(Strategy::LineLocal, "patch changes line endings outside a retained separator");
                        }
                    }
                }
            }
        }
        if self.format().is_markdown()
            && edits.iter().any(|edit| {
                (!authored_syntax && edit.replacement.contains(['`', '~']))
                    || self
                        .projection()
                        .blocks_for_region(&edit.range)
                        .iter()
                        .any(|block| {
                            block.markdown_html
                                || super::edit_boundary::is_code_paragraph(self, block)
                                    .unwrap_or(true)
                        })
            })
        {
            return candidate::decline(Strategy::LineLocal, "code, HTML or fence-delimiter edit");
        }
        if edits.is_empty() {
            return candidate::decline(Strategy::LineLocal, "no retained edits");
        }
        for edit in edits.iter().filter(|_| !self.format().is_literal()) {
            let replaced = self
                .projection()
                .text_tree()
                .slice(edit.range.clone())
                .map_err(DocumentError::FormattedTextStorage)?;
            if edit.replacement.contains('\r')
                || replaced.contains('\r')
                || edit.replacement.contains('\n')
                || replaced.contains('\n')
            {
                // Edits that change hard-line topology require the whole pipeline.
                return candidate::decline(Strategy::LineLocal, "edit changes hard-line topology");
            }
        }

        let mut first_line = usize::MAX;
        let mut last_line = 0usize;
        let mut list_grammar_region = false;
        for edit in edits {
            let Some(line) = self.projection().hard_line_at_offset(edit.range.start) else {
                return candidate::decline(Strategy::LineLocal, "edited hard line not found");
            };
            let Some(line_range) = self.projection().hard_line_range(line) else {
                return candidate::decline(Strategy::LineLocal, "edited hard line not found");
            };
            if edit.range.start < line_range.start
                || (!self.format().is_literal() && edit.range.end > line_range.end)
            {
                return candidate::decline(Strategy::LineLocal, "edit spans hard lines");
            }
            first_line = first_line.min(line);
            last_line = last_line.max(if self.format().is_literal() {
                self.projection()
                    .hard_line_at_offset(edit.range.end)
                    .unwrap_or(line)
            } else {
                line
            });
        }
        if self.format() == Format::Markdown {
            let start = self.projection().hard_line_range(first_line).unwrap().start;
            let end = self.projection().hard_line_range(last_line).unwrap().end;
            let blocks = self.projection().blocks_for_region(&(start..end));
            if let (Some(first), Some(last)) = (blocks.first(), blocks.last()) {
                first_line = first_line.min(
                    self.projection()
                        .hard_line_at_offset(first.range.start)
                        .unwrap(),
                );
                last_line = last_line.max(
                    self.projection()
                        .hard_line_at_offset(last.range.end)
                        .unwrap(),
                );
            }
            // A setext heading's underline is a separate source row. When an
            // edit replaces the heading's whole text, the regional parse loses
            // the contributor that ties its row to that underline and would
            // publish a paragraph.
            if blocks.iter().any(|block| matches!(block.kind, super::BlockKind::Heading(_))
                && !block.range.is_empty()
                && edits.iter().any(|edit| edit.range.start <= block.range.start && block.range.end <= edit.range.end)
                && self.markdown_setext_heading(block).unwrap_or(true))
            {
                return candidate::decline(Strategy::LineLocal, "edit replaces a setext heading's whole text");
            }
            // Authored rows added at an empty paragraph (an alert marker
            // above its empty body) leave no visible row for the regional row
            // map to pair with the neighbor captured below that paragraph.
            if authored_syntax && blocks.iter().any(|block| block.range.is_empty())
                && source_patches.iter().any(|patch| patch.replacement.contains(&b'\n') || patch.replacement.contains(&b'\r'))
            {
                return candidate::decline(Strategy::LineLocal, "authored rows at an empty paragraph");
            }
            // New block syntax before blank rows can take ownership of them
            // (an item owns following blank lines), which the edited row's
            // parse cannot see.
            if authored_syntax && last_line + 1 < self.projection().hard_line_count()
                && self.projection().blocks_for_region(&self.projection().hard_line_range(last_line + 1).unwrap())
                    .iter().any(|block| block.range.is_empty())
            {
                return candidate::decline(Strategy::LineLocal, "authored syntax precedes empty paragraphs");
            }
            if fills_empty_item && last_line + 1 < self.projection().hard_line_count() {
                // Filling an empty marker can change the ownership of the
                // following indented paragraph. Its support separator and the
                // affected neighbor are part of the same list grammar proof.
                let next = self.projection().hard_line_range(last_line + 1).unwrap();
                let neighbors = self.projection().blocks_for_region(&next);
                if neighbors.iter().any(|block| block.markdown_html) { return candidate::decline(Strategy::LineLocal, "HTML follows a filled empty list item"); }
                // Filled, the item can also own the blank rows after it. The
                // block beyond them decides where it ends, which a parse that
                // stops at those rows cannot see.
                if neighbors.iter().any(|block| block.range.is_empty()) {
                    return candidate::decline(Strategy::LineLocal, "blank rows follow a filled empty list item");
                }
                if let Some(last) = neighbors.last() {
                    last_line = self.projection().hard_line_at_offset(last.range.end).unwrap();
                    retained_separator = None;
                }
            }
            // Prose can absorb the next physical line as a setext underline
            // or continuation. Verify sensitive neighbors with the edit
            // instead of inheriting their old projection.
            if last_line + 1 < self.projection().hard_line_count() {
                let next = self.projection().hard_line_range(last_line + 1).unwrap();
                let neighbors = self.projection().blocks_for_region(&next);
                if retained_separator.is_none() && blocks.iter().any(|block| {
                    block.range.is_empty() && block.kind == super::BlockKind::Paragraph
                })
                {
                    if neighbors.iter().any(|block| {
                        block.markdown_html
                            || super::edit_boundary::is_code_paragraph(self, block).unwrap_or(true)
                    }) {
                        return candidate::decline(Strategy::LineLocal, "code or HTML follows the edited prose");
                    }
                    if let Some(last) = neighbors.last() {
                        last_line = self.projection().hard_line_at_offset(last.range.end).unwrap();
                    }
                }
            }
            // A quote marker added or removed at a row's start can join the
            // edited rows to an adjacent container, or split them from one.
            // That ownership change reaches beyond the edited rows. List
            // markers are covered by the list-context checks below.
            if self.patches_change_row_quote_prefix(source_patches)?
                && [first_line.checked_sub(1), Some(last_line + 1)].into_iter().flatten()
                    .filter_map(|line| self.projection().hard_line_range(line))
                    .any(|row| self.projection().blocks_for_region(&row).iter()
                        .any(|block| !block.containers.is_empty()))
            {
                return candidate::decline(Strategy::LineLocal, "quote syntax beside another container");
            }
            if !self.can_inherit_markdown_list_context(edits, source_patches) {
                let in_list = |line| {
                    self.projection()
                        .hard_line_range(line)
                        .is_some_and(|range| {
                            self.projection()
                                .blocks_for_region(&range)
                                .iter()
                                .any(|block| matches!(block.kind, super::BlockKind::ListItem { .. })
                                    || block.containers.iter().any(|member|
                                        matches!(member.container.kind, super::ContainerKind::List { .. })))
                        })
                };
                let empty_beside_list = blocks.iter().any(|block| block.range.is_empty())
                    && (first_line.checked_sub(1).is_some_and(in_list)
                        || (last_line + 1 < self.projection().hard_line_count() && in_list(last_line + 1)));
                if authored_syntax || (first_line..=last_line).any(in_list) || empty_beside_list {
                    // List grammar reaches adjacent items even when an editable
                    // empty paragraph lies between them. Creation also changes
                    // a neighboring list's first item and tight/loose spacing.
                    // Only literal body edits can inherit those dependencies.
                    let indexed = self.projection().list_indentation_blocks();
                    let first = indexed.index_touching_point(self.projection().hard_line_range(first_line).unwrap().start)
                        .ok_or(DocumentError::VerificationFailed)?;
                    let last = indexed.index_touching_point(self.projection().hard_line_range(last_line).unwrap().end)
                        .ok_or(DocumentError::VerificationFailed)?;
                    let first = indexed.find_navigation(0..first, true, |summary| summary.flags & 16 != 0)
                        .map_or(0, |index| index + 1);
                    let end = indexed.find_navigation(last + 1..indexed.len(), false, |summary| summary.flags & 16 != 0)
                        .unwrap_or(indexed.len());
                    // A complete list is a grammar dependency in its own right:
                    // its item count is independent of the small paragraph-band
                    // limit. The first unrelated owner still ends this region.
                    list_grammar_region = indexed.find_navigation(first..end, false, |summary| summary.maximum > 0).is_some();
                    if list_grammar_region {
                        let list_first = self.projection().hard_line_at_offset(indexed.get(first).unwrap().range.start).unwrap();
                        let list_last = self.projection().hard_line_at_offset(indexed.get(end - 1).unwrap().range.end).unwrap();
                        if list_last != last_line { retained_separator = None; }
                        first_line = list_first;
                        last_line = list_last;
                    }
                }
            }
            if list_grammar_region && first_line > 0 {
                let start = self.projection().hard_line_range(first_line).unwrap().start;
                let boundary = self.projection().source_range(start - 1..start)
                    .ok_or(DocumentError::AmbiguousProjection)?;
                if !markdown_block_styles::explicit_paragraph_separator(self, &boundary, &[])?
                    || !markdown_block_styles::explicit_paragraph_separator(self, &boundary, source_patches)?
                {
                    // A nonempty marker may interrupt prose where an empty
                    // marker cannot. Capture that preceding owner so a parse
                    // cannot silently borrow a missing outer separator.
                    let previous = self.projection().blocks_for_region(&(start - 1..start - 1));
                    let Some(previous) = previous.iter().find(|block| block.range.end < start) else {
                        return candidate::decline(Strategy::LineLocal, "list grammar region has no preceding owner");
                    };
                    if previous.range.len() > 32768 || !previous.containers.is_empty()
                        || previous.markdown_html || previous.quote_depth != 0 {
                        return candidate::decline(Strategy::LineLocal, "list grammar region follows a structural owner");
                    }
                    first_line = self.projection().hard_line_at_offset(previous.range.start).unwrap();
                }
            }
        }
        let hard_lines = first_line..last_line.saturating_add(1);
        if hard_lines.is_empty()
            || (!self.format().is_literal()
                && !list_grammar_region
                && hard_lines.len() > MAX_LINE_LOCAL_PROJECTION_HARD_LINES)
        {
            return candidate::decline(Strategy::LineLocal, "region exceeds the hard-line limit");
        }

        let first_formatted = self
            .projection()
            .hard_line_range(first_line)
            .ok_or(DocumentError::VerificationFailed)?;
        let last_formatted = self
            .projection()
            .hard_line_range(last_line)
            .ok_or(DocumentError::VerificationFailed)?;
        let mut old_formatted = first_formatted.start..last_formatted.end;
        if list_grammar_region && self.markdown_edit_needs_reference_context(&[
            TextEdit::new(old_formatted.clone(), ""),
        ]) {
            // Neighboring items brought into the parse carry dependencies too.
            // A reference image can resolve through a definition outside this
            // list even when the edited item itself contains no reference.
            return candidate::decline(Strategy::LineLocal, "list region needs reference definitions");
        }
        if self.format().is_literal() && old_formatted.len() > 2 * LITERAL_EDIT_CONTEXT_BYTES {
            let first_edit = edits
                .first()
                .ok_or(DocumentError::VerificationFailed)?
                .range
                .start;
            let last_edit = edits
                .last()
                .ok_or(DocumentError::VerificationFailed)?
                .range
                .end;
            if let Some((extent, _)) = self
                .projection()
                .literal_projection_extent(&(first_edit..last_edit))
            {
                // Compact mapping runs have bounded byte size and break at
                // hard-line separators. The unchanged outer block/line tails
                // are retained by the persistent projection splice.
                old_formatted =
                    extent.start.max(first_formatted.start)..extent.end.min(last_formatted.end);
            }
        }

        // Equal row counts do not establish a Markdown mapping: paragraph
        // separators can hide source rows while inline <br> creates others.
        let mut source_lines = if !self.format().is_markdown()
            && self.state().source_hard_lines.len()
            == self.projection().hard_line_count()
        {
            hard_lines.clone()
        } else if self.format().is_markdown() {
            let provenance = self.projection().provenance_for_region(&old_formatted);
            let (source_start, source_end) = match (provenance.first(), provenance.last()) {
                (Some(first), Some(last)) => (first.source.start, last.source.end),
                _ => {
                    // An empty paragraph contributes no provenance span; its
                    // editable boundary still identifies the physical row.
                    let Ok(range) = super::rich_text::text_source_range(self, &old_formatted)
                    else {
                        return candidate::decline(Strategy::LineLocal, "empty paragraph source row not found");
                    };
                    (range.start, range.end.max(range.start + 1))
                }
            };
            let Some(first) = self.state().source_hard_lines.line_at_offset(source_start) else {
                return candidate::decline(Strategy::LineLocal, "region source row not found");
            };
            let Some(last) = self
                .state()
                .source_hard_lines
                .line_at_offset(source_end.saturating_sub(1))
            else {
                return candidate::decline(Strategy::LineLocal, "region source row not found");
            };
            // An alert's hidden marker line opens its first paragraph's quote.
            // Parse it with that paragraph so the regional quote keeps its kind.
            let first = self.projection().blocks_for_region(&(old_formatted.start..old_formatted.start)).iter()
                .filter(|block| block.range.start == old_formatted.start)
                .find_map(|block| self.alert_opening_line(block))
                .map_or(first, |opening| opening.min(first));
            // The final empty formatted line owns the terminal empty
            // physical source row as well; end-1 identifies its preceding
            // delimiter and would otherwise omit that source record.
            first..if last_line + 1 == self.projection().hard_line_count() {
                self.state().source_hard_lines.len()
            } else {
                last + 1
            }
        } else {
            return candidate::decline(Strategy::LineLocal, "region does not map to source rows");
        };
        let old_source_start = self
            .state()
            .source_hard_lines
            .get(source_lines.start)
            .ok_or(DocumentError::VerificationFailed)?
            .start;
        let old_source_end = if let Some(separator) = &retained_separator {
            source_lines.end = self.state().source_hard_lines.line_at_offset(separator.end)
                .ok_or(DocumentError::VerificationFailed)?;
            separator.end
        } else if last_line + 1 == self.projection().hard_line_count() {
            self.state()
                .source_hard_lines
                .get(source_lines.end - 1)
                .ok_or(DocumentError::VerificationFailed)?
                .end
        } else {
            self.projection()
                .source_range(last_formatted.end..last_formatted.end + 1)
                .ok_or(DocumentError::AmbiguousProjection)?
                .start
        };
        // A trailing row without provenance, such as an empty list item's
        // marker, still lies in the regional source; replace its record too.
        if retained_separator.is_none() && old_source_end > old_source_start {
            let last = self.state().source_hard_lines.line_at_offset(old_source_end - 1)
                .ok_or(DocumentError::VerificationFailed)?;
            source_lines.end = source_lines.end.max(last + 1);
        }
        let mut old_source = old_source_start..old_source_end;
        if (self.format().is_literal())
            && (old_formatted.start != first_formatted.start
                || old_formatted.end != last_formatted.end)
        {
            old_source = self
                .projection()
                .source_range(old_formatted.clone())
                .ok_or(DocumentError::AmbiguousProjection)?;
        }
        if source_patches.iter().any(|patch| {
            patch.part != SourcePartId::PRIMARY
                || patch.range.start < old_source.start
                || patch.range.end > old_source.end
        }) {
            return candidate::decline(Strategy::LineLocal, "patch extends beyond the regional source");
        }
        if authored_syntax && !list_grammar_region && old_source.len() > 32768 {
            return Err(DocumentError::UnsupportedFormatting.into());
        }

        Ok(Some(LineLocalProjectionRegion {
            hard_lines,
            source_lines,
            old_formatted,
            old_source,
            retained_separator,
        }))
    }
}

fn invalid_style_property_target(
    property: StyleProperty,
    target: StylePropertyTarget,
) -> ModelTransactionError {
    ModelTransactionError::Style(StyleTransactionError::InvalidPropertyTarget { property, target })
}

fn merge_character_properties(
    target: &mut CharacterProperties,
    declarations: &CharacterProperties,
) {
    // Configuration updates historically leave semantic bold unchanged. Keep
    // that policy separate from ordinary source/style cascade merging.
    let bold = target.bold;
    target.merge_declarations(declarations);
    target.bold = bold;
}

fn clear_character_properties(
    target: &mut CharacterProperties,
    properties: &BTreeSet<StyleProperty>,
    expected: StylePropertyTarget,
) -> Result<(), ModelTransactionError> {
    for property in properties {
        if !target.clear_declaration(*property) {
            return Err(invalid_style_property_target(*property, expected));
        }
    }
    Ok(())
}

fn clear_block_properties(
    target: &mut BlockProperties,
    properties: &BTreeSet<StyleProperty>,
    expected: StylePropertyTarget,
) -> Result<(), ModelTransactionError> {
    for property in properties {
        match property {
            StyleProperty::CanvasBackground => target.background = None,
            StyleProperty::CanvasPaddingTop => target.padding_top = None,
            StyleProperty::CanvasPaddingRight => target.padding_right = None,
            StyleProperty::CanvasPaddingBottom => target.padding_bottom = None,
            StyleProperty::CanvasPaddingLeft => target.padding_left = None,
            _ => return Err(invalid_style_property_target(*property, expected)),
        }
    }
    Ok(())
}

fn validate_projection_style_configuration(
    projection: &FormattedDocument,
    style_sheet: &StyleSheet,
    document_style: &DocumentStyleAssignment,
) -> Result<(), StyleError> {
    style_sheet.resolve_document_assignment(document_style)?;
    for block in projection.blocks() {
        style_sheet.resolve_assigned_paragraph_style(
            document_style,
            &block.style,
            &block.direct_paragraph,
            &block.direct_default_character,
            None,
            &CharacterProperties::default(),
        )?;
    }
    for span in projection.style_spans() {
        if let StyleApplication::Named(style) = &span.application {
            style_sheet
                .character_style(style)
                .ok_or_else(|| StyleError::UnknownStyle(style.clone()))?;
        }
    }
    validate_percentage_font_contexts(projection, style_sheet, document_style, None)
}

/// Only extreme point sizes can overflow or underflow an allowed percentage.
/// Inspect declarations/identities first; ordinary edits do not resolve every
/// character interval merely because the sheet contains a relative size.
fn validate_percentage_font_contexts(
    projection: &FormattedDocument,
    sheet: &StyleSheet,
    document_style: &DocumentStyleAssignment,
    affected: Option<Range<usize>>,
) -> Result<(), StyleError> {
    use super::FontSize;
    if !sheet
        .character_styles()
        .any(|style| matches!(style.properties.size, Some(FontSize::Percentage(_))))
    {
        return Ok(());
    }
    let extreme = |size: f32| size > f32::MAX / 10.0 || size < f32::from_bits(10);
    let mut extreme_styles = BTreeSet::new();
    for style in sheet
        .block_styles()
        .filter(|style| style.role == super::BlockRole::Paragraph)
    {
        let resolved = sheet.resolve_assigned_paragraph_style(
            document_style,
            &style.id,
            &BlockProperties::default(),
            &CharacterProperties::default(),
            None,
            &CharacterProperties::default(),
        )?;
        if extreme(resolved.character.size) {
            extreme_styles.insert(style.id.clone());
        }
    }
    let could_be_extreme = |style: &StyleId, properties: &CharacterProperties| match properties.size
    {
        Some(FontSize::Points(size)) => extreme(size),
        Some(FontSize::Percentage(_)) => true,
        None => extreme_styles.contains(style),
    };
    let mut ranges = BTreeSet::new();
    let blocks = affected
        .as_ref()
        .map(|range| projection.blocks_for_region(range));
    for block in blocks.as_deref().unwrap_or_else(|| projection.blocks()) {
        if !block.range.is_empty()
            && could_be_extreme(&block.style, &block.direct_default_character)
        {
            ranges.insert((block.range.start, block.range.end));
        }
    }

    for (start, end) in ranges {
        let range = start..end;
        let mut boundaries = BTreeSet::from([start, end]);
        for span in projection.style_spans_for_region(&range) {
            boundaries.extend([span.range.start.max(start), span.range.end.min(end)]);
        }
        for block in projection.blocks_for_region(&range) {
            boundaries.extend([block.range.start.max(start), block.range.end.min(end)]);
        }
        for at in boundaries.into_iter().filter(|at| *at < end) {
            // A hard-line boundary has no font-bearing text of its own.
            if !projection
                .blocks_for_region(&(at..at))
                .iter()
                .any(|block| block.range.contains(&at))
            {
                continue;
            }
            if super::rich_text::resolved_character_at_with_style_context(
                projection,
                at,
                sheet,
                document_style,
            )
            .is_none()
            {
                return Err(StyleError::InvalidStylePropertyValue {
                    style: sheet.base_paragraph.clone(),
                    property: StyleProperty::CharacterSize,
                });
            }
        }
    }
    Ok(())
}

fn configuration_style_change_summary(
    projection: &FormattedDocument,
    before_sheet: &StyleSheet,
    after_sheet: &StyleSheet,
    before_assignment: &DocumentStyleAssignment,
    after_assignment: &DocumentStyleAssignment,
    intent: &ConfigurationStyleIntent,
) -> Result<StyleChangeSummary, StyleError> {
    let mut affected_block_styles = BTreeSet::new();
    let mut affected_character_styles = BTreeSet::new();
    let mut changed_properties = BTreeSet::new();
    let root_configuration_changed = !matches!(intent, ConfigurationStyleIntent::EditDefinition(_));

    if let ConfigurationStyleIntent::EditDefinition(edit) = intent {
        if edit.is_block() {
            collect_block_dependents(before_sheet, edit.style_id(), &mut affected_block_styles);
            collect_block_dependents(after_sheet, edit.style_id(), &mut affected_block_styles);
            changed_properties.extend(effective_block_definition_changes(
                before_sheet,
                after_sheet,
                before_assignment,
                after_assignment,
                &affected_block_styles,
            )?);
        } else {
            collect_character_dependents(
                before_sheet,
                edit.style_id(),
                &mut affected_character_styles,
            );
            collect_character_dependents(
                after_sheet,
                edit.style_id(),
                &mut affected_character_styles,
            );
            changed_properties.extend(effective_character_definition_changes(
                before_sheet,
                after_sheet,
                before_assignment,
                after_assignment,
                &affected_character_styles,
            )?);
        }
    } else {
        if matches!(
            intent,
            ConfigurationStyleIntent::AssignDocumentStyle(_)
                | ConfigurationStyleIntent::SetDocumentDefaultCharacter(_)
                | ConfigurationStyleIntent::ClearDocumentDefaultCharacter(_)
        ) {
            affected_block_styles.extend(after_sheet.block_styles().map(|style| style.id.clone()));
        }
        let before = before_sheet.resolve_document_assignment(before_assignment)?;
        let after = after_sheet.resolve_document_assignment(after_assignment)?;
        changed_properties.extend(before.changed_properties(&after));
    }

    let affected_ranges = if root_configuration_changed {
        std::iter::once(0..projection.text_tree().byte_len()).collect()
    } else {
        projection.style_dependency_ranges(&affected_block_styles, &affected_character_styles)
    };
    let invalidation_effects = if affected_ranges.is_empty() {
        BTreeSet::new()
    } else {
        changed_properties
            .iter()
            .map(|property| property.invalidation_effect())
            .collect()
    };

    Ok(StyleChangeSummary {
        before_revision: before_sheet.revision,
        after_revision: after_sheet.revision,
        changed_properties,
        invalidation_effects,
        affected_block_styles: affected_block_styles.into_iter().collect(),
        affected_character_styles: affected_character_styles.into_iter().collect(),
        affected_ranges,
    })
}

fn collect_block_dependents(sheet: &StyleSheet, style: &StyleId, output: &mut BTreeSet<StyleId>) {
    if let Some(dependents) = sheet.dependency_index().block_dependents(style) {
        output.extend(dependents.iter().cloned());
    }
}

fn collect_character_dependents(
    sheet: &StyleSheet,
    style: &StyleId,
    output: &mut BTreeSet<StyleId>,
) {
    if let Some(dependents) = sheet.dependency_index().character_dependents(style) {
        output.extend(dependents.iter().cloned());
    }
}

fn effective_block_definition_changes(
    before_sheet: &StyleSheet,
    after_sheet: &StyleSheet,
    before_assignment: &DocumentStyleAssignment,
    after_assignment: &DocumentStyleAssignment,
    affected: &BTreeSet<StyleId>,
) -> Result<BTreeSet<StyleProperty>, StyleError> {
    let mut changed = BTreeSet::new();
    for id in affected {
        let Some(before) = before_sheet.block_style(id) else {
            continue;
        };
        let after_id = if after_sheet.block_style(id).is_some() {
            id
        } else if before.role == super::BlockRole::Document {
            &after_sheet.base_paragraph
        } else {
            &after_sheet.base_paragraph
        };
        let after = after_sheet
            .block_style(after_id)
            .ok_or_else(|| StyleError::UnknownStyle(after_id.clone()))?;
        if before.role != after.role {
            changed.extend(before.block.changed_properties(&BlockProperties::default()));
            changed.extend(after.block.changed_properties(&BlockProperties::default()));
            changed.extend(
                before
                    .character
                    .changed_properties(&CharacterProperties::default()),
            );
            changed.extend(
                after
                    .character
                    .changed_properties(&CharacterProperties::default()),
            );
            continue;
        }
        match before.role {
            super::BlockRole::Document => {
                let before = before_sheet.resolve_document_style(
                    id,
                    &BlockProperties::default(),
                    &CharacterProperties::default(),
                )?;
                let after = after_sheet.resolve_document_style(
                    after_id,
                    &BlockProperties::default(),
                    &CharacterProperties::default(),
                )?;
                changed.extend(before.changed_properties(&after));
            }
            super::BlockRole::Paragraph
            | super::BlockRole::Quote
            | super::BlockRole::CodeBlock
            | super::BlockRole::List
            | super::BlockRole::ListItem
            | super::BlockRole::Table
            | super::BlockRole::Container => {
                let before = before_sheet.resolve_assigned_paragraph_style(
                    before_assignment,
                    id,
                    &BlockProperties::default(),
                    &CharacterProperties::default(),
                    None,
                    &CharacterProperties::default(),
                )?;
                let after = after_sheet.resolve_assigned_paragraph_style(
                    after_assignment,
                    after_id,
                    &BlockProperties::default(),
                    &CharacterProperties::default(),
                    None,
                    &CharacterProperties::default(),
                )?;
                changed.extend(before.changed_properties(&after));
            }
        }
    }
    Ok(changed)
}

fn effective_character_definition_changes(
    before_sheet: &StyleSheet,
    after_sheet: &StyleSheet,
    before_assignment: &DocumentStyleAssignment,
    after_assignment: &DocumentStyleAssignment,
    affected: &BTreeSet<StyleId>,
) -> Result<BTreeSet<StyleProperty>, StyleError> {
    let mut changed = BTreeSet::new();
    for id in affected {
        if before_sheet.character_style(id).is_none() {
            continue;
        }
        let before = before_sheet.resolve_assigned_paragraph_style(
            before_assignment,
            &before_sheet.base_paragraph,
            &BlockProperties::default(),
            &CharacterProperties::default(),
            Some(id),
            &CharacterProperties::default(),
        )?;
        let after_id = after_sheet.character_style(id).map(|_| id);
        // Equal values in Base Paragraph do not imply equal values elsewhere:
        // clearing an explicit 14pt declaration exposes a heading's 24pt size.
        // Compare sparse named chains as well, so declarations that begin or
        // stop masking paragraph context invalidate their dependent ranges.
        // This depends only on style ancestry, never a whole-document traversal.
        changed.extend(
            before_sheet
                .named_character_declarations(Some(id))?
                .changed_properties(&after_sheet.named_character_declarations(after_id)?),
        );
        let after = after_sheet.resolve_assigned_paragraph_style(
            after_assignment,
            &after_sheet.base_paragraph,
            &BlockProperties::default(),
            &CharacterProperties::default(),
            after_id,
            &CharacterProperties::default(),
        )?;
        changed.extend(before.character.changed_properties(&after.character));
    }
    Ok(changed)
}

fn markdown_style_markers(style: SemanticInlineStyle) -> &'static [&'static str] {
    match style {
        SemanticInlineStyle::Strong => &["**", "__"],
        SemanticInlineStyle::Emphasis => &["*", "_"],
        SemanticInlineStyle::Code => &["`"],
    }
}

fn preferred_markdown_style_marker(style: SemanticInlineStyle) -> &'static str {
    markdown_style_markers(style)[0]
}

fn application_has_semantic_style(application: &StyleApplication, style: SemanticInlineStyle) -> bool {
    match application {
        StyleApplication::Semantic(candidate) => *candidate == style,
        StyleApplication::Direct(properties) => match style {
            SemanticInlineStyle::Strong => properties.bold == Some(true),
            SemanticInlineStyle::Emphasis => properties.slant == Some(super::FontSlant::Italic),
            SemanticInlineStyle::Code => false,
        },
        _ => false,
    }
}

fn semantic_style_coverage(spans: &[StyleSpan], style: SemanticInlineStyle) -> Vec<Range<usize>> {
    let mut ranges = spans
        .iter()
        .filter(|span| application_has_semantic_style(&span.application, style))
        .map(|span| span.range.clone())
        .collect::<Vec<_>>();
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut coverage: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(previous) = coverage.last_mut().filter(|previous| range.start <= previous.end) {
            previous.end = previous.end.max(range.end);
        } else {
            coverage.push(range);
        }
    }
    coverage
}

fn subtract_style_coverage(range: &Range<usize>, coverage: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut uncovered = Vec::new();
    let mut at = range.start;
    for covered in coverage {
        if covered.end <= at {
            continue;
        }
        if range.end <= covered.start {
            break;
        }
        if at < covered.start {
            uncovered.push(at..covered.start);
        }
        at = at.max(covered.end);
    }
    if at < range.end {
        uncovered.push(at..range.end);
    }
    uncovered
}

fn semantic_style_edit_was_exactly_projected(
    before: &[StyleSpan],
    after: &[StyleSpan],
    range: &Range<usize>,
    style: SemanticInlineStyle,
    enabled: bool,
) -> bool {
    let target = StyleSpan {
        range: range.clone(),
        application: StyleApplication::Semantic(style),
    };
    let mut expected = before.to_vec();
    if enabled {
        expected.push(target);
    }

    // Semantic emphasis is a boolean treatment. Extending an existing scope
    // may merge adjacent spans, but must produce exactly the requested coverage
    // and retain every unrelated style span, including nested treatments.
    let expected_coverage = if enabled {
        semantic_style_coverage(&expected, style)
    } else {
        semantic_style_coverage(before, style)
            .into_iter()
            .flat_map(|covered| subtract_style_coverage(&covered, std::slice::from_ref(range)))
            .collect()
    };
    if expected_coverage != semantic_style_coverage(after, style) {
        return false;
    }
    // Passive HTML projects <strong>/<em> as direct properties. Compare
    // their exact coverage with Markdown semantic markers, then retain every
    // other declaration. Adding a nested scope can split an existing direct
    // span, so coalesce equivalent retained spans before comparing them.
    let without_target = |spans: &[StyleSpan]| {
        let mut retained: Vec<StyleSpan> = Vec::new();
        for span in spans {
            let mut span = span.clone();
            if span.application == StyleApplication::Semantic(style) { continue; }
            if let StyleApplication::Direct(properties) = &mut span.application {
                match style {
                    SemanticInlineStyle::Strong if properties.bold == Some(true) => properties.bold = None,
                    SemanticInlineStyle::Emphasis if properties.slant == Some(super::FontSlant::Italic) => properties.slant = None,
                    _ => {}
                }
                if **properties == CharacterProperties::default() { continue; }
            }
            if let Some(previous) = retained.iter_mut().find(|previous|
                previous.application == span.application && previous.range.end == span.range.start) {
                previous.range.end = span.range.end;
            } else { retained.push(span); }
        }
        retained
    };
    let sorted = |spans: &[StyleSpan]| {
        let mut spans = spans.to_vec();
        spans.sort_by_key(|span| span.range.start);
        spans
    };
    expected = without_target(&sorted(&expected));
    let mut unmatched = without_target(&sorted(after));

    // Named Code is the editable appearance of the semantic code marker.
    // Its assignment is created/removed by the same source delimiters.
    if style == SemanticInlineStyle::Code {
        let named = StyleSpan {
            range: range.clone(),
            application: StyleApplication::Named("Code".into()),
        };
        if enabled {
            expected.push(named);
            expected = without_target(&sorted(&expected));
        } else if let Some(index) = expected.iter().position(|span| span == &named) {
            expected.remove(index);
        }
        if !enabled {
            // Text that is no longer code may be a URL, which Markdown links.
            let link = StyleApplication::Automatic("Link".into());
            unmatched.retain(|span| span.application != link || expected.contains(span)
                || span.range.start < range.start || range.end < span.range.end);
        }
    }
    if expected.len() != unmatched.len() {
        return false;
    }
    expected.into_iter().all(|span| {
        unmatched
            .iter()
            .position(|candidate| candidate == &span)
            .map(|index| {
                unmatched.remove(index);
            })
            .is_some()
    })
}

/// What a Markdown parse determines inside `range`: block kinds and
/// styles and style spans, clipped to the range and made relative
/// to its start. Regional reparses are compared with the published
/// projection through this signature.
#[derive(Debug, PartialEq)]
struct MarkdownRegionSignature {
    blocks: Vec<(
        Range<usize>,
        std::sync::Arc<super::projection::BlockAttributes>,
    )>,
    styles: Vec<(Range<usize>, super::StyleApplication)>,
}

fn markdown_regional_attributes(
    block: &super::Block,
) -> std::sync::Arc<super::projection::BlockAttributes> {
    if block.containers.is_empty() {
        return block.attributes.clone();
    }
    let mut attributes = (*block.attributes).clone();
    attributes.containers = attributes
        .containers
        .iter()
        .map(|member| {
            let mut member = member.clone();
            member.starts_here = false;
            member.ends_here = false;
            member
        })
        .collect::<Vec<_>>()
        .into();
    std::sync::Arc::new(attributes)
}

fn markdown_region_signature(
    projection: &FormattedDocument,
    range: &Range<usize>,
) -> MarkdownRegionSignature {
    let clip = |inner: &Range<usize>| {
        inner.start.max(range.start) - range.start..inner.end.min(range.end) - range.start
    };
    MarkdownRegionSignature {
        blocks: projection
            .blocks_for_region(range)
            .into_iter()
            .map(|block| (clip(&block.range), markdown_regional_attributes(&block)))
            .collect(),
        styles: projection
            .style_spans_for_region(range)
            .into_iter()
            .map(|span| (clip(&span.range), span.application))
            .collect(),
    }
}

fn rebase_source_boundary(
    boundary: usize,
    patches: &[SourcePatch],
    association: Association,
) -> Result<usize, ModelTransactionError> {
    let mut mapped = boundary;
    for patch in patches {
        let precedes = patch.range.end < boundary
            || (patch.range.end == boundary
                && (!patch.range.is_empty() || association == Association::AfterInsertion));
        if precedes {
            mapped = mapped
                .checked_sub(patch.range.len())
                .and_then(|value| value.checked_add(patch.replacement.len()))
                .ok_or(PositionError::ArithmeticOverflow)?;
        }
    }
    Ok(mapped)
}

fn apply_payload_break_edits(
    current_breaks: &[usize],
    edits: &[FormattedPayloadEdit],
    old_region: &Range<usize>,
    new_region: &Range<usize>,
) -> Result<Vec<usize>, PositionError> {
    let inserted_breaks = edits.iter().try_fold(0usize, |count, edit| {
        count
            .checked_add(edit.payload.break_offsets().len())
            .ok_or(PositionError::ArithmeticOverflow)
    })?;
    let mut result = Vec::with_capacity(
        current_breaks
            .len()
            .checked_add(inserted_breaks)
            .ok_or(PositionError::ArithmeticOverflow)?,
    );
    let mut break_index = 0usize;
    let mut old_cursor = old_region.start;
    let mut new_cursor = new_region.start;

    for edit in edits {
        while let Some(&offset) = current_breaks.get(break_index) {
            if offset >= edit.range.start {
                break;
            }
            let relative = offset
                .checked_sub(old_cursor)
                .ok_or(PositionError::ArithmeticOverflow)?;
            result.push(
                new_cursor
                    .checked_add(relative)
                    .ok_or(PositionError::ArithmeticOverflow)?,
            );
            break_index += 1;
        }
        new_cursor = new_cursor
            .checked_add(
                edit.range
                    .start
                    .checked_sub(old_cursor)
                    .ok_or(PositionError::ArithmeticOverflow)?,
            )
            .ok_or(PositionError::ArithmeticOverflow)?;
        while current_breaks
            .get(break_index)
            .is_some_and(|offset| *offset < edit.range.end)
        {
            break_index += 1;
        }
        for &offset in edit.payload.break_offsets() {
            result.push(
                new_cursor
                    .checked_add(offset)
                    .ok_or(PositionError::ArithmeticOverflow)?,
            );
        }
        new_cursor = new_cursor
            .checked_add(edit.payload.text().len())
            .ok_or(PositionError::ArithmeticOverflow)?;
        old_cursor = edit.range.end;
    }

    while let Some(&offset) = current_breaks.get(break_index) {
        let relative = offset
            .checked_sub(old_cursor)
            .ok_or(PositionError::ArithmeticOverflow)?;
        result.push(
            new_cursor
                .checked_add(relative)
                .ok_or(PositionError::ArithmeticOverflow)?,
        );
        break_index += 1;
    }
    let trailing = old_region.end
        .checked_sub(old_cursor)
        .ok_or(PositionError::ArithmeticOverflow)?;
    let computed_length = new_cursor
        .checked_add(trailing)
        .ok_or(PositionError::ArithmeticOverflow)?;
    if computed_length != new_region.end {
        return Err(PositionError::TargetLengthMismatch {
            computed: computed_length,
            actual: new_region.end,
        });
    }
    Ok(result)
}

fn structured_payload_syntax(
    payload: &FormattedTextPayload,
    format: Format,
    in_code: bool,
    file_format: FileFormat,
    encoding: super::Encoding,
) -> String {

    let escape_markdown = format == Format::Markdown && (!in_code || payload.text().contains('`'));
    let mut syntax = String::with_capacity(payload.text().len());
    let mut start = 0usize;
    for &hard_break in payload.break_offsets() {
        let segment = &payload.text()[start..hard_break];
        if escape_markdown {
            syntax.push_str(&if in_code {
                escape_markdown_insert(segment)
            } else {
                escape_markdown_insert_in_encoding(segment, encoding)
            });
        } else {
            syntax.push_str(segment);
        }
        syntax.push_str(file_format.spelling());
        if format == Format::Markdown && !in_code {
            syntax.push_str(file_format.spelling());
        }
        start = hard_break
            .checked_add(1)
            .expect("validated payload break offset is representable");
    }
    let segment = &payload.text()[start..];
    if escape_markdown {
        syntax.push_str(&if in_code {
            escape_markdown_insert(segment)
        } else {
            escape_markdown_insert_in_encoding(segment, encoding)
        });
    } else {
        syntax.push_str(segment);
    }
    syntax
}

fn validate_source_patches(patches: &mut [SourcePatch]) -> Result<(), ModelTransactionError> {
    patches.sort_by_key(|patch| (patch.range.start, patch.range.end));
    for pair in patches.windows(2) {
        if pair[0].range.end > pair[1].range.start
            || (pair[0].range.is_empty()
                && pair[1].range.is_empty()
                && pair[0].range.start == pair[1].range.start)
        {
            return Err(DocumentError::AmbiguousProjection.into());
        }
    }
    Ok(())
}

fn apply_source_patches(
    source: &super::source::SourceSnapshot,
    patches: &[SourcePatch],
) -> Result<super::source::SourceSnapshot, ModelTransactionError> {
    let mut candidate = source.clone();
    for patch in patches.iter().rev() {
        candidate = candidate
            .replace(
                patch.range.start,
                patch.range.end,
                patch.replacement.clone(),
            )
            .ok_or(DocumentError::AmbiguousProjection)?;
    }
    Ok(candidate)
}

/// Match unchanged graphemes by their exact source extent, so changing format
/// interpretation retains anchors throughout the document, including between
/// distant delimiter edits. Equal spelling alone never establishes identity.
pub(super) fn source_backed_reprojection_edits(
    before: &FormattedDocument,
    after: &FormattedDocument,
) -> Vec<TextEdit> {
    source_backed_reprojection_edits_with_patches(before, after, &[])
}

fn source_backed_reprojection_edits_with_patches(
    before: &FormattedDocument,
    after: &FormattedDocument,
    patches: &[SourcePatch],
) -> Vec<TextEdit> {
    let mut deltas = Vec::with_capacity(patches.len() + 1);
    deltas.push(0i128);
    for patch in patches {
        deltas.push(
            deltas.last().unwrap() + patch.replacement.len() as i128 - patch.range.len() as i128,
        );
    }
    // Only unchanged source-backed graphemes retain identity. Rebase their
    // physical ranges before matching the new projection; equal ordinal
    // ranges on opposite sides of an insertion are unrelated source bytes.
    let rebase = |source: Range<usize>| {
        let index = patches.partition_point(|patch| patch.range.end <= source.start);
        if patches
            .get(index)
            .is_some_and(|patch| patch.range.start < source.end)
        {
            return None;
        }
        let delta = deltas[index];
        Some((
            (source.start as i128 + delta) as usize,
            (source.end as i128 + delta) as usize,
        ))
    };
    reprojection_edits_matching_sources(before, after, rebase)
}

fn reprojection_edits_matching_sources(
    before: &FormattedDocument,
    after: &FormattedDocument,
    rebase: impl Fn(Range<usize>) -> Option<(usize, usize)>,
) -> Vec<TextEdit> {
    let mut edits = Vec::new();
    let mut old_start = 0;
    let mut new_start = 0;
    let mut retain = |offset: usize, item: &str, new_offset: usize, new_item: &str| {
        if new_offset < new_start || item != new_item {
            return;
        }
        if old_start != offset || new_start != new_offset {
            edits.push(TextEdit::new(
                old_start..offset,
                &after.text()[new_start..new_offset],
            ));
        }
        old_start = offset + item.len();
        new_start = new_offset + item.len();
    };
    if before.has_monotonic_grapheme_provenance() && after.has_monotonic_grapheme_provenance() {
        // Both adapters retain source order: merge the two frontiers directly.
        // Reordered or genuinely relational projections use exact-key lookup.
        let mut target = after
            .source_grapheme_ranges()
            .filter_map(|(at, item, source)| {
                source.map(|source| ((source.start, source.end), at, item))
            })
            .peekable();
        for (at, item, source) in before.source_grapheme_ranges() {
            let Some(key) = source.and_then(&rebase) else {
                continue;
            };
            while target.peek().is_some_and(|next| next.0 < key) {
                target.next();
            }
            if target.peek().is_some_and(|next| next.0 == key) {
                let (_, new_at, new_item) = target.next().unwrap();
                retain(at, item, new_at, new_item);
            }
        }
    } else {
        let mut new_items = std::collections::HashMap::new();
        for (offset, item, source) in after.source_grapheme_ranges() {
            if let Some(source) = source {
                new_items.insert((source.start, source.end), (offset, item));
            }
        }
        for (offset, item, source) in before.source_grapheme_ranges() {
            let Some(key) = source.and_then(&rebase) else {
                continue;
            };
            if let Some(&(new_offset, new_item)) = new_items.get(&key) {
                retain(offset, item, new_offset, new_item);
            }
        }
    }
    if old_start != before.text().len() || new_start != after.text().len() {
        edits.push(TextEdit::new(
            old_start..before.text().len(),
            &after.text()[new_start..],
        ));
    }
    edits
}

fn byte_difference(before: &[u8], after: &[u8]) -> Vec<SourcePatch> {
    if before == after {
        return Vec::new();
    }
    let prefix = before
        .iter()
        .zip(after)
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = before[prefix..]
        .iter()
        .rev()
        .zip(after[prefix..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    vec![SourcePatch::primary(
        prefix..before.len() - suffix,
        after[prefix..after.len() - suffix].to_vec(),
    )]
}

#[derive(Clone, Copy, Debug)]
struct GraphemeMapCut {
    old: usize,
    new: usize,
}

#[derive(Clone, Copy, Debug)]
struct GraphemeMapGap {
    first_stable: Option<GraphemeMapCut>,
    last_stable: Option<GraphemeMapCut>,
}

/// Snapshot-backed grapheme closure for formatted edits. The supplied
/// snapshots define logical item boundaries, including forced boundaries
/// around semantic hard breaks, without materializing either complete text.
/// The exact bounded formatted change of a prepared transaction, when its
/// projection was rebuilt only for a region; `None` when anything outside
/// the hull may also have changed.
pub(super) fn local_layout_change(summary: &ModelChangeSummary, layout_invalidation: Option<&Range<usize>>,
    old_line_count: usize, new_line_count: usize) -> Option<super::LocalFormattedChange> {
    let splices = summary.formatted_splices();
    layout_invalidation
        .cloned()
        .map(|range| super::LocalFormattedChange {
            new: range.clone(),
            old: range,
            old_line_count,
            new_line_count,
        })
        .or_else(|| {
            (summary.projection_work().scope() == ProjectionWorkScope::RegionalHardLines
                && !splices.is_empty())
            .then(|| {
                let old = splices
                    .iter()
                    .map(|s| s.old_range().start)
                    .min()
                    .unwrap_or(0)
                    ..splices.iter().map(|s| s.old_range().end).max().unwrap_or(0);
                let delta = splices.iter().fold(0i128, |sum, s| {
                    sum + s.inserted_len() as i128 - s.old_range().len() as i128
                });
                let new_end = usize::try_from(old.end as i128 + delta).ok()?;
                Some(super::LocalFormattedChange {
                    new: old.start..new_end,
                    old,
                    old_line_count,
                    new_line_count,
                })
            })
            .flatten()
        })
}

pub(super) fn grapheme_closed_snapshot_map_splices<B, A>(
    before: &B,
    after: &A,
    edits: &[TextEdit],
) -> Result<Vec<Splice>, PositionError>
where
    B: LogicalGraphemeSnapshot,
    A: LogicalGraphemeSnapshot,
{
    let mut target_ranges = Vec::with_capacity(edits.len());
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;
    for edit in edits {
        let unchanged = edit
            .range
            .start
            .checked_sub(old_cursor)
            .ok_or(PositionError::ArithmeticOverflow)?;
        new_cursor = new_cursor
            .checked_add(unchanged)
            .ok_or(PositionError::ArithmeticOverflow)?;
        let target_start = new_cursor;
        new_cursor = new_cursor
            .checked_add(edit.replacement.len())
            .ok_or(PositionError::ArithmeticOverflow)?;
        target_ranges.push(target_start..new_cursor);
        old_cursor = edit.range.end;
    }
    let trailing = before
        .text_len()
        .checked_sub(old_cursor)
        .ok_or(PositionError::ArithmeticOverflow)?;
    let computed_after_len = new_cursor
        .checked_add(trailing)
        .ok_or(PositionError::ArithmeticOverflow)?;
    if computed_after_len != after.text_len() {
        return Err(PositionError::TargetLengthMismatch {
            computed: computed_after_len,
            actual: after.text_len(),
        });
    }
    // A source-only change can leave every projected grapheme intact. Its
    // empty edit list is the identity map, including for an empty document.
    if edits.is_empty() {
        return Ok(Vec::new());
    }

    let mut gaps = Vec::with_capacity(edits.len() + 1);
    gaps.push(stable_snapshot_gap_cuts(
        0..edits[0].range.start,
        0..target_ranges[0].start,
        before,
        after,
    )?);
    for index in 0..edits.len().saturating_sub(1) {
        gaps.push(stable_snapshot_gap_cuts(
            edits[index].range.end..edits[index + 1].range.start,
            target_ranges[index].end..target_ranges[index + 1].start,
            before,
            after,
        )?);
    }
    let last = edits.len() - 1;
    gaps.push(stable_snapshot_gap_cuts(
        edits[last].range.end..before.text_len(),
        target_ranges[last].end..after.text_len(),
        before,
        after,
    )?);

    let mut left = gaps[0]
        .last_stable
        .expect("the document-start boundary is stable");
    let mut splices = Vec::with_capacity(edits.len());
    for gap in gaps.iter().take(edits.len()).skip(1) {
        let Some(right) = gap.first_stable else {
            continue;
        };
        splices.push(Splice::new(
            left.old..right.old,
            right
                .new
                .checked_sub(left.new)
                .ok_or(PositionError::ArithmeticOverflow)?,
        )?);
        left = gap
            .last_stable
            .expect("a gap with a first stable cut also has a last one");
    }
    let right = gaps
        .last()
        .and_then(|gap| gap.first_stable)
        .expect("the document-end boundary is stable");
    splices.push(Splice::new(
        left.old..right.old,
        right
            .new
            .checked_sub(left.new)
            .ok_or(PositionError::ArithmeticOverflow)?,
    )?);
    Ok(splices)
}

fn stable_snapshot_gap_cuts<B, A>(
    old: Range<usize>,
    new: Range<usize>,
    old_text: &B,
    new_text: &A,
) -> Result<GraphemeMapGap, PositionError>
where
    B: LogicalGraphemeSnapshot,
    A: LogicalGraphemeSnapshot,
{
    debug_assert_eq!(old.end - old.start, new.end - new.start);
    let cut_at = |old_offset| -> Result<Option<GraphemeMapCut>, PositionError> {
        let new_offset = new
            .start
            .checked_add(old_offset - old.start)
            .ok_or(PositionError::ArithmeticOverflow)?;
        Ok(new_text
            .is_logical_grapheme_boundary(new_offset)
            .map_err(|_| PositionError::InvalidUnicodeBoundary { offset: new_offset })?
            .then_some(GraphemeMapCut {
                old: old_offset,
                new: new_offset,
            }))
    };

    let mut old_offset = old.start;
    let first_stable = loop {
        if let Some(cut) = cut_at(old_offset)? {
            break Some(cut);
        }
        if old_offset == old.end {
            break None;
        }
        let Some(next) = old_text
            .next_logical_grapheme_boundary(old_offset)
            .map_err(|_| PositionError::InvalidUnicodeBoundary { offset: old_offset })?
        else {
            break None;
        };
        if next > old.end {
            break None;
        }
        old_offset = next;
    };

    let mut old_offset = old.end;
    let last_stable = loop {
        if let Some(cut) = cut_at(old_offset)? {
            break Some(cut);
        }
        if old_offset == old.start {
            break None;
        }
        let Some(previous) = old_text
            .previous_logical_grapheme_boundary(old_offset)
            .map_err(|_| PositionError::InvalidUnicodeBoundary { offset: old_offset })?
        else {
            break None;
        };
        if previous < old.start {
            break None;
        }
        old_offset = previous;
    };
    Ok(GraphemeMapGap {
        first_stable,
        last_stable,
    })
}

fn compat_document_error(error: ModelTransactionError) -> DocumentError {
    match error {
        ModelTransactionError::Document(error) => error,
        ModelTransactionError::WrongDocument { .. } => DocumentError::WrongDocument,
        ModelTransactionError::StaleRevision { expected, actual } => {
            // The model-transaction error names the requested/prepared revision
            // as `expected` and the live document as `actual`. The older
            // compatibility error uses those field names in the opposite
            // sense: `expected` is the live revision and `actual` is the stale
            // snapshot carried by the caller.
            DocumentError::WrongSnapshot {
                expected: actual,
                actual: expected,
            }
        }
        ModelTransactionError::Position(_)
        | ModelTransactionError::History(_)
        | ModelTransactionError::Style(_)
        | ModelTransactionError::StaleDocumentState
        | ModelTransactionError::RevisionExhausted => DocumentError::VerificationFailed,
    }
}

#[cfg(test)]
mod scratch_history_tests {
    use super::*;

    #[test]
    fn scratch_planning_shares_live_trees_without_reaccounting_the_document() {
        let source = "plain **bold** tail\n\n".repeat(1_000);
        let document = Document::from_bytes(
            source.as_bytes().to_vec(),
            super::super::Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        let original_history = document.history_status();
        let (mut scratch, work) =
            super::super::measure_document_work(|| document.scratch_document());
        assert_eq!(work.source_full_materialized_bytes, 0, "{work:?}");
        assert_eq!(work.source_decoded_bytes, 0, "{work:?}");
        assert_eq!(scratch.history_status().retained_memory_bytes, 0);
        for _ in 0..8 {
            scratch.insert(1, "X").unwrap();
            assert_eq!(scratch.history_status().node_count, 1);
        }
        assert_eq!(
            scratch.projection().text_tree().slice(0..13).unwrap(),
            "pXXXXXXXXlain"
        );
        assert_eq!(document.source_bytes(), source.as_bytes());
        assert_eq!(document.history_status(), original_history);
    }
}

#[cfg(test)]
mod prepared_group_reuse_tests {
    use super::*;

    fn request(document: &Document) -> ModelRequest {
        ModelRequest::SetViewFormat {
            document: document.id(),
            revision: document.revision(),
            target: Format::Markdown,
        }
    }

    #[test]
    fn closed_group_reuse_is_explicit_and_other_preconditions_remain_strict() {
        let mut document = Document::from_bytes(b"__word__".to_vec(), super::super::Encoding::Utf8, Format::Code).unwrap();
        document.begin_edit_group();
        document.insert(0, "X").unwrap();
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.end_edit_group();
        assert!(matches!(
            document.commit_model_transaction(prepared),
            Err(ModelTransactionError::StaleDocumentState)
        ));
        assert_eq!(document.text(), "X__word__");

        document.begin_edit_group();
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.end_edit_group();
        let prepared = document
            .rebind_prepared_after_group_close(prepared)
            .unwrap();
        document.commit_model_transaction(prepared).unwrap();
        // Intraword underscores are literal in GFM.
        assert_eq!(document.text(), "X__word__");

        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.insert(0, "new").unwrap();
        assert!(matches!(
            document.rebind_prepared_after_group_close(prepared),
            Err(ModelTransactionError::StaleRevision { .. })
        ));
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        document.begin_edit_group();
        document.end_edit_group();
        assert!(matches!(
            document.rebind_prepared_after_group_close(prepared),
            Err(ModelTransactionError::StaleDocumentState)
        ));
        document.begin_edit_group();
        let prepared = document.prepare_model_request(request(&document)).unwrap();
        assert!(matches!(
            document.rebind_prepared_after_group_close(prepared),
            Err(ModelTransactionError::StaleDocumentState)
        ));
    }
}

#[cfg(test)]
mod prepared_cursor_tests {
    use super::*;

    #[test]
    fn prepared_cursor_checks_graphemes_and_snapshot_identity() {
        let mut document = Document::new("e");
        let prepared = document
            .prepare_model_request(ModelRequest::ApplyTextEdits {
                document: document.id(),
                revision: document.revision(),
                edits: vec![TextEdit::new(1..1, "\u{301}")],
            })
            .unwrap();
        assert_eq!(
            document.prepared_text_point(&prepared, 1),
            Err(DocumentError::NotGraphemeBoundary(1))
        );
        document.prepared_text_point(&prepared, 3).unwrap();
        document.insert(0, "x").unwrap();
        assert!(matches!(
            document.prepared_text_point(&prepared, 0),
            Err(DocumentError::WrongSnapshot { .. })
        ));
        assert_eq!(
            Document::new("e").prepared_text_point(&prepared, 0),
            Err(DocumentError::WrongDocument)
        );
    }
}

fn formatted_text_difference(before: &str, after: &str) -> Vec<TextEdit> {
    if before == after {
        Vec::new()
    } else {
        vec![TextEdit::new(0..before.len(), after)]
    }
}
