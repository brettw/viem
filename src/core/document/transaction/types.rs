use super::*;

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
    AssignBlockStyle { range: TextRange, style: StyleId },
    AssignCharacterStyle { range: TextRange, style: StyleId },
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
    pub(super) document: DocumentId,
    pub(super) revision: Revision,
    pub(super) intent: StyleModelIntent,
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
    SetInlineProperty {
        document: DocumentId,
        revision: Revision,
        range: Range<usize>,
        property: StyleProperty,
        enabled: bool,
    },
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
        style: Option<super::super::ListStyle>,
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
        kind: Option<super::super::AlertKind>,
    },
    ToggleCheckbox {
        document: DocumentId,
        revision: Revision,
        at: usize,
        block_id: u64,
    },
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
        namespace: super::super::StyleNamespace,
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
        target: super::super::Encoding,
    },
    /// Explicitly change BOM presence without changing visible content.
    SetBomPolicy {
        document: DocumentId,
        revision: Revision,
        policy: super::super::BomPolicy,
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
            Self::SetStrikethrough { document, .. } | Self::SetInlineProperty { document, .. } => {
                *document
            }
            Self::ReplacePhysicalSource { document, .. }
            | Self::ApplyPhysicalSourcePatches { document, .. }
            | Self::MovePhysicalSource { document, .. }
            | Self::ReorderPhysicalSource { document, .. }
            | Self::DeleteAddressedLines { document, .. }
            | Self::TransformPhysicalSource { document, .. }
            | Self::InsertAtSource { document, .. } => *document,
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
            Self::SetStrikethrough { revision, .. } | Self::SetInlineProperty { revision, .. } => {
                *revision
            }
            Self::ReplacePhysicalSource { revision, .. }
            | Self::ApplyPhysicalSourcePatches { revision, .. }
            | Self::MovePhysicalSource { revision, .. }
            | Self::ReorderPhysicalSource { revision, .. }
            | Self::DeleteAddressedLines { revision, .. }
            | Self::TransformPhysicalSource { revision, .. }
            | Self::InsertAtSource { revision, .. } => *revision,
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
    pub(super) before_revision: StyleSheetRevision,
    pub(super) after_revision: StyleSheetRevision,
    pub(super) changed_properties: BTreeSet<StyleProperty>,
    pub(super) invalidation_effects: BTreeSet<StyleInvalidationEffect>,
    pub(super) affected_block_styles: Vec<StyleId>,
    pub(super) affected_character_styles: Vec<StyleId>,
    pub(super) affected_ranges: Vec<Range<usize>>,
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
    pub(super) scope: ProjectionWorkScope,
    pub(super) source_decode_passes: usize,
    decoded_source_bytes: usize,
    projected_formatted_bytes: usize,
    projected_hard_lines: usize,
    pub(super) source_hard_line_records_rebuilt: usize,
    pub(super) formatted_text_nodes_visited: usize,
    pub(super) formatted_text_nodes_copied: usize,
    pub(super) formatted_text_leaves_copied: usize,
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
    pub(super) const fn none() -> Self {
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

    pub(super) fn regional(
        decoded_source_bytes: usize,
        projected_formatted_bytes: usize,
        projected_hard_lines: usize,
        text: FormattedTextSpliceStats,
        ranges: super::super::projection::ProjectionSpliceStatistics,
        source_lines: SourceHardLineSpliceStats,
    ) -> Self {
        super::super::work_statistics::record(|stats| {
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

    pub(super) fn full(candidate: &DocumentState) -> Self {
        super::super::work_statistics::record(|stats| {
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

    pub(super) fn accumulate(&mut self, other: Self) {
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
    pub(super) part: SourcePartId,
    pub(super) range: Range<usize>,
    pub(super) replacement: Vec<u8>,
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
    pub(super) kind: ModelChangeKind,
    pub(super) source_patches: Vec<SourcePatch>,
    pub(super) formatted_splices: Vec<Splice>,
    pub(super) projection_work: ProjectionWorkStatistics,
    pub(super) style_change: Option<StyleChangeSummary>,
    pub(super) conversion_warnings: Vec<super::super::ConversionWarning>,
}

impl ModelChangeSummary {
    pub fn conversion_warnings(&self) -> &[super::super::ConversionWarning] {
        &self.conversion_warnings
    }

    pub fn kind(&self) -> ModelChangeKind {
        self.kind
    }

    /// Where an authored replacement for `source` actually begins. An
    /// insertion that absorbed hidden blank-line whitespace begins at that
    /// line instead.
    pub(crate) fn authored_source_start(&self, source: &Range<usize>, replacement: &[u8]) -> usize {
        self.source_patches
            .iter()
            .find(|patch| {
                source.is_empty()
                    && patch.replacement == replacement
                    && patch.range.start <= source.start
                    && source.start <= patch.range.end
            })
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

/// Opaque, verified candidate returned by [`Document::prepare_model_request`].
///
/// A prepared transaction is intentionally not cloneable. Consuming it at
/// commit prevents accidental double publication.
pub struct PreparedModelTransaction {
    pub(super) document: DocumentId,
    pub(super) before_revision: Revision,
    pub(in crate::document) after_revision: Revision,
    pub(super) expected_next_revision: u64,
    pub(super) expected_next_projected_block_id: u64,
    pub(in crate::document) next_projected_block_id_after: u64,
    pub(super) expected_history: HistoryLocation,
    pub(super) expected_edit_group_depth: usize,
    pub(super) expected_edit_group_generation: u64,
    /// Explicit destination of the invoking caret when an edit creates
    /// several possible owners at the original visible boundary.
    pub(crate) insertion_caret: Option<usize>,
    pub(in crate::document) summary: ModelChangeSummary,
    pub(in crate::document) text_position_map: PositionMap,
    /// Exact presentation dependency of a verified source-only mutation whose
    /// visible text and paragraph topology are unchanged.
    pub(in crate::document) layout_invalidation: Option<Range<usize>>,
    /// Exact old/new projection windows; outside these windows the regional
    /// splice retains the original semantic records with rebased coordinates.
    /// Absent for complete reparses and candidates without that proof.
    pub(super) reprojected_region: Option<(Range<usize>, Range<usize>)>,
    pub(super) planned_history_navigation: Option<HistoryNavigation>,
    pub(in crate::document) publication: PreparedPublication,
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
    pub(super) before_revision: Revision,
    pub(super) after_revision: Revision,
    pub(super) summary: ModelChangeSummary,
    pub(super) text_position_map: PositionMap,
    pub(super) history_navigation: Option<HistoryNavigation>,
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
