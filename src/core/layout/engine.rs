use super::block_box;
use super::direction::paragraph_is_right_to_left;
use super::elided::ElidedLines;
use super::height_index::{
    HardLineHeightHit, HeightMeasurement, ViewHeightIndex, ViewHeightIndexError,
    ViewHeightIndexStatistics,
};
use super::jobs::LayoutJobId;
use super::line_breaks::WrapBreakState;
use super::measurement::*;
use super::search_overlay::normalize_search_paint;
use super::style::{
    DocumentLayoutStyles, DocumentStyleError, PaintStyleRun, ParagraphLayoutStyle,
    ResolvedTextPaint,
};
use super::whitespace::{
    ListCharsError, WhitespaceConfiguration, WhitespaceMarker, WhitespacePresentationOptions,
};
use crate::document::{
    Color, Document, DocumentId, LineSpacing, ParagraphAlignment, Revision, StyleSheetRevision,
    TextRange, WritingDirection,
};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

pub(super) mod tables;
mod unwrapped;
pub use tables::{TableCellGeometry, TableGeometry};
use unwrapped::{HorizontalMaterialization, UnwrappedSummaryCache};
pub(crate) mod indent_alignment;
mod whitespace_geometry;
use whitespace_geometry::attach_whitespace_units;

#[cfg(test)]
mod code_wrap_tests;

#[cfg(test)]
mod adjacent_regions_tests;

#[cfg(test)]
mod geometry_validation_tests;

#[cfg(test)]
mod scroll_extent_tests;

pub(super) const MAX_SHAPE_FRAGMENT_BYTES: usize = 4096;
pub(super) const SHAPING_CONTEXT_BYTES: usize = 32;
const DEFAULT_CACHE_ENTRIES: usize = 2048;
const DEFAULT_SHAPE_CACHE_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_DECORATION_SHAPE_CACHE_BYTES: usize = 1024 * 1024;
const DEFAULT_ESTIMATED_HARD_LINE_HEIGHT: f64 = 16.0;
const DEFAULT_REGIONAL_CACHE_HARD_LINES: usize = 2048;
const DEFAULT_REGIONAL_CACHE_VISUAL_ROWS: usize = 8192;
const DEFAULT_REGIONAL_CACHE_ESTIMATED_BYTES: usize = 32 * 1024 * 1024;
/// Guard for a cache retaining every line of a small document. Ordinary
/// documents within the retention threshold use a small fraction of it.
const RETAINED_REGIONAL_CACHE_ESTIMATED_BYTES: usize = 256 * 1024 * 1024;
/// Geometry changes recorded for validating in-flight speculative results.
const MAX_GEOMETRY_CHANGES: usize = 64;
pub(super) const MAX_CANCELLABLE_SHAPE_BATCH_FRAGMENTS: usize = 32;
pub(super) const CANCELLATION_CLUSTER_BATCH: usize = 256;
const CANCELLATION_TEXT_SCAN_BYTES: usize = 64 * 1024;

/// Resume state for a wrapped hard line whose exact rows are materialized in
/// bounded text slices. Checkpoints are emitted only at visual-row boundaries,
/// so the pending row advance is zero; the cumulative advance and most recent
/// candidate break make the consumed prefix explicit for diagnostics and
/// future cache admission.
#[derive(Clone, Debug, PartialEq)]
pub struct LongLineLayoutCheckpoint {
    pub(super) wrap_break_state: WrapBreakState,
    /// Original hard-line indentation plus the extra continuation margin.
    pub(super) code_wrap_indent: f32,
    pub(super) whitespace_leading: bool,
    pub(super) document_id: DocumentId,
    pub(super) document_revision: Revision,
    pub(super) configuration_generation: ViewConfigurationGeneration,
    pub(super) geometry_generation: u64,
    pub(super) measurement_environment_id: MeasurementEnvironmentId,
    pub(super) metrics_generation: MetricsGeneration,
    pub(super) hard_line_index: usize,
    pub(super) hard_line_range: Range<usize>,
    pub(super) next_text_offset: usize,
    pub(super) completed_visual_rows: usize,
    pub(super) completed_height: f32,
    pub(super) cumulative_advance: f64,
    pub(super) last_candidate_break: Option<usize>,
    pub(super) continuation_width: f32,
    pub(super) right_to_left: bool,
}

impl LongLineLayoutCheckpoint {
    /// Reuse a continuation across paint changes or changes confined to
    /// other lines. Its captured geometry must belong to this view's history.
    pub(super) fn refresh_configuration(&mut self, view: &ViewLayout) -> bool {
        let line = self.hard_line_index;
        if !view.geometry_unchanged_since(self.geometry_generation, &(line..line + 1)) {
            return false;
        }
        self.geometry_generation = view.geometry_generation();
        self.configuration_generation = view.configuration_generation();
        true
    }

    /// Retarget a disposable composition checkpoint whose consumed prefix is
    /// byte-identical to the source view. Never install it in the base cache.
    pub(crate) fn for_unchanged_prefix(
        &self,
        full_range: Range<usize>,
        unchanged_end: usize,
    ) -> Option<Self> {
        if (self.whitespace_leading && self.code_wrap_indent > 0.0)
            || full_range.start != self.hard_line_range.start
            || self.next_text_offset > unchanged_end
            || self.next_text_offset > full_range.end
        {
            return None;
        }
        let mut next = self.clone();
        next.hard_line_range = full_range;
        Some(next)
    }
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub fn document_revision(&self) -> Revision {
        self.document_revision
    }

    pub fn configuration_generation(&self) -> ViewConfigurationGeneration {
        self.configuration_generation
    }
    pub fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
        self.measurement_environment_id
    }

    pub fn metrics_generation(&self) -> MetricsGeneration {
        self.metrics_generation
    }

    pub fn hard_line_index(&self) -> usize {
        self.hard_line_index
    }

    pub fn hard_line_range(&self) -> Range<usize> {
        self.hard_line_range.clone()
    }

    pub fn next_text_offset(&self) -> usize {
        self.next_text_offset
    }

    pub fn completed_visual_rows(&self) -> usize {
        self.completed_visual_rows
    }

    pub fn completed_height(&self) -> f32 {
        self.completed_height
    }

    pub fn cumulative_advance(&self) -> f64 {
        self.cumulative_advance
    }

    pub fn last_candidate_break(&self) -> Option<usize> {
        self.last_candidate_break
    }

    pub fn continuation_width(&self) -> f32 {
        self.continuation_width
    }

    pub fn right_to_left(&self) -> bool {
        self.right_to_left
    }
}

/// Deterministic structural work accounting for one regional computation.
/// These counters let tests enforce bounded units without timing assertions.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LayoutWorkStatistics {
    table_measured_cells: usize,
    table_measured_text_bytes: usize,
    segmented_text_bytes: usize,
    shaping_fragment_count: usize,
    /// Shaping fragments of enormous unwrapped lines reused across an edit.
    pub(super) reused_shaping_fragment_count: usize,
    maximum_shaping_fragment_bytes: usize,
    wrapped_cluster_count: usize,
    maximum_wrap_checkpoint_clusters: usize,
    positioned_cluster_count: usize,
    maximum_position_checkpoint_clusters: usize,
}

impl LayoutWorkStatistics {
    pub fn table_measured_cells(self) -> usize {
        self.table_measured_cells
    }
    pub fn table_measured_text_bytes(self) -> usize {
        self.table_measured_text_bytes
    }
    pub fn segmented_text_bytes(self) -> usize {
        self.segmented_text_bytes
    }

    pub fn reused_shaping_fragment_count(self) -> usize {
        self.reused_shaping_fragment_count
    }

    pub fn shaping_fragment_count(self) -> usize {
        self.shaping_fragment_count
    }

    pub fn maximum_shaping_fragment_bytes(self) -> usize {
        self.maximum_shaping_fragment_bytes
    }

    pub fn wrapped_cluster_count(self) -> usize {
        self.wrapped_cluster_count
    }

    pub fn maximum_wrap_checkpoint_clusters(self) -> usize {
        self.maximum_wrap_checkpoint_clusters
    }

    pub fn positioned_cluster_count(self) -> usize {
        self.positioned_cluster_count
    }

    pub fn maximum_position_checkpoint_clusters(self) -> usize {
        self.maximum_position_checkpoint_clusters
    }

    /// The work of two independently computed parts of one result.
    pub(crate) fn merged(self, other: Self) -> Self {
        Self {
            table_measured_cells: self.table_measured_cells + other.table_measured_cells,
            table_measured_text_bytes: self.table_measured_text_bytes
                + other.table_measured_text_bytes,
            segmented_text_bytes: self.segmented_text_bytes + other.segmented_text_bytes,
            shaping_fragment_count: self.shaping_fragment_count + other.shaping_fragment_count,
            reused_shaping_fragment_count: self.reused_shaping_fragment_count
                + other.reused_shaping_fragment_count,
            maximum_shaping_fragment_bytes: self
                .maximum_shaping_fragment_bytes
                .max(other.maximum_shaping_fragment_bytes),
            wrapped_cluster_count: self.wrapped_cluster_count + other.wrapped_cluster_count,
            maximum_wrap_checkpoint_clusters: self
                .maximum_wrap_checkpoint_clusters
                .max(other.maximum_wrap_checkpoint_clusters),
            positioned_cluster_count: self.positioned_cluster_count
                + other.positioned_cluster_count,
            maximum_position_checkpoint_clusters: self
                .maximum_position_checkpoint_clusters
                .max(other.maximum_position_checkpoint_clusters),
        }
    }
}

/// A cheap cooperative cancellation query used by interruptible snapshot
/// layout. Implementations must not block; background jobs normally use one
/// atomic load per checkpoint.
pub trait LayoutCancellationProbe {
    fn is_cancelled(&self) -> bool;
}

/// Failure from interruptible layout keeps cancellation distinct from an
/// invalid document, style, or measurement result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayoutComputationError {
    Cancelled,
    Layout(LayoutError),
}

impl From<LayoutError> for LayoutComputationError {
    fn from(value: LayoutError) -> Self {
        Self::Layout(value)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct LayoutRevision(pub u64);

#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ViewConfigurationGeneration(pub u64);

// Points and worker results can cross engine and view boundaries. A counter
// local to either one would let unrelated geometry acquire the same stamp.
fn allocate_identity(counter: &AtomicU64) -> Option<u64> {
    counter
        .fetch_update(AtomicOrdering::Relaxed, AtomicOrdering::Relaxed, |last| {
            last.checked_add(1)
        })
        .ok()
        .map(|last| last + 1)
}

impl LayoutRevision {
    fn allocate() -> Result<Self, LayoutError> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        allocate_identity(&LAST)
            .map(Self)
            .ok_or(LayoutError::RevisionExhausted)
    }
}

impl ViewConfigurationGeneration {
    fn fresh() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self(allocate_identity(&LAST).expect("view configuration identities exhausted"))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EdgeInsets {
    pub top: f32,
    pub left: f32,
    pub bottom: f32,
    pub right: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Materialized geometry represented by one immutable layout snapshot.
/// Partial snapshots retain document-global hard-line, text, and vertical
/// coordinates. Their vertical origin may be based on estimated preceding
/// heights, as reported by `prefix_is_exact`; geometry within the represented
/// hard-line bands is exact for the snapshot's dependencies.
#[derive(Clone, Debug, PartialEq)]
pub enum LayoutCoverage {
    FullDocument {
        hard_line_count: usize,
    },
    PartialHardLines {
        hard_lines: Range<usize>,
        document_hard_line_count: usize,
        text_ranges: Vec<Range<usize>>,
        vertical_range: Range<f32>,
        prefix_is_exact: bool,
    },
}

impl LayoutCoverage {
    pub fn is_full_document(&self) -> bool {
        matches!(self, Self::FullDocument { .. })
    }

    pub fn hard_lines(&self) -> Range<usize> {
        match self {
            Self::FullDocument { hard_line_count } => 0..*hard_line_count,
            Self::PartialHardLines { hard_lines, .. } => hard_lines.clone(),
        }
    }

    pub fn document_hard_line_count(&self) -> usize {
        match self {
            Self::FullDocument { hard_line_count } => *hard_line_count,
            Self::PartialHardLines {
                document_hard_line_count,
                ..
            } => *document_hard_line_count,
        }
    }

    pub fn vertical_range(&self) -> Option<Range<f32>> {
        match self {
            Self::FullDocument { .. } => None,
            Self::PartialHardLines { vertical_range, .. } => Some(vertical_range.clone()),
        }
    }

    pub fn prefix_is_exact(&self) -> bool {
        match self {
            Self::FullDocument { .. } => true,
            Self::PartialHardLines {
                prefix_is_exact, ..
            } => *prefix_is_exact,
        }
    }

    pub fn contains_text_offset(&self, text_offset: usize) -> bool {
        match self {
            Self::FullDocument { .. } => true,
            Self::PartialHardLines { text_ranges, .. } => text_ranges
                .iter()
                .any(|range| range.start <= text_offset && text_offset <= range.end),
        }
    }

    pub fn contains_y(&self, y: f32) -> bool {
        match self {
            Self::FullDocument { .. } => true,
            Self::PartialHardLines { vertical_range, .. } => {
                vertical_range.start <= y && y < vertical_range.end
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaretPoint {
    pub document_id: DocumentId,
    pub document_revision: Revision,
    pub layout_revision: LayoutRevision,
    pub text_offset: usize,
    pub affinity: BoundaryAffinity,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaretGeometry {
    pub point: CaretPoint,
    pub rect: LayoutRect,
    pub row_index: usize,
    /// True when this represents the containing indivisible shaping cluster
    /// rather than an independently addressable visual caret stop.
    pub is_cluster_fallback: bool,
}

/// One drawable portion of a logical formatted-text selection. Rectangles are
/// returned in visual row order and then left-to-right order within each row.
/// A logical range may produce several rectangles on one row when bidi visual
/// ordering places unselected content between selected clusters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectionRectangle {
    pub rect: LayoutRect,
    pub row_index: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PositionedCluster {
    /// A tab's current-font space width in Spaces mode. ParagraphEn tabs use
    /// the snapshot-wide unit. This is geometry metadata, never a caret stop.
    pub whitespace_unit: Option<f32>,
    pub text_range: Range<usize>,
    pub x: f32,
    pub advance: f32,
    /// Absolute typographic bounds in layout coordinates.
    pub typographic_bounds: LayoutRect,
    /// Absolute ink bounds, which may extend outside the row's line advance.
    pub ink_bounds: LayoutRect,
    pub bidi_level: u8,
    pub fallback_font: Arc<str>,
    pub render_run: Option<RenderRunHandle>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecorationKind {
    Checkbox {
        checked: bool,
    },
    Text,
    BlockQuoteBorder,
    ThematicBreak,
    BlockBackground,
    BlockBorder,
    CodeLanguage {
        picker_disabled: bool,
    },
    /// A GitHub alert's vector icon, drawn natively in its square bounds.
    AlertIcon {
        kind: crate::document::AlertKind,
    },
    /// A GitHub alert's title text, drawn natively in the system UI font.
    AlertTitle {
        kind: crate::document::AlertKind,
    },
    /// Diff mode's divider for collapsed unchanged lines: its band, or one of
    /// the thin rules along its top and bottom.
    CollapsedContext {
        rule: bool,
    },
}

/// Drawable block furniture. It has no formatted text range or caret stops.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum DecorationOwner {
    Container(crate::document::ContainerIdentity),
    Paragraph(u64),
    Table(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PositionedDecoration {
    pub kind: DecorationKind,
    pub owner: Option<DecorationOwner>,
    pub text: String,
    pub x: f32,
    pub advance: f32,
    pub typographic_bounds: LayoutRect,
    pub ink_bounds: LayoutRect,
    pub render_run: Option<RenderRunHandle>,
    pub paint: ResolvedTextPaint,
    pub font_size: f32,
    /// A text decoration's baseline: its row's, except for an alert title,
    /// which sits in the band above its row. Zero for non-text furniture.
    pub baseline: f32,
}

/// A caret stop within one layout. Its document and layout identity belong
/// to the snapshot holding it ([`LayoutSnapshot::caret_point`]), so an
/// unchanged line's geometry is shared across revisions without restamping.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaretStop {
    pub text_offset: usize,
    pub affinity: BoundaryAffinity,
}

impl From<CaretPoint> for CaretStop {
    fn from(point: CaretPoint) -> Self {
        Self {
            text_offset: point.text_offset,
            affinity: point.affinity,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PositionedCaret {
    pub point: CaretStop,
    pub x: f32,
    pub row_index: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VisualRow {
    /// Structural cell box; it adds geometry without logical text or caret stops.
    pub table_cell: Option<TableCellGeometry>,
    pub(crate) table_widths_are_exact: Option<bool>,
    pub paragraph_id: Option<u64>,
    pub hard_line_index: usize,
    /// Zero-based visual fragment within this formatted hard line.
    pub fragment_index: usize,
    pub hard_line_range: Range<usize>,
    pub text_range: Range<usize>,
    pub y: f32,
    pub baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    pub leading: f32,
    /// Vertical distance to the next row. It may be smaller than the ink
    /// bounds for exact line spacing.
    pub line_advance: f32,
    pub width: f32,
    pub paragraph_content_x: f32,
    pub paragraph_content_width: f32,
    pub wrapped_from_previous: bool,
    pub wraps_to_next: bool,
    pub clusters: Vec<PositionedCluster>,
    pub decorations: Vec<PositionedDecoration>,
    pub carets: Vec<PositionedCaret>,
}

impl VisualRow {
    pub fn height(&self) -> f32 {
        self.line_advance
    }

    pub fn natural_height(&self) -> f32 {
        self.ascent + self.descent + self.leading
    }

    /// Vertical bounds that must fit when revealing a row or accounting for
    /// the final row's scroll extent. Exact line spacing controls the next
    /// baseline, but must not clip this row's typography or glyph ink.
    pub(crate) fn reveal_bounds(&self) -> Range<f32> {
        let ink = self.ink_bounds();
        let top = ink.map_or(self.y, |ink| self.y.min(ink.y));
        let bottom = ink.map_or(self.y + self.natural_height(), |ink| {
            (self.y + self.natural_height()).max(ink.y + ink.height)
        });
        top..bottom
    }

    pub fn bounds(&self, left: f32) -> LayoutRect {
        LayoutRect {
            x: left,
            y: self.y,
            width: self.width,
            height: self.height(),
        }
    }

    /// Union of provider-reported glyph ink in absolute layout coordinates.
    /// Empty hard lines have caret/line geometry but no ink bounds.
    pub fn ink_bounds(&self) -> Option<LayoutRect> {
        let mut ink = self
            .clusters
            .iter()
            .map(|cluster| cluster.ink_bounds)
            .chain(
                self.decorations
                    .iter()
                    .filter(|decoration| {
                        !matches!(decoration.kind, DecorationKind::CodeLanguage { .. })
                    })
                    .map(|decoration| decoration.ink_bounds),
            );
        let mut bounds = ink.next()?;
        for cluster in ink {
            let right = bounds.x + bounds.width;
            let bottom = bounds.y + bounds.height;
            let cluster_right = cluster.x + cluster.width;
            let cluster_bottom = cluster.y + cluster.height;
            let x = bounds.x.min(cluster.x);
            let y = bounds.y.min(cluster.y);
            bounds = LayoutRect {
                x,
                y,
                width: right.max(cluster_right) - x,
                height: bottom.max(cluster_bottom) - y,
            };
        }
        Some(bounds)
    }
}

/// Complete document end in the caller's coordinate system. All layout paths
/// retain the final row's advance, natural height and ink before adding the
/// paragraph's trailing space and combined source/application bottom padding.
fn document_end_extent(
    advance_end: f32,
    final_row: Option<&VisualRow>,
    margin_bottom: f32,
    padding_bottom: f32,
) -> f32 {
    let Some(row) = final_row else {
        return advance_end + margin_bottom + padding_bottom;
    };
    let text_bottom = row
        .clusters
        .iter()
        .map(|cluster| cluster.ink_bounds.y + cluster.ink_bounds.height)
        .chain(
            row.decorations
                .iter()
                .filter(|d| d.kind == DecorationKind::Text)
                .map(|d| d.ink_bounds.y + d.ink_bounds.height),
        )
        .fold(row.y + row.natural_height(), f32::max);
    // Box decorations already include border/padding at the owner's end.
    // Count those distances once while retaining any overflowing glyph ink.
    (advance_end.max(text_bottom) + margin_bottom).max(row.reveal_bounds().end) + padding_bottom
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutSnapshot {
    table_cells: Vec<TableCellGeometry>,
    tables: Vec<TableGeometry>,
    table_navigation: tables::TableNavigationIndex,
    /// Unstyled default Paragraph whitespace unit in scaled layout points.
    pub whitespace_unit: f32,
    /// Default paragraph row advance in scaled layout points. This is stable
    /// across visible headings, images and table cells. Zero exact spacing
    /// uses the natural font height here, preserving a usable navigation unit.
    pub default_row_advance: f32,
    pub(super) default_font_metrics: Option<DefaultFontMetrics>,
    // Only installed hard lines are represented. These relative flow distances
    // exclude paragraph/canvas spacing from partial text-band estimates.
    hard_line_text_insets: BTreeMap<usize, HardLineTextInsets>,
    pub revision: LayoutRevision,
    pub document_id: DocumentId,
    pub document_revision: Revision,
    pub configuration_generation: ViewConfigurationGeneration,
    pub measurement_environment_id: MeasurementEnvironmentId,
    pub metrics_generation: MetricsGeneration,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub usable_width: f32,
    /// Sum of view-owned chrome insets and resolved document canvas padding.
    pub content_insets: EdgeInsets,
    pub document_insets: EdgeInsets,
    pub document_style_revision: Option<StyleSheetRevision>,
    pub canvas_background: Color,
    pub canvas_background_is_default: bool,
    pub default_paint: ResolvedTextPaint,
    pub paint_runs: Vec<PaintStyleRun>,
    pub coverage: LayoutCoverage,
    // A terminal fold can put the last shown row before the source end.
    ends_at_fold: bool,
    /// Published geometry is immutable. Command checkpoints share it instead
    /// of cloning every glyph and caret on each key or layout-demand retry.
    pub rows: Arc<Vec<VisualRow>>,
    /// Horizontal extent of the materialized canvas in document layout
    /// coordinates. This is the exact full-document extent when
    /// `content_width_is_exact` is true and otherwise only a lower bound from
    /// the materialized rows. Presentation scroll is deliberately not baked
    /// into this geometry.
    pub content_width: f32,
    pub content_width_is_exact: bool,
    /// Per-row horizontal extents, computed once with immutable geometry.
    /// Scroll queries only inspect the rows intersecting their viewport.
    row_content_widths: Vec<f32>,
    row_intervals: super::row_intervals::RowIntervalIndex,
    pub total_height: f32,
    pub total_height_is_exact: bool,
    pub diagnostics: Vec<ShapingDiagnostic>,
    pub(super) text_len: usize,
    /// Sorted logical extended-grapheme boundaries covered by this snapshot.
    /// This remains distinct from provider caret stops because an indivisible
    /// shaping cluster may contain several legal logical edit boundaries.
    grapheme_boundaries: Vec<usize>,
    horizontal_materialization: Option<HorizontalMaterialization>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HardLineTextInsets {
    before: f32,
    after: f32,
    after_is_exact: bool,
}

/// Exact layout for one hard line. Row `y` values are relative to the start of
/// this hard-line band; global vertical placement is obtained from the view's
/// height-index prefix. Text ranges and caret offsets remain document-global.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionalHardLineLayout {
    layout_revision: LayoutRevision,
    hard_line_index: usize,
    hard_line_range: Range<usize>,
    text_coverage: Range<usize>,
    rows: Vec<VisualRow>,
    height: f64,
    height_is_exact: bool,
    next_checkpoint: Option<LongLineLayoutCheckpoint>,
    diagnostics: Vec<ShapingDiagnostic>,
    render_run_policy: Option<RenderRunPolicy>,
    /// Style inputs this result was computed from. A cached line survives a
    /// document revision only while its freshly resolved inputs still match.
    inputs: LineLayoutInputs,
    /// Diff mode's collapsed context: this record stands for that many hidden
    /// hard lines from `hard_line_index`, with no rows and no height. Zero for
    /// an ordinary line.
    elided: usize,
}

/// Every non-text, non-configuration input to one hard line's layout,
/// expressed relative to the line so an unchanged line compares equal after
/// preceding text was edited.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LineLayoutInputs {
    aligned_indent_width: Option<u64>,
    style_sheet_revision: StyleSheetRevision,
    document_insets: EdgeInsets,
    default_style: ResolvedTextStyle,
    whitespace_style: ResolvedTextStyle,
    paragraph: ParagraphLayoutStyle,
    paragraph_offset: i128,
    paragraph_len: usize,
    marker_offset: Option<(i128, usize)>,
    is_first_hard_line: bool,
    /// Whether the following line starts another paragraph and that
    /// paragraph's space before; `None` at the document end.
    next: Option<(bool, f32)>,
    runs: Vec<ShapeStyleRun>,
    inline_images: Vec<ShapeInlineImage>,
}

pub(super) fn line_layout_inputs(
    line: &Range<usize>,
    paragraph: &LineParagraphLayout,
    next: Option<&LineParagraphLayout>,
    style_runs: &[ShapeStyleRun],
    document_styles: &DocumentLayoutStyles,
) -> LineLayoutInputs {
    let origin = line.start as i128;
    let mut style = paragraph.style.clone();
    let paragraph_offset = style.text_range.start as i128 - origin;
    let paragraph_len = style.text_range.len();
    let marker_offset = style
        .list_marker_range
        .as_ref()
        .map(|marker| (marker.start as i128 - origin, marker.len()));
    style.text_range = 0..0;
    style.list_marker_range = None;
    let first = style_runs.partition_point(|run| run.text_range.end <= line.start);
    let runs = style_runs[first..]
        .iter()
        .take_while(|run| run.text_range.start < line.end.max(line.start + 1))
        .map(|run| ShapeStyleRun {
            text_range: run.text_range.start.saturating_sub(line.start)
                ..run.text_range.end.saturating_sub(line.start),
            style: run.style.clone(),
        })
        .collect();
    LineLayoutInputs {
        aligned_indent_width: None,
        style_sheet_revision: document_styles.style_sheet_revision,
        document_insets: document_styles.document_insets,
        default_style: document_styles.default_shaping_style.clone(),
        whitespace_style: document_styles.whitespace_shaping_style.clone(),
        paragraph: style,
        paragraph_offset,
        paragraph_len,
        marker_offset,
        is_first_hard_line: paragraph.is_first_hard_line,
        next: next
            .filter(|_| !ends_document(&paragraph.style))
            .map(|next| {
                (
                    starts_new_paragraph(paragraph, next),
                    block_box::between(&paragraph.style, &next.style),
                )
            }),
        runs,
        inline_images: images_for_shaping_span(&document_styles.inline_images, line).1,
    }
}

fn shift_range(range: &Range<usize>, delta: i128) -> Option<Range<usize>> {
    let start = usize::try_from(range.start as i128 + delta).ok()?;
    let end = usize::try_from(range.end as i128 + delta).ok()?;
    Some(start..end)
}

impl RegionalHardLineLayout {
    /// Retained lines outlive the work that built them, and the cache and
    /// snapshot share them. Move each record vector into an exact allocation
    /// once, as a copy would: shrinking in place can keep the larger block.
    pub(super) fn into_retained(mut self) -> Arc<Self> {
        fn exact<T>(values: Vec<T>) -> Vec<T> {
            if values.len() == values.capacity() {
                return values;
            }
            let mut exact = Vec::with_capacity(values.len());
            exact.extend(values);
            exact
        }
        self.rows = exact(std::mem::take(&mut self.rows))
            .into_iter()
            .map(|mut row| {
                row.clusters = exact(row.clusters);
                row.decorations = exact(row.decorations);
                row.carets = exact(row.carets);
                row
            })
            .collect();
        self.diagnostics = exact(std::mem::take(&mut self.diagnostics));
        self.inputs.runs = exact(std::mem::take(&mut self.inputs.runs));
        self.inputs.inline_images = exact(std::mem::take(&mut self.inputs.inline_images));
        Arc::new(self)
    }

    pub fn layout_revision(&self) -> LayoutRevision {
        self.layout_revision
    }

    /// The same geometry after preceding text changed length: every formatted
    /// offset moves by `byte_delta` and the line number by `line_delta`.
    fn shifted(
        &self,
        line_delta: i128,
        byte_delta: i128,
        document_revision: Revision,
    ) -> Option<Self> {
        let hard_line_index = usize::try_from(self.hard_line_index as i128 + line_delta).ok()?;
        let mut rows = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let mut row = row.clone();
            row.hard_line_index = hard_line_index;
            row.hard_line_range = shift_range(&row.hard_line_range, byte_delta)?;
            row.text_range = shift_range(&row.text_range, byte_delta)?;
            let mut owner = row.table_cell.as_mut();
            while let Some(cell) = owner {
                cell.text_range = shift_range(&cell.text_range, byte_delta)?;
                owner = cell.parent.as_mut().map(Arc::make_mut);
            }
            for cluster in &mut row.clusters {
                cluster.text_range = shift_range(&cluster.text_range, byte_delta)?;
            }
            for caret in &mut row.carets {
                caret.point.text_offset =
                    usize::try_from(caret.point.text_offset as i128 + byte_delta).ok()?;
            }
            rows.push(row);
        }
        let next_checkpoint = match &self.next_checkpoint {
            None => None,
            Some(checkpoint) => Some(LongLineLayoutCheckpoint {
                document_revision,
                hard_line_index,
                hard_line_range: shift_range(&checkpoint.hard_line_range, byte_delta)?,
                next_text_offset: usize::try_from(checkpoint.next_text_offset as i128 + byte_delta)
                    .ok()?,
                last_candidate_break: match checkpoint.last_candidate_break {
                    Some(at) => Some(usize::try_from(at as i128 + byte_delta).ok()?),
                    None => None,
                },
                ..checkpoint.clone()
            }),
        };
        let diagnostics = self
            .diagnostics
            .iter()
            .map(|diagnostic| {
                Some(ShapingDiagnostic {
                    text_range: shift_range(&diagnostic.text_range, byte_delta)?,
                    message: diagnostic.message.clone(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            layout_revision: self.layout_revision,
            hard_line_index,
            hard_line_range: shift_range(&self.hard_line_range, byte_delta)?,
            text_coverage: shift_range(&self.text_coverage, byte_delta)?,
            rows,
            height: self.height,
            height_is_exact: self.height_is_exact,
            next_checkpoint,
            diagnostics,
            render_run_policy: self.render_run_policy,
            inputs: self.inputs.clone(),
            elided: self.elided,
        })
    }

    pub fn hard_line_index(&self) -> usize {
        self.hard_line_index
    }

    /// The hard lines this record covers: one, or a hidden run's length.
    pub fn hard_line_span(&self) -> usize {
        self.elided.max(1)
    }

    /// Whether this record stands for hidden collapsed-context lines.
    pub fn is_elided(&self) -> bool {
        self.elided > 0
    }

    pub fn hard_line_range(&self) -> Range<usize> {
        self.hard_line_range.clone()
    }

    /// Exact logical text represented by `rows`. This equals the complete hard
    /// line for ordinary regional results and is a bounded subrange for a
    /// resumable long-line viewport result.
    pub fn text_coverage(&self) -> Range<usize> {
        self.text_coverage.clone()
    }

    pub fn rows(&self) -> &[VisualRow] {
        &self.rows
    }

    pub fn height(&self) -> f64 {
        self.height
    }

    pub fn height_is_exact(&self) -> bool {
        self.height_is_exact
    }

    pub fn next_checkpoint(&self) -> Option<&LongLineLayoutCheckpoint> {
        self.next_checkpoint.as_ref()
    }
}

/// Immutable worker result for a bounded sequence of hard lines.
#[derive(Clone, Debug, PartialEq)]
pub struct RegionalLayoutSnapshot {
    whitespace_unit: f32,
    default_row_advance: f32,
    default_font_metrics: Option<DefaultFontMetrics>,
    revision: LayoutRevision,
    document_id: DocumentId,
    document_revision: Revision,
    configuration_generation: ViewConfigurationGeneration,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
    hard_lines: Range<usize>,
    document_hard_line_count: usize,
    document_text_len: usize,
    viewport_width: f32,
    viewport_height: f32,
    usable_width: f32,
    content_insets: EdgeInsets,
    document_insets: EdgeInsets,
    document_style_revision: Option<StyleSheetRevision>,
    canvas_background: Color,
    canvas_background_is_default: bool,
    default_paint: ResolvedTextPaint,
    paint_runs: Vec<PaintStyleRun>,
    /// Shared with the regional line cache, which retains the same lines.
    lines: Vec<Arc<RegionalHardLineLayout>>,
    diagnostics: Vec<ShapingDiagnostic>,
    grapheme_boundaries: Vec<usize>,
    work_statistics: LayoutWorkStatistics,
    horizontal_materialization: Option<HorizontalMaterialization>,
}

impl RegionalLayoutSnapshot {
    /// A cache-only result computed before a paint-only configuration change
    /// has unchanged geometry; adopt the current configuration identity.
    pub(super) fn rebind_configuration(&mut self, configuration: ViewConfigurationGeneration) {
        self.configuration_generation = configuration;
    }

    pub fn revision(&self) -> LayoutRevision {
        self.revision
    }

    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub fn document_revision(&self) -> Revision {
        self.document_revision
    }

    pub fn configuration_generation(&self) -> ViewConfigurationGeneration {
        self.configuration_generation
    }
    pub fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
        self.measurement_environment_id
    }

    pub fn metrics_generation(&self) -> MetricsGeneration {
        self.metrics_generation
    }

    pub fn hard_lines(&self) -> Range<usize> {
        self.hard_lines.clone()
    }

    pub fn document_hard_line_count(&self) -> usize {
        self.document_hard_line_count
    }

    pub fn document_text_len(&self) -> usize {
        self.document_text_len
    }

    pub fn viewport_width(&self) -> f32 {
        self.viewport_width
    }

    pub fn viewport_height(&self) -> f32 {
        self.viewport_height
    }

    pub fn usable_width(&self) -> f32 {
        self.usable_width
    }

    pub fn content_insets(&self) -> EdgeInsets {
        self.content_insets
    }

    pub fn document_insets(&self) -> EdgeInsets {
        self.document_insets
    }

    pub fn document_style_revision(&self) -> Option<StyleSheetRevision> {
        self.document_style_revision
    }

    pub fn canvas_background(&self) -> Color {
        self.canvas_background
    }

    pub fn default_paint(&self) -> &ResolvedTextPaint {
        &self.default_paint
    }

    pub fn paint_runs(&self) -> &[PaintStyleRun] {
        &self.paint_runs
    }

    pub fn lines(&self) -> &[Arc<RegionalHardLineLayout>] {
        &self.lines
    }

    pub fn diagnostics(&self) -> &[ShapingDiagnostic] {
        &self.diagnostics
    }

    pub fn work_statistics(&self) -> LayoutWorkStatistics {
        self.work_statistics
    }

    pub(crate) fn set_work_statistics(&mut self, statistics: LayoutWorkStatistics) {
        self.work_statistics = statistics;
    }

    /// Hidden collapsed-context lines between independently laid out
    /// neighbours: one zero-height record with no rows, sharing `template`'s
    /// identities so the regions join. Nothing is shaped, captured or cached.
    pub(crate) fn elided_run(template: &Self, lines: Range<usize>, text: Range<usize>) -> Self {
        let inputs = template
            .lines
            .first()
            .expect("a laid out region has lines")
            .inputs
            .clone();
        let record = RegionalHardLineLayout {
            layout_revision: template.revision,
            hard_line_index: lines.start,
            hard_line_range: text.clone(),
            text_coverage: text,
            rows: Vec::new(),
            height: 0.0,
            height_is_exact: true,
            next_checkpoint: None,
            diagnostics: Vec::new(),
            render_run_policy: None,
            inputs,
            elided: lines.len(),
        };
        Self {
            whitespace_unit: template.whitespace_unit,
            default_row_advance: template.default_row_advance,
            default_font_metrics: template.default_font_metrics.clone(),
            revision: template.revision,
            document_id: template.document_id,
            document_revision: template.document_revision,
            configuration_generation: template.configuration_generation,
            measurement_environment_id: template.measurement_environment_id,
            metrics_generation: template.metrics_generation,
            hard_lines: lines,
            document_hard_line_count: template.document_hard_line_count,
            document_text_len: template.document_text_len,
            viewport_width: template.viewport_width,
            viewport_height: template.viewport_height,
            usable_width: template.usable_width,
            content_insets: template.content_insets,
            document_insets: template.document_insets,
            document_style_revision: template.document_style_revision,
            canvas_background: template.canvas_background,
            canvas_background_is_default: template.canvas_background_is_default,
            default_paint: template.default_paint.clone(),
            paint_runs: Vec::new(),
            lines: vec![Arc::new(record)],
            diagnostics: Vec::new(),
            grapheme_boundaries: Vec::new(),
            work_statistics: LayoutWorkStatistics::default(),
            horizontal_materialization: None,
        }
    }

    pub(crate) fn covers_horizontal_viewport(&self, left: f32, width: f32) -> bool {
        self.horizontal_materialization
            .as_ref()
            .is_none_or(|sparse| {
                sparse.rows.iter().all(|(_, _, bands)| {
                    bands
                        .iter()
                        .any(|band| band.start <= left && left + width <= band.end)
                })
            })
    }

    pub fn next_long_line_checkpoint(&self) -> Option<&LongLineLayoutCheckpoint> {
        self.lines.iter().find_map(|line| line.next_checkpoint())
    }

    /// Keep only the terminal viewport while advancing a long hard line in
    /// bounded chunks. A short last chunk borrows visible rows from the prior
    /// tail instead of leaving blank space above the document endpoint.
    pub(crate) fn retain_viewport_tail(&mut self, previous: Option<&Self>) {
        debug_assert_eq!(self.lines.len(), 1);
        let owned = self.lines[0].text_coverage.clone();
        let top = (self.lines[0].height as f32 - self.viewport_height).max(0.0);
        let mut rows = Vec::new();
        let mut paints = Vec::new();
        let mut boundaries = Vec::new();
        let mut diagnostics = Vec::new();
        if let Some(previous) = previous {
            debug_assert_eq!(previous.document_revision, self.document_revision);
            debug_assert_eq!(
                previous.configuration_generation,
                self.configuration_generation
            );
            debug_assert_eq!(
                previous.lines[0].hard_line_range,
                self.lines[0].hard_line_range
            );
            debug_assert_eq!(previous.lines[0].text_coverage.end, owned.start);
            rows.extend(
                previous.lines[0]
                    .rows
                    .iter()
                    .filter(|row| row.y + row.height() > top)
                    .cloned(),
            );
            paints.extend(previous.paint_runs.iter().cloned());
            boundaries.extend(previous.grapheme_boundaries.iter().copied());
            diagnostics.extend(previous.diagnostics.iter().cloned());
        }
        let line = Arc::make_mut(&mut self.lines[0]);
        let last = line.rows.last().cloned();
        rows.extend(line.rows.drain(..).filter(|row| row.y + row.height() > top));
        // Bottom padding can exceed the viewport, but a snapshot still needs
        // an editable terminal row to anchor its document-end geometry.
        if rows.is_empty() {
            rows.extend(last);
        }
        if let Some(first) = rows.first() {
            line.text_coverage.start = first.text_range.start;
        }
        line.rows = rows;
        if let Some(previous_sparse) =
            previous.and_then(|region| region.horizontal_materialization.as_ref())
        {
            if let Some(sparse) = &mut self.horizontal_materialization {
                sparse.rows.extend(previous_sparse.rows.iter().cloned());
            } else {
                self.horizontal_materialization = Some(previous_sparse.clone());
            }
        }
        if let Some(sparse) = &mut self.horizontal_materialization {
            sparse.rows.retain(|(line, fragment, _)| {
                self.lines[0]
                    .rows
                    .iter()
                    .any(|row| row.hard_line_index == *line && row.fragment_index == *fragment)
            });
        }
        paints.extend(self.paint_runs.iter().filter_map(|run| {
            let mut run = run.clone();
            run.text_range.start = run.text_range.start.max(owned.start);
            run.text_range.end = run.text_range.end.min(owned.end);
            (run.text_range.start < run.text_range.end).then_some(run)
        }));
        let retained = self.lines[0].text_coverage.clone();
        self.paint_runs = paints
            .into_iter()
            .filter_map(|mut run| {
                run.text_range.start = run.text_range.start.max(retained.start);
                run.text_range.end = run.text_range.end.min(retained.end);
                (run.text_range.start < run.text_range.end).then_some(run)
            })
            .collect();
        boundaries.extend(self.grapheme_boundaries.iter().copied());
        boundaries.retain(|at| retained.start <= *at && *at <= retained.end);
        boundaries.sort_unstable();
        boundaries.dedup();
        self.grapheme_boundaries = boundaries;
        diagnostics.extend(self.diagnostics.iter().cloned());
        diagnostics.retain(|entry| {
            entry.text_range.start <= retained.end && retained.start <= entry.text_range.end
        });
        self.diagnostics = diagnostics;
    }

    /// Add the already measured short/empty bands following this terminal
    /// paragraph, keeping only the part of this paragraph still visible above
    /// them. Each band retains its own relative y and exact full-band height.
    pub(crate) fn append_following_viewport_tail(&mut self, following: Option<&Self>) {
        let Some(following) = following else {
            return;
        };
        debug_assert_eq!(self.lines.len(), 1);
        debug_assert_eq!(self.hard_lines.end, following.hard_lines.start);
        debug_assert_eq!(self.document_revision, following.document_revision);
        debug_assert_eq!(
            self.configuration_generation,
            following.configuration_generation
        );
        let following_height = following.lines.iter().map(|line| line.height).sum::<f64>();
        let needed = (f64::from(self.viewport_height) - following_height).max(0.0);
        let top = (self.lines[0].height - needed).max(0.0) as f32;
        let first = Arc::make_mut(&mut self.lines[0]);
        let last = first.rows.last().cloned();
        first.rows.retain(|row| row.y + row.height() > top);
        if first.rows.is_empty() {
            first.rows.extend(last);
        }
        let start = first
            .rows
            .first()
            .map_or(first.text_coverage.start, |row| row.text_range.start);
        first.text_coverage.start = start;
        self.lines.extend(following.lines.iter().cloned());
        if let Some(following_sparse) = &following.horizontal_materialization {
            if let Some(sparse) = &mut self.horizontal_materialization {
                debug_assert!(sparse.text.shares_root_with(&following_sparse.text));
                sparse.rows.extend(following_sparse.rows.iter().cloned());
            } else {
                self.horizontal_materialization = Some(following_sparse.clone());
            }
        }
        self.hard_lines.end = following.hard_lines.end;
        self.paint_runs.extend(following.paint_runs.iter().cloned());
        self.paint_runs.retain_mut(|run| {
            run.text_range.start = run.text_range.start.max(start);
            run.text_range.start < run.text_range.end
        });
        self.grapheme_boundaries
            .extend(following.grapheme_boundaries.iter().copied());
        self.grapheme_boundaries.retain(|at| *at >= start);
        self.grapheme_boundaries.sort_unstable();
        self.grapheme_boundaries.dedup();
        self.diagnostics
            .extend(following.diagnostics.iter().cloned());
        self.diagnostics
            .retain(|entry| entry.text_range.end >= start);
    }

    pub(crate) fn append_adjacent_region(&mut self, following: &Self) {
        let preceding = self.clone();
        *self = following.clone();
        self.prepend_adjacent_region(&preceding);
    }

    /// Join consecutive bounded slices of one wrapped hard line. The later
    /// slice owns the updated height/checkpoint, while both retain their exact
    /// row coordinates and paint coverage.
    pub(crate) fn prepend_long_line_slice(&mut self, preceding: &Self) {
        // Editing near a chunk boundary needs one viewport on each side.
        let boundary = self.lines[0].rows[0].y;
        self.prepend_long_line_slice_in_range(
            preceding,
            boundary - self.viewport_height..boundary + self.viewport_height,
        );
    }

    /// Input preflight can require a different band from caret reveal: retain
    /// its unchanged viewport and cursor together with the demanded new rows.
    pub(crate) fn prepend_long_line_slice_in_range(
        &mut self,
        preceding: &Self,
        retained: Range<f32>,
    ) {
        debug_assert_eq!(self.lines.len(), 1);
        debug_assert_eq!(preceding.hard_lines.end, self.hard_lines.end);
        debug_assert_eq!(preceding.document_revision, self.document_revision);
        debug_assert_eq!(
            preceding.configuration_generation,
            self.configuration_generation
        );
        debug_assert_eq!(
            preceding.measurement_environment_id,
            self.measurement_environment_id
        );
        debug_assert_eq!(preceding.metrics_generation, self.metrics_generation);
        let owned = self.lines[0].text_coverage.clone();
        let prior = preceding
            .lines
            .last()
            .expect("a regional snapshot has rows");
        debug_assert_eq!(prior.hard_line_index, self.lines[0].hard_line_index);
        debug_assert_eq!(prior.text_coverage.end, owned.start);
        let line = Arc::make_mut(&mut self.lines[0]);
        line.rows.retain(|row| {
            row.reveal_bounds().start <= retained.end && row.reveal_bounds().end >= retained.start
        });
        line.rows.splice(
            0..0,
            prior
                .rows
                .iter()
                .filter(|row| {
                    row.reveal_bounds().end >= retained.start
                        && row.reveal_bounds().start <= retained.end
                })
                .cloned(),
        );
        line.text_coverage = line.rows[0].text_range.start
            ..line
                .rows
                .last()
                .expect("retained boundary rows")
                .text_range
                .end;
        self.lines.splice(
            0..0,
            preceding.lines[..preceding.lines.len() - 1].iter().cloned(),
        );
        self.hard_lines.start = preceding.hard_lines.start;
        let prior_start = preceding.lines[0].text_coverage.start;
        let mut paints = preceding
            .paint_runs
            .iter()
            .filter_map(|run| {
                let mut run = run.clone();
                run.text_range.start = run.text_range.start.max(prior_start);
                run.text_range.end = run.text_range.end.min(prior.text_coverage.end);
                (run.text_range.start < run.text_range.end).then_some(run)
            })
            .collect::<Vec<_>>();
        paints.extend(self.paint_runs.iter().filter_map(|run| {
            let mut run = run.clone();
            run.text_range.start = run.text_range.start.max(owned.start);
            run.text_range.end = run.text_range.end.min(owned.end);
            (run.text_range.start < run.text_range.end).then_some(run)
        }));
        self.paint_runs = paints;
        self.grapheme_boundaries
            .extend(preceding.grapheme_boundaries.iter().copied());
        self.grapheme_boundaries.sort_unstable();
        self.grapheme_boundaries.dedup();
        self.diagnostics
            .splice(0..0, preceding.diagnostics.iter().cloned());
        if let Some(previous_sparse) = &preceding.horizontal_materialization {
            if let Some(sparse) = &mut self.horizontal_materialization {
                debug_assert!(sparse.text.shares_root_with(&previous_sparse.text));
                sparse
                    .rows
                    .splice(0..0, previous_sparse.rows.iter().cloned());
            } else {
                self.horizontal_materialization = Some(previous_sparse.clone());
            }
        }
        let retained = self.lines[0].text_coverage.start
            ..self.lines.last().expect("retained lines").text_coverage.end;
        self.paint_runs.retain_mut(|run| {
            run.text_range.start = run.text_range.start.max(retained.start);
            run.text_range.end = run.text_range.end.min(retained.end);
            run.text_range.start < run.text_range.end
        });
        self.grapheme_boundaries
            .retain(|at| retained.start <= *at && *at <= retained.end);
        self.diagnostics.retain(|entry| {
            entry.text_range.start <= retained.end && retained.start <= entry.text_range.end
        });
        if let Some(sparse) = &mut self.horizontal_materialization {
            sparse.rows.retain(|(line, fragment, _)| {
                self.lines.iter().any(|retained| {
                    retained
                        .rows
                        .iter()
                        .any(|row| row.hard_line_index == *line && row.fragment_index == *fragment)
                })
            });
        }
    }

    /// Join the old paragraph's visible tail to the newly inserted paragraph.
    /// Both inputs were captured and shaped independently within bounded slices.
    pub(crate) fn prepend_adjacent_region(&mut self, preceding: &Self) {
        debug_assert_eq!(preceding.hard_lines.end, self.hard_lines.start);
        debug_assert_eq!(preceding.document_id, self.document_id);
        debug_assert_eq!(preceding.document_revision, self.document_revision);
        debug_assert_eq!(
            preceding.configuration_generation,
            self.configuration_generation
        );
        debug_assert_eq!(
            preceding.measurement_environment_id,
            self.measurement_environment_id
        );
        debug_assert_eq!(preceding.metrics_generation, self.metrics_generation);
        debug_assert_eq!(
            preceding.document_hard_line_count,
            self.document_hard_line_count
        );
        debug_assert_eq!(preceding.document_text_len, self.document_text_len);
        debug_assert_eq!(
            preceding.document_style_revision,
            self.document_style_revision
        );
        // Joined rows retain their horizontal gaps and their shared source for
        // logical boundary validation; ordinary rows need no coverage record.
        if let Some(preceding_sparse) = &preceding.horizontal_materialization {
            if let Some(sparse) = &mut self.horizontal_materialization {
                debug_assert!(sparse.text.shares_root_with(&preceding_sparse.text));
                sparse
                    .rows
                    .splice(0..0, preceding_sparse.rows.iter().cloned());
            } else {
                self.horizontal_materialization = Some(preceding_sparse.clone());
            }
        }
        self.hard_lines.start = preceding.hard_lines.start;
        self.lines.splice(0..0, preceding.lines.iter().cloned());
        self.paint_runs
            .splice(0..0, preceding.paint_runs.iter().cloned());
        self.grapheme_boundaries
            .extend(preceding.grapheme_boundaries.iter().copied());
        self.grapheme_boundaries.sort_unstable();
        self.grapheme_boundaries.dedup();
        self.diagnostics
            .splice(0..0, preceding.diagnostics.iter().cloned());
    }

    /// Caret stops carry no identity, so retained lines stay shared.
    fn rebind_revision(&mut self, revision: LayoutRevision) {
        self.revision = revision;
    }
}

/// Coordinator-owned limits for exact off-screen hard-line layouts.
///
/// A zero limit disables regional retention for that dimension. The currently
/// installed immutable viewport snapshot is independent of this cache and is
/// never evicted by these limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegionalLayoutCacheLimits {
    pub max_hard_lines: usize,
    pub max_visual_rows: usize,
    pub max_estimated_bytes: usize,
}

impl Default for RegionalLayoutCacheLimits {
    fn default() -> Self {
        Self {
            max_hard_lines: DEFAULT_REGIONAL_CACHE_HARD_LINES,
            max_visual_rows: DEFAULT_REGIONAL_CACHE_VISUAL_ROWS,
            max_estimated_bytes: DEFAULT_REGIONAL_CACHE_ESTIMATED_BYTES,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RegionalLayoutCacheStatistics {
    hard_line_count: usize,
    contiguous_region_count: usize,
    visual_row_count: usize,
    estimated_bytes: usize,
    eviction_count: u64,
}

impl RegionalLayoutCacheStatistics {
    pub fn hard_line_count(self) -> usize {
        self.hard_line_count
    }

    pub fn contiguous_region_count(self) -> usize {
        self.contiguous_region_count
    }

    pub fn visual_row_count(self) -> usize {
        self.visual_row_count
    }

    /// Deterministic accounting estimate used by the cache budget. This is not
    /// allocator telemetry, but includes retained rows, clusters, carets, and
    /// owned fallback-font strings.
    pub fn estimated_bytes(self) -> usize {
        self.estimated_bytes
    }

    pub fn eviction_count(self) -> u64 {
        self.eviction_count
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RegionalCacheIdentity {
    document_id: DocumentId,
    document_revision: Revision,
    configuration_generation: ViewConfigurationGeneration,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
    document_hard_line_count: usize,
}

/// One cached hard line. A rebase past an edit records the pending renumbering
/// and offset shift instead of copying geometry that may never be requested;
/// the shifted copy is produced only for an actual cache hit.
#[derive(Clone, Debug, PartialEq)]
struct CachedRegionalLine {
    line: Arc<RegionalHardLineLayout>,
    line_delta: i128,
    byte_delta: i128,
    document_revision: Option<Revision>,
    /// The line's estimated retained bytes, measured once at installation so
    /// rebasing and eviction account for it without walking its rows.
    bytes: usize,
}
impl CachedRegionalLine {
    fn unshifted(line: Arc<RegionalHardLineLayout>) -> Self {
        let bytes = estimated_regional_line_bytes(&line);
        Self {
            line,
            line_delta: 0,
            byte_delta: 0,
            document_revision: None,
            bytes,
        }
    }

    fn current_range(&self) -> (i128, i128) {
        (
            self.line.hard_line_range.start as i128 + self.byte_delta,
            self.line.hard_line_range.end as i128 + self.byte_delta,
        )
    }

    fn is_shifted(&self) -> bool {
        self.line_delta != 0 || self.byte_delta != 0 || self.document_revision.is_some()
    }

    fn materialize(&self) -> Option<Arc<RegionalHardLineLayout>> {
        if !self.is_shifted() {
            return Some(Arc::clone(&self.line));
        }
        let revision = self.document_revision?;
        self.line
            .shifted(self.line_delta, self.byte_delta, revision)
            .map(Arc::new)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct RegionalLayoutCache {
    identity: Option<RegionalCacheIdentity>,
    lines: BTreeMap<usize, CachedRegionalLine>,
    /// Hard line nearest the most recently published viewport. Eviction
    /// removes the cached line farthest from it, so a scroll position keeps
    /// its neighborhood regardless of the order in which lines were laid out.
    focus: Option<usize>,
    visual_row_count: usize,
    estimated_bytes: usize,
    eviction_count: u64,
}

impl RegionalLayoutCache {
    /// A replacement cache keeps the eviction focus of its predecessor.
    fn replacement(&self, identity: Option<RegionalCacheIdentity>) -> Self {
        Self {
            identity,
            focus: self.focus,
            ..Self::default()
        }
    }

    fn insert_arc(&mut self, line: Arc<RegionalHardLineLayout>) {
        self.insert_cached(line.hard_line_index, CachedRegionalLine::unshifted(line));
    }

    fn insert_cached(&mut self, hard_line: usize, cached: CachedRegionalLine) {
        if let Some(previous) = self.lines.remove(&hard_line) {
            self.remove_accounting(&previous);
        }
        self.add_accounting(&cached);
        self.lines.insert(hard_line, cached);
    }

    /// Remove the given lines, keeping accounting consistent.
    fn remove_lines(&mut self, indices: &BTreeSet<usize>) {
        for index in indices {
            if let Some(removed) = self.lines.remove(index) {
                self.remove_accounting(&removed);
            }
        }
    }

    fn remove_range(&mut self, range: Range<usize>) {
        let removed: BTreeSet<usize> = self.lines.range(range).map(|(index, _)| *index).collect();
        self.remove_lines(&removed);
    }

    /// Lines farthest from the focus go first; without a focus, the first.
    fn enforce_limits(&mut self, limits: RegionalLayoutCacheLimits) {
        while self.lines.len() > limits.max_hard_lines
            || self.visual_row_count > limits.max_visual_rows
            || self.estimated_bytes > limits.max_estimated_bytes
        {
            let (Some((&first, _)), Some((&last, _))) =
                (self.lines.first_key_value(), self.lines.last_key_value())
            else {
                break;
            };
            let victim = match self.focus {
                Some(focus) if focus.abs_diff(last) > focus.abs_diff(first) => last,
                _ => first,
            };
            if let Some(evicted) = self.lines.remove(&victim) {
                self.remove_accounting(&evicted);
                self.eviction_count = self.eviction_count.saturating_add(1);
            }
        }
    }

    /// Evict lines outside `keep`, farthest from it first, until every
    /// dimension is at most `fraction` of its limit.
    fn evict_outside(
        &mut self,
        keep: &Range<usize>,
        limits: RegionalLayoutCacheLimits,
        fraction: f64,
    ) {
        let over = |cache: &Self| {
            cache.lines.len() as f64 > limits.max_hard_lines as f64 * fraction
                || cache.visual_row_count as f64 > limits.max_visual_rows as f64 * fraction
                || cache.estimated_bytes as f64 > limits.max_estimated_bytes as f64 * fraction
        };
        while over(self) {
            let first = self
                .lines
                .first_key_value()
                .map(|(index, _)| *index)
                .filter(|index| *index < keep.start);
            let last = self
                .lines
                .last_key_value()
                .map(|(index, _)| *index)
                .filter(|index| *index >= keep.end);
            let victim = match (first, last) {
                (Some(first), Some(last)) => {
                    if keep.start - first >= last + 1 - keep.end {
                        first
                    } else {
                        last
                    }
                }
                (Some(first), None) => first,
                (None, Some(last)) => last,
                (None, None) => break,
            };
            if let Some(evicted) = self.lines.remove(&victim) {
                self.remove_accounting(&evicted);
                self.eviction_count = self.eviction_count.saturating_add(1);
            }
        }
    }

    fn add_accounting(&mut self, cached: &CachedRegionalLine) {
        self.visual_row_count = self.visual_row_count.saturating_add(cached.line.rows.len());
        self.estimated_bytes = self.estimated_bytes.saturating_add(cached.bytes);
    }

    fn remove_accounting(&mut self, cached: &CachedRegionalLine) {
        self.visual_row_count = self.visual_row_count.saturating_sub(cached.line.rows.len());
        self.estimated_bytes = self.estimated_bytes.saturating_sub(cached.bytes);
    }
}

fn estimated_regional_line_bytes(line: &RegionalHardLineLayout) -> usize {
    let mut bytes = std::mem::size_of::<RegionalHardLineLayout>()
        + line.inputs.runs.capacity() * std::mem::size_of::<ShapeStyleRun>();
    for diagnostic in &line.diagnostics {
        bytes = bytes
            .saturating_add(std::mem::size_of::<ShapingDiagnostic>())
            .saturating_add(diagnostic.message.len());
    }
    for row in &line.rows {
        bytes = bytes
            .saturating_add(std::mem::size_of::<VisualRow>())
            .saturating_add(
                row.clusters
                    .len()
                    .saturating_mul(std::mem::size_of::<PositionedCluster>()),
            )
            .saturating_add(
                row.carets
                    .len()
                    .saturating_mul(std::mem::size_of::<PositionedCaret>()),
            );
        for cluster in &row.clusters {
            bytes = bytes.saturating_add(cluster.fallback_font.len());
        }
        for item in &row.decorations {
            bytes = bytes
                .saturating_add(std::mem::size_of::<PositionedDecoration>())
                .saturating_add(item.text.len());
        }
    }
    bytes
}

/// A validated installation. The cache is updated only at commit, from the
/// region's own lines, so preparing never copies an entire retained cache.
struct PreparedRegionalInstall {
    installed_revision: LayoutRevision,
    region: RegionalLayoutSnapshot,
    height_index: ViewHeightIndex,
    cache_identity: RegionalCacheIdentity,
    reset_cache: bool,
}

impl LayoutSnapshot {
    /// CSS normal-flow painting is preorder by owner, not row order: every
    /// slice of a parent's background/border is behind all of its children.
    /// This remains true when negative adjoining margins make children overlap.
    pub fn decorations_in_paint_order(&self) -> Vec<(usize, &PositionedDecoration)> {
        let mut owners = BTreeMap::new();
        let mut next_owner = 0usize;
        let mut ordered = Vec::new();
        for (row_index, row) in self.rows.iter().enumerate() {
            for decoration in &row.decorations {
                let rank = if let Some(owner) = decoration.owner {
                    *owners.entry(owner).or_insert_with(|| {
                        let rank = next_owner;
                        next_owner += 1;
                        rank
                    })
                } else {
                    let rank = next_owner;
                    next_owner += 1;
                    rank
                };
                let layer = usize::from(!matches!(
                    decoration.kind,
                    DecorationKind::BlockBackground
                        | DecorationKind::CollapsedContext { rule: false }
                ));
                ordered.push((rank, layer, row_index, decoration));
            }
        }
        ordered.sort_by_key(|(rank, layer, _, _)| (*rank, *layer));
        ordered
            .into_iter()
            .map(|(_, _, row, decoration)| (row, decoration))
            .collect()
    }

    /// Whether a row has exact geometry at this horizontal location. A sparse
    /// unwrapped row must request refinement instead of snapping across a gap.
    pub fn horizontal_geometry_is_materialized(&self, row_index: usize, x: f32) -> bool {
        let Some(row) = self.rows.get(row_index) else {
            return false;
        };
        if row.table_widths_are_exact.is_some() && row.text_range.len() > 4096 {
            let in_cluster = row
                .clusters
                .iter()
                .any(|cluster| cluster.x <= x && x <= cluster.x + cluster.advance);
            let before = row
                .clusters
                .iter()
                .min_by(|a, b| a.x.total_cmp(&b.x))
                .is_some_and(|cluster| {
                    x <= cluster.x && cluster.text_range.start == row.text_range.start
                });
            let after = row
                .clusters
                .iter()
                .max_by(|a, b| a.x.total_cmp(&b.x))
                .is_some_and(|cluster| {
                    x >= cluster.x + cluster.advance && cluster.text_range.end == row.text_range.end
                });
            return in_cluster || before || after;
        }
        let Some((_, _, bands)) = self.horizontal_materialization.as_ref().and_then(|sparse| {
            sparse.rows.iter().find(|(line, fragment, _)| {
                *line == row.hard_line_index && *fragment == row.fragment_index
            })
        }) else {
            return true;
        };
        bands.iter().any(|band| band.start <= x && x <= band.end)
            || row.clusters.first().is_some_and(|cluster| x <= cluster.x)
            || row
                .clusters
                .last()
                .is_some_and(|cluster| x >= cluster.x + cluster.advance)
    }

    pub(crate) fn covers_horizontal_viewport(&self, left: f32, width: f32) -> bool {
        self.horizontal_materialization
            .as_ref()
            .is_none_or(|sparse| {
                sparse.rows.iter().all(|(_, _, bands)| {
                    bands
                        .iter()
                        .any(|band| band.start <= left && left + width <= band.end)
                })
            })
    }

    pub fn has_horizontal_materialization(&self) -> bool {
        self.horizontal_materialization.is_some()
            || self.rows.iter().any(|row| {
                row.table_widths_are_exact.is_some()
                    && row
                        .table_cell
                        .as_ref()
                        .map_or(row.text_range.len(), |cell| cell.text_range.len())
                        > 4096
            })
            || self
                .table_cells
                .chunk_by(|left, right| left.table_id == right.table_id && left.row == right.row)
                .any(|cells| cells.len() < cells[0].columns)
    }

    pub(crate) fn horizontal_text_is_materialized(&self, offset: usize) -> bool {
        !self.has_horizontal_materialization()
            || self.rows.iter().any(|row| {
                row.carets
                    .iter()
                    .any(|caret| caret.point.text_offset == offset)
                    || row.clusters.iter().any(|cluster| {
                        cluster.text_range.start <= offset && offset <= cluster.text_range.end
                    })
            })
    }

    pub(crate) fn horizontal_row_is_complete(&self, index: usize) -> bool {
        let Some(row) = self.rows.get(index) else {
            return false;
        };
        if !self.has_horizontal_materialization() {
            return true;
        }
        row.clusters
            .iter()
            .map(|cluster| cluster.text_range.len())
            .sum::<usize>()
            == row.text_range.len()
            && row
                .clusters
                .iter()
                .map(|cluster| cluster.text_range.start)
                .min()
                .unwrap_or(row.text_range.start)
                == row.text_range.start
            && row
                .clusters
                .iter()
                .map(|cluster| cluster.text_range.end)
                .max()
                .unwrap_or(row.text_range.end)
                == row.text_range.end
    }

    pub fn hit_test(&self, point: LayoutPoint) -> Result<CaretPoint, LayoutError> {
        let row = self.hit_test_row(point)?;
        row.carets
            .iter()
            .min_by(|left, right| {
                (left.x - point.x)
                    .abs()
                    .total_cmp(&(right.x - point.x).abs())
                    .then_with(|| {
                        affinity_rank(left.point.affinity).cmp(&affinity_rank(right.point.affinity))
                    })
            })
            .map(|caret| self.stamp(caret.point))
            .ok_or(LayoutError::NoCaretStops)
    }

    /// Character-mode pointer placement uses the containing visual cell, not
    /// the nearest insertion boundary. Shaper-provided stops split ligatures;
    /// an indivisible cluster retains its first logical grapheme as its target.
    pub fn hit_test_character(&self, point: LayoutPoint) -> Result<CaretPoint, LayoutError> {
        let row = self.hit_test_row(point)?;
        let nearest = self.stamp(
            nearest_caret(row, point.x)
                .ok_or(LayoutError::NoCaretStops)?
                .point,
        );
        let Some(cluster) = row
            .clusters
            .iter()
            .find(|cluster| cluster.x <= point.x && point.x < cluster.x + cluster.advance)
        else {
            return Ok(nearest);
        };
        let rtl = cluster.bidi_level % 2 != 0;
        let offset = row
            .carets
            .iter()
            .filter(|caret| {
                cluster.text_range.contains(&caret.point.text_offset)
                    && caret.x >= cluster.x
                    && caret.x <= cluster.x + cluster.advance
                    && if rtl {
                        caret.x >= point.x
                    } else {
                        caret.x <= point.x
                    }
            })
            .min_by(|left, right| {
                (left.x - point.x)
                    .abs()
                    .total_cmp(&(right.x - point.x).abs())
            })
            .map_or(cluster.text_range.start, |caret| caret.point.text_offset);
        Ok(CaretPoint {
            text_offset: offset,
            affinity: BoundaryAffinity::Downstream,
            ..nearest
        })
    }

    /// Only the actual document edges extend onto the blank canvas. A
    /// partial viewport or an unfinished wrapped line must still request
    /// materialization. Text and gutter clicks use the same vertical limits.
    fn covers_hit_y(&self, y: f32) -> bool {
        self.coverage.contains_y(y)
            || self
                .rows
                .first()
                .is_some_and(|row| row.text_range.start == 0 && y < row.y)
            || self.rows.last().is_some_and(|row| {
                (row.text_range.end == self.text_len || self.ends_at_fold)
                    && y >= row.y + row.height()
            })
    }

    fn hit_test_row(&self, point: LayoutPoint) -> Result<&VisualRow, LayoutError> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return Err(LayoutError::InvalidGeometry);
        }
        if !self.covers_hit_y(point.y) {
            return Err(LayoutError::OutsideMaterializedCoverage);
        }
        let cell = self
            .table_cells
            .iter()
            .filter(|cell| {
                cell.rect.x <= point.x
                    && point.x < cell.rect.x + cell.rect.width
                    && cell.rect.y <= point.y
                    && point.y < cell.rect.y + cell.rect.height
            })
            .min_by(|a, b| {
                (a.rect.width * a.rect.height).total_cmp(&(b.rect.width * b.rect.height))
            })
            .or_else(|| {
                // Just above a padded first line (including a border rounded
                // to a device pixel), y alone identifies a row band, not its
                // first cell. Preserve x when choosing its nearest cell.
                let nearest = self.row_intervals.closest(point.y)?;
                let band = self.rows.get(nearest)?.table_cell.as_ref()?;
                self.table_cells
                    .iter()
                    .filter(|cell| cell.table_id == band.table_id && cell.row == band.row)
                    .min_by(|left, right| {
                        let distance = |cell: &TableCellGeometry| {
                            (cell.rect.x - point.x).max(0.)
                                + (point.x - cell.rect.x - cell.rect.width).max(0.)
                        };
                        distance(left)
                            .total_cmp(&distance(right))
                            .then(right.column.cmp(&left.column))
                    })
            });
        let row_index = if let Some(cell) = cell {
            self.rows
                .iter()
                .enumerate()
                .filter(|(_, row)| {
                    std::iter::successors(row.table_cell.as_ref(), |owner| owner.parent.as_deref())
                        .any(|candidate| candidate.cell_id == cell.cell_id)
                })
                .min_by(|(_, left), (_, right)| {
                    let distance = |row: &VisualRow| {
                        if point.y < row.y {
                            row.y - point.y
                        } else {
                            (point.y - row.y - row.height()).max(0.)
                        }
                    };
                    distance(left).total_cmp(&distance(right))
                })
                .map(|(index, _)| index)
        } else {
            self.row_intervals.closest(point.y)
        }
        .ok_or(LayoutError::NoRows)?;
        let row = &self.rows[row_index];
        if let Some(cell) = row
            .table_cell
            .as_ref()
            .filter(|cell| cell.text_range.len() > 4096)
        {
            if point.y < row.y && row.text_range.start > cell.text_range.start
                || point.y > row.y + row.height() && row.text_range.end < cell.text_range.end
            {
                return Err(LayoutError::OutsideMaterializedCoverage);
            }
        }
        if !self.horizontal_geometry_is_materialized(row_index, point.x) {
            return Err(LayoutError::OutsideMaterializedCoverage);
        }
        Ok(row)
    }

    /// Gutter selection has no horizontal coordinate. The row's complete
    /// logical extent remains valid when only its visible glyphs are shaped.
    pub(crate) fn gutter_row(&self, y: f32) -> Result<&VisualRow, LayoutError> {
        if !y.is_finite() {
            return Err(LayoutError::InvalidGeometry);
        }
        if !self.covers_hit_y(y) {
            return Err(LayoutError::OutsideMaterializedCoverage);
        }
        if let Some(cell) = self
            .table_cells
            .iter()
            .find(|cell| cell.rect.y <= y && y < cell.rect.y + cell.rect.height)
        {
            if let Some(row) = self.rows.iter().find(|row| {
                row.table_cell.as_ref().is_some_and(|candidate| {
                    candidate.table_id == cell.table_id && candidate.row == cell.row
                })
            }) {
                return Ok(row);
            }
        }
        self.row_intervals
            .closest(y)
            .and_then(|index| self.rows.get(index))
            .ok_or(LayoutError::NoRows)
    }

    /// The left selection margin follows the exact displayed row's content box,
    /// including paragraph/list padding, without requiring its glyphs to be
    /// materialized. Keep a small text-placement slop outside this region. A
    /// table row's margin reaches through the table's left border, sharing it
    /// with the native row controls that hovering there shows.
    pub(crate) fn row_selection_hit_test(&self, point: LayoutPoint) -> Result<bool, LayoutError> {
        if !point.x.is_finite() {
            return Err(LayoutError::InvalidGeometry);
        }
        let row = self.gutter_row(point.y)?;
        let right = row
            .table_cell
            .as_ref()
            .map_or(row.paragraph_content_x - 2., |cell| cell.table_x + 1.);
        Ok(point.x < right
            || row.decorations.iter().any(|decoration| {
                // Text furniture is the synthetic list label. RTL labels sit on
                // the right; only the label itself joins the selection gutter,
                // leaving the rest of that margin available for text placement.
                let bounds = decoration.typographic_bounds;
                decoration.kind == DecorationKind::Text
                    && point.x >= bounds.x
                    && point.x < bounds.x + bounds.width
                    && point.y >= bounds.y
                    && point.y < bounds.y + bounds.height
            }))
    }

    pub fn caret_geometry(&self, point: CaretPoint) -> Result<CaretGeometry, LayoutError> {
        self.validate_caret_point(point)?;
        for row in self.rows.iter() {
            if let Some(caret) = row
                .carets
                .iter()
                .find(|caret| caret.point == CaretStop::from(point))
            {
                return Ok(CaretGeometry {
                    point,
                    rect: LayoutRect {
                        x: caret.x,
                        y: row.y,
                        width: 0.0,
                        height: row.ascent + row.descent,
                    },
                    row_index: caret.row_index,
                    is_cluster_fallback: false,
                });
            }
        }
        if !self.horizontal_text_is_materialized(point.text_offset) {
            return Err(LayoutError::OutsideMaterializedCoverage);
        }
        Err(LayoutError::NotACaretStop {
            text_offset: point.text_offset,
        })
    }

    /// Returns geometry for a logical grapheme endpoint even when the shaper
    /// made its containing cluster visually indivisible. This does not promote
    /// the endpoint to a legal visual caret stop.
    pub fn logical_endpoint_geometry(
        &self,
        text_offset: usize,
        affinity: BoundaryAffinity,
    ) -> Result<CaretGeometry, LayoutError> {
        let point = CaretPoint {
            document_id: self.document_id,
            document_revision: self.document_revision,
            layout_revision: self.revision,
            text_offset,
            affinity,
        };
        // Provider caret stops have already passed grapheme validation.
        // Only a missing stop can use the containing cluster as a fallback.
        match self.caret_geometry(point) {
            Err(LayoutError::NotACaretStop { .. }) => self.validate_grapheme_boundary(text_offset)?,
            result => return result,
        }

        for (row_index, row) in self.rows.iter().enumerate() {
            if let Some(cluster) = row.clusters.iter().find(|cluster| {
                cluster.text_range.start < text_offset && text_offset < cluster.text_range.end
            }) {
                return Ok(CaretGeometry {
                    point,
                    rect: LayoutRect {
                        x: cluster.x,
                        y: row.y,
                        width: cluster.advance,
                        height: row.ascent + row.descent,
                    },
                    row_index,
                    is_cluster_fallback: true,
                });
            }
        }
        Err(LayoutError::NotACaretStop { text_offset })
    }

    /// Maps one checked logical half-open text range to drawable geometry in
    /// this immutable snapshot. The range remains logical: a boundary inside
    /// an indivisible shaping cluster highlights that complete cluster without
    /// widening the text selection. Empty ranges return caret geometry, using
    /// `empty_affinity` to choose a split visual side.
    pub fn selection_rectangles(
        &self,
        range: TextRange,
        empty_affinity: BoundaryAffinity,
    ) -> Result<Vec<SelectionRectangle>, LayoutError> {
        self.validate_selection_range(range)?;
        self.selection_rectangles_for_validated_range(range, empty_affinity)
    }

    /// Paint the materialized portion of a checked logical selection without
    /// requiring its offscreen endpoints to have layout geometry. The complete
    /// logical range stays unchanged; only the returned rectangles are limited
    /// to this snapshot's rows and clusters. Work is bounded by that geometry.
    ///
    /// `TextRange` already carries document-validated grapheme endpoints. A
    /// regional snapshot cannot revalidate offscreen endpoints against its
    /// local grapheme index, but must still reject a different snapshot.
    pub fn materialized_selection_rectangles(
        &self,
        range: TextRange,
        empty_affinity: BoundaryAffinity,
    ) -> Result<Vec<SelectionRectangle>, LayoutError> {
        self.validate_selection_identity(range)?;
        if range.is_empty()
            && (!self.coverage.contains_text_offset(range.start().offset())
                || !self.horizontal_text_is_materialized(range.start().offset()))
        {
            return Ok(Vec::new());
        }
        self.selection_rectangles_for_validated_range(range, empty_affinity)
    }

    /// Materialized selection geometry in which each of `whole_tables`, whose
    /// text the selection completely contains, is painted as its complete
    /// cells, as a cell selection is, rather than as its text.
    pub fn materialized_selection_rectangles_with_tables(
        &self,
        range: TextRange,
        empty_affinity: BoundaryAffinity,
        whole_tables: &[u64],
    ) -> Result<Vec<SelectionRectangle>, LayoutError> {
        let mut rectangles = self.materialized_selection_rectangles(range, empty_affinity)?;
        if whole_tables.is_empty() {
            return Ok(rectangles);
        }
        fn whole<'a>(row: &'a VisualRow, tables: &[u64]) -> Option<&'a TableCellGeometry> {
            row.table_cell
                .as_ref()
                .filter(|cell| tables.contains(&cell.table_id))
        }
        rectangles
            .retain(|rectangle| whole(&self.rows[rectangle.row_index], whole_tables).is_none());
        let mut painted = BTreeSet::new();
        for (row_index, row) in self.rows.iter().enumerate() {
            if let Some(cell) = whole(row, whole_tables) {
                if painted.insert((cell.table_id, cell.row, cell.column)) {
                    rectangles.push(SelectionRectangle {
                        rect: cell.rect,
                        row_index,
                    });
                }
            }
        }
        rectangles.sort_by(|left, right| {
            left.row_index
                .cmp(&right.row_index)
                .then_with(|| left.rect.x.total_cmp(&right.rect.x))
        });
        Ok(rectangles)
    }

    fn selection_rectangles_for_validated_range(
        &self,
        range: TextRange,
        empty_affinity: BoundaryAffinity,
    ) -> Result<Vec<SelectionRectangle>, LayoutError> {
        let start = range.start().offset();
        let end = range.end().offset();
        if start == end {
            let geometry = self.logical_endpoint_geometry(start, empty_affinity)?;
            return Ok(vec![SelectionRectangle {
                rect: geometry.rect,
                row_index: geometry.row_index,
            }]);
        }

        let mut rectangles = Vec::new();
        for (row_index, row) in self.rows.iter().enumerate() {
            let mut current = None;
            for cluster in &row.clusters {
                let selected = cluster.text_range.start < end && start < cluster.text_range.end;
                if !selected {
                    flush_selection_rectangle(&mut rectangles, row_index, &mut current);
                    continue;
                }
                append_selection_cluster(&mut rectangles, row_index, &mut current, cluster);
            }
            flush_selection_rectangle(&mut rectangles, row_index, &mut current);

            // A hard-line boundary is an atomic logical item but has no glyph
            // cluster. Preserve geometry for a selection containing only that
            // item by returning its upstream end-of-line caret rectangle.
            let break_offset = row.hard_line_range.end;
            if !row.wraps_to_next
                && break_offset < self.text_len
                && start <= break_offset
                && break_offset < end
            {
                if let Some(caret) = row
                    .carets
                    .iter()
                    .find(|caret| {
                        caret.point.text_offset == break_offset
                            && caret.point.affinity == BoundaryAffinity::Upstream
                    })
                    .or_else(|| {
                        row.carets
                            .iter()
                            .find(|caret| caret.point.text_offset == break_offset)
                    })
                {
                    rectangles.push(SelectionRectangle {
                        rect: LayoutRect {
                            x: caret.x,
                            y: row.y,
                            width: 0.0,
                            height: row.ascent + row.descent,
                        },
                        row_index,
                    });
                }
            }
        }
        rectangles.sort_by(|left, right| {
            left.row_index
                .cmp(&right.row_index)
                .then_with(|| left.rect.x.total_cmp(&right.rect.x))
        });
        Ok(rectangles)
    }

    pub fn caret_point(
        &self,
        text_offset: usize,
        affinity: BoundaryAffinity,
    ) -> Result<CaretPoint, LayoutError> {
        let point = CaretPoint {
            document_id: self.document_id,
            document_revision: self.document_revision,
            layout_revision: self.revision,
            text_offset,
            affinity,
        };
        self.caret_geometry(point).map(|_| point)
    }

    fn validate_caret_point(&self, point: CaretPoint) -> Result<(), LayoutError> {
        if point.document_id != self.document_id {
            return Err(LayoutError::WrongDocument);
        }
        if point.document_revision != self.document_revision {
            return Err(LayoutError::WrongDocumentRevision);
        }
        if point.layout_revision != self.revision {
            return Err(LayoutError::StaleLayout {
                expected: self.revision,
                actual: point.layout_revision,
            });
        }
        if point.text_offset > self.text_len {
            return Err(LayoutError::InvalidTextOffset(point.text_offset));
        }
        if !self.coverage.contains_text_offset(point.text_offset) {
            return Err(LayoutError::OutsideMaterializedCoverage);
        }
        Ok(())
    }

    fn validate_selection_identity(&self, range: TextRange) -> Result<(), LayoutError> {
        let start = range.start();
        let end = range.end();
        if start.document() != self.document_id || end.document() != self.document_id {
            return Err(LayoutError::WrongDocument);
        }
        if start.revision() != self.document_revision || end.revision() != self.document_revision {
            return Err(LayoutError::WrongDocumentRevision);
        }
        for offset in [start.offset(), end.offset()] {
            if offset > self.text_len {
                return Err(LayoutError::InvalidTextOffset(offset));
            }
        }
        Ok(())
    }

    fn validate_selection_range(&self, range: TextRange) -> Result<(), LayoutError> {
        self.validate_selection_identity(range)?;
        let start = range.start();
        let end = range.end();
        if !self.selection_range_is_covered(start.offset()..end.offset()) {
            return Err(LayoutError::OutsideMaterializedCoverage);
        }
        self.validate_grapheme_boundary(start.offset())?;
        self.validate_grapheme_boundary(end.offset())
    }

    fn validate_grapheme_boundary(&self, offset: usize) -> Result<(), LayoutError> {
        let valid = match &self.horizontal_materialization {
            Some(sparse) => sparse.text.is_grapheme_boundary(offset).unwrap_or(false),
            None => self.grapheme_boundaries.binary_search(&offset).is_ok(),
        };
        // Unicode treats CR LF as a single grapheme. When the LF is a
        // semantic hard break, the literal CR still ends its own line.
        if valid || self.rows.iter().any(|row| row.hard_line_range.end == offset) {
            Ok(())
        } else {
            Err(LayoutError::InvalidGraphemeBoundary { text_offset: offset })
        }
    }

    fn selection_range_is_covered(&self, range: Range<usize>) -> bool {
        match &self.coverage {
            LayoutCoverage::FullDocument { .. } => true,
            LayoutCoverage::PartialHardLines { text_ranges, .. } => {
                let Some(first) = text_ranges.first() else {
                    return false;
                };
                let Some(last) = text_ranges.last() else {
                    return false;
                };
                first.start <= range.start && range.end <= last.end
            }
        }
    }
}

fn append_selection_cluster(
    rectangles: &mut Vec<SelectionRectangle>,
    row_index: usize,
    current: &mut Option<LayoutRect>,
    cluster: &PositionedCluster,
) {
    let candidate = cluster.typographic_bounds;
    if let Some(existing) = current.as_mut() {
        let existing_right = existing.x + existing.width;
        let candidate_right = candidate.x + candidate.width;
        let same_vertical_metrics = layout_units_equal(existing.y, candidate.y)
            && layout_units_equal(existing.height, candidate.height);
        let horizontally_contiguous = candidate.x
            <= existing_right + layout_epsilon(existing_right)
            && existing.x <= candidate_right + layout_epsilon(candidate_right);
        if same_vertical_metrics && horizontally_contiguous {
            let left = existing.x.min(candidate.x);
            let right = existing_right.max(candidate_right);
            existing.x = left;
            existing.width = right - left;
            return;
        }
        flush_selection_rectangle(rectangles, row_index, current);
    }
    *current = Some(candidate);
}

fn flush_selection_rectangle(
    rectangles: &mut Vec<SelectionRectangle>,
    row_index: usize,
    current: &mut Option<LayoutRect>,
) {
    if let Some(rect) = current.take() {
        rectangles.push(SelectionRectangle { rect, row_index });
    }
}

fn layout_units_equal(left: f32, right: f32) -> bool {
    (left - right).abs() <= layout_epsilon(left.abs().max(right.abs()))
}

fn layout_epsilon(value: f32) -> f32 {
    value.max(1.0) * f32::EPSILON * 8.0
}

/// Minimal immutable view input captured for regional worker layout. It
/// contains no live view, height index, cache index, errors, or scheduling state.
/// Only validated immutable cache hits within the requested region are retained.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LayoutJobViewConfiguration {
    pub(super) cached_lines: BTreeMap<usize, Arc<RegionalHardLineLayout>>,
    /// One intrinsic font measurement, without glyph or render resources.
    /// Its complete dependency key is rechecked by the worker engine.
    pub(super) default_font_metrics: Option<DefaultFontMetrics>,
    pub(super) whitespace: WhitespaceConfiguration,
    pub(super) alignment_style_runs: Option<Arc<Vec<ShapeStyleRun>>>,
    width: f32,
    height: f32,
    viewport_left: f32,
    pub(super) horizontal_focus_offset: Option<usize>,
    pub(super) horizontal_anchor_offset: Option<usize>,
    pub(super) horizontal_desired_x: Option<f32>,
    pub(super) complete_horizontal_geometry: bool,
    /// Materialize every table column. A hard-line region is not bound to a
    /// viewport, so its rows remain reusable at any horizontal scroll.
    pub(super) complete_table_columns: bool,
    pub(super) regional_viewport_top: f32,
    insets: EdgeInsets,
    wrap: bool,
    scale: f32,
    configuration_generation: ViewConfigurationGeneration,
    geometry_generation: u64,
    default_style: ResolvedTextStyle,
    default_style_is_override: bool,
    style_runs: Vec<ShapeStyleRun>,
    style_runs_are_override: bool,
}

impl LayoutJobViewConfiguration {
    pub(crate) fn set_horizontal_focus(&mut self, offset: usize) {
        self.horizontal_focus_offset = Some(offset);
    }

    pub(super) fn retained_override_style_run_count(&self) -> usize {
        if self.style_runs_are_override {
            self.style_runs.len()
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct VerticalScrollBound {
    pub(crate) maximum: f32,
    pub(crate) exact: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewLayout {
    search_matches: Option<(DocumentId, Revision, Vec<Range<usize>>)>,
    /// Diff mode's presentation of this view's side, bound to the exact
    /// snapshot it was built for.
    diff_presentation: Option<(
        DocumentId,
        Revision,
        std::sync::Arc<super::style::DiffLayoutInput>,
    )>,
    /// Whether the presentation's hard lines still name this view's lines, so
    /// its margins can estimate them. An edit renumbers lines until diff mode
    /// installs the next presentation.
    diff_margins_current: bool,
    /// Diff mode's collapsed context: hard-line runs hidden from layout. Each
    /// is one exact zero-height interval of the height index, never captured,
    /// shaped or cached. Local edits shift the runs and show any they touch;
    /// other document changes show them all.
    elided: ElidedLines,
    /// Visible paragraphs' resolved appearance, reused by the next viewport
    /// capture while their inputs are unchanged.
    paragraph_styles: super::style::ParagraphStyleCache,
    whitespace: WhitespaceConfiguration,
    whitespace_bounds: std::cell::RefCell<super::whitespace::WhitespaceBoundsCache>,
    pub(crate) indent_index: Option<indent_alignment::IndentSnapshot>,
    width: f32,
    height: f32,
    viewport_left: f32,
    viewport_top: f32,
    // A formatting-only interaction can shrink the content past the user's
    // scroll origin. Retain real blank tail/right space until scrolling returns
    // inside the ordinary bounds; this supplies no text or caret geometry.
    preserved_scroll_origin: (f32, f32),
    // The other aligned pane's own vertical range, excluding this pane.
    diff_peer_bound: Option<VerticalScrollBound>,
    // Retain the initiating gesture across any intervening syntax/layout
    // refresh until both sides have consumed the same requested coordinate.
    pub(crate) diff_scroll_request: Option<f32>,
    insets: EdgeInsets,
    wrap: bool,
    scale: f32,
    configuration_generation: ViewConfigurationGeneration,
    /// Advances only with changes that can alter positioned hard-line
    /// geometry, not with paint-only configuration. Cache-only speculative
    /// results remain installable across paint changes.
    geometry_generation: u64,
    /// Recent geometry changes and the hard lines they affected (`None`:
    /// every line), so speculative results for unaffected lines survive.
    geometry_changes: std::collections::VecDeque<(u64, Option<Range<usize>>)>,
    default_style: ResolvedTextStyle,
    default_style_is_override: bool,
    style_runs: Arc<Vec<ShapeStyleRun>>,
    style_runs_are_override: bool,
    snapshot: Option<LayoutSnapshot>,
    height_index: ViewHeightIndex,
    regional_cache: RegionalLayoutCache,
    regional_cache_limits: RegionalLayoutCacheLimits,
    /// The coordinator's speculative-layout policy retains every hard line of
    /// a small document. Nonzero limits then only guard estimated bytes.
    regional_cache_retains_document: bool,
    last_error: Option<LayoutError>,
    active_layout_job: Option<LayoutJobId>,
    last_installed_layout_job: Option<LayoutJobId>,
    /// The document revision the height index and regional cache were last
    /// rebased to through an exact change, ahead of the installed snapshot.
    rebased_document_revision: Option<Revision>,
}

/// One committed document change as a view's layout state must absorb it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DocumentLayoutChange {
    /// Anything may have changed: exact heights and cached lines are dropped.
    Full,
    Local {
        old_revision: Revision,
        new_revision: Revision,
        /// Formatted extent replaced by the transaction, before and after.
        old_hull: Range<usize>,
        new_hull: Range<usize>,
        old_line_count: usize,
        new_line_count: usize,
        /// Lines, in the new numbering, whose layout inputs may differ even
        /// where their text did not change.
        invalidated_lines: Range<usize>,
    },
}

/// Name used by the architecture specification. `ViewLayout` remains the short
/// facade name used by the coordinator.
pub type ViewLayoutState = ViewLayout;

impl ViewLayout {
    pub fn new(width: f32, height: f32) -> Self {
        let configuration_generation = ViewConfigurationGeneration::fresh();
        Self {
            search_matches: None,
            diff_presentation: None,
            diff_margins_current: false,
            elided: ElidedLines::default(),
            paragraph_styles: Default::default(),
            whitespace: WhitespaceConfiguration::default(),
            whitespace_bounds: Default::default(),
            indent_index: None,
            width: finite_nonnegative(width),
            height: finite_nonnegative(height),
            viewport_left: 0.0,
            viewport_top: 0.0,
            preserved_scroll_origin: (0.0, 0.0),
            diff_peer_bound: None,
            diff_scroll_request: None,
            insets: EdgeInsets::default(),
            wrap: true,
            scale: 1.0,
            configuration_generation,
            geometry_generation: configuration_generation.0,
            geometry_changes: std::collections::VecDeque::new(),
            default_style: ResolvedTextStyle::default(),
            default_style_is_override: false,
            style_runs: Arc::new(Vec::new()),
            style_runs_are_override: false,
            snapshot: None,
            height_index: ViewHeightIndex::new_estimated(1, DEFAULT_ESTIMATED_HARD_LINE_HEIGHT)
                .expect("the built-in hard-line height estimate is valid"),
            regional_cache: RegionalLayoutCache::default(),
            regional_cache_limits: RegionalLayoutCacheLimits::default(),
            regional_cache_retains_document: false,
            last_error: None,
            active_layout_job: None,
            last_installed_layout_job: None,
            rebased_document_revision: None,
        }
    }

    pub(crate) fn height_index_hard_line_count(&self) -> usize {
        self.height_index.hard_line_count()
    }

    pub(crate) fn is_rebased_to(&self, revision: Revision) -> bool {
        self.rebased_document_revision == Some(revision)
    }

    /// Synchronize indentation summaries and return their expanded dirty range.
    pub(crate) fn synchronize_indent_projection(
        &mut self,
        projection: Arc<crate::document::FormattedDocument>,
    ) -> Range<usize> {
        self.indent_index.as_mut().map_or(0..0, |index| {
            index.synchronize(projection, self.whitespace.tabstop)
        })
    }

    /// Absorb one committed document change without discarding unaffected
    /// exact heights or cached hard-line geometry. Lines before the change
    /// are kept as they are; lines after it are renumbered and their offsets
    /// shifted; lines the transaction may have restyled are dropped. Anything
    /// inconsistent falls back to the complete invalidation.
    pub(crate) fn rebase_document_change(&mut self, change: &DocumentLayoutChange) {
        self.preserved_scroll_origin = (0.0, 0.0);
        let DocumentLayoutChange::Local {
            old_revision,
            new_revision,
            old_hull,
            new_hull,
            old_line_count,
            new_line_count,
            invalidated_lines,
        } = change
        else {
            self.discard_for_document_change();
            return;
        };
        let line_delta = *new_line_count as i128 - *old_line_count as i128;
        let byte_delta = new_hull.end as i128 - old_hull.end as i128;
        let old_invalidated_end = invalidated_lines.end as i128 - line_delta;
        if self.height_index.hard_line_count() != *old_line_count
            || invalidated_lines.start > invalidated_lines.end
            || invalidated_lines.end > *new_line_count
            || old_invalidated_end < invalidated_lines.start as i128
            || old_invalidated_end > *old_line_count as i128
            || new_hull.start != old_hull.start
        {
            self.discard_for_document_change();
            return;
        }
        let old_invalidated = invalidated_lines.start..old_invalidated_end as usize;
        if self
            .height_index
            .splice(old_invalidated.clone(), invalidated_lines.len())
            .is_err()
        {
            self.discard_for_document_change();
            return;
        }
        let shown = self
            .elided
            .rebase(old_invalidated.clone(), invalidated_lines.clone());
        self.show_elided_lines(shown);
        self.diff_margins_current = false;
        let identity_matches = self.regional_cache.identity.is_some_and(|identity| {
            identity.document_revision == *old_revision
                && identity.document_hard_line_count == *old_line_count
        });
        if identity_matches {
            let cache = &mut self.regional_cache;
            let identity = cache.identity.as_mut().expect("checked above");
            identity.document_revision = *new_revision;
            identity.document_hard_line_count = *new_line_count;
            // Drop the invalidated lines and any cached line whose bytes
            // cross the hull. Lines before it are untouched; lines after it
            // record the pending shift in place rather than being re-inserted.
            let mut removed: BTreeSet<usize> = cache
                .lines
                .range(old_invalidated.clone())
                .map(|(index, _)| *index)
                .collect();
            for (index, cached) in cache.lines.range(..old_invalidated.start).rev() {
                if cached.current_range().1 < old_hull.start as i128 {
                    break;
                }
                removed.insert(*index);
            }
            for (index, cached) in cache.lines.range(old_invalidated.end..) {
                if cached.current_range().0 <= old_hull.end as i128 {
                    removed.insert(*index);
                }
            }
            cache.remove_lines(&removed);
            if line_delta == 0 {
                for (_, cached) in cache.lines.range_mut(old_invalidated.end..) {
                    cached.byte_delta += byte_delta;
                    cached.document_revision = Some(*new_revision);
                }
            } else {
                let tail = cache.lines.split_off(&old_invalidated.end);
                for (index, mut cached) in tail {
                    let Some(new_index) = usize::try_from(index as i128 + line_delta).ok() else {
                        cache.remove_accounting(&cached);
                        removed.insert(index);
                        continue;
                    };
                    cached.line_delta += line_delta;
                    cached.byte_delta += byte_delta;
                    cached.document_revision = Some(*new_revision);
                    cache.lines.insert(new_index, cached);
                }
                if let Some(focus) = cache
                    .focus
                    .as_mut()
                    .filter(|focus| **focus >= old_invalidated.end)
                {
                    *focus = usize::try_from(*focus as i128 + line_delta).unwrap_or(0);
                }
            }
        } else {
            self.regional_cache = self.regional_cache.replacement(None);
        }
        self.rebased_document_revision = Some(*new_revision);
    }

    fn discard_for_document_change(&mut self) {
        // Every height becomes an estimate below.
        let _shown = self.elided.clear();
        self.diff_margins_current = false;
        self.invalidate_all_heights();
        self.regional_cache = self.regional_cache.replacement(None);
        self.rebased_document_revision = None;
    }

    /// A rolled-back input may have installed tentative geometry. Retire it
    /// without consulting the provider; the next layout request rebuilds the
    /// required region from the restored document and view settings.
    pub(crate) fn discard_tentative_publication(&mut self) {
        self.snapshot = None;
        self.active_layout_job = None;
        self.discard_for_document_change();
    }

    pub fn resize(&mut self, width: f32, height: f32) {
        let width = finite_nonnegative(width);
        let height = finite_nonnegative(height);
        if self.width != width || self.height != height {
            let width_changed = self.width != width;
            self.width = width;
            self.height = height;
            self.bump_configuration(width_changed);
        }
    }

    /// Search preview may retain old geometry, but cancelling it must never
    /// restore options changed while the prompt was open. Ignore only scroll,
    /// search decorations and disposable cache/job state in this comparison.
    pub(crate) fn same_presentation_configuration(&self, other: &Self) -> bool {
        self.whitespace == other.whitespace
            && self.width == other.width
            && self.height == other.height
            && self.insets == other.insets
            && self.wrap == other.wrap
            && self.scale == other.scale
            && self.default_style == other.default_style
            && self.default_style_is_override == other.default_style_is_override
            && self.style_runs == other.style_runs
            && self.style_runs_are_override == other.style_runs_are_override
            && self.regional_cache_limits == other.regional_cache_limits
    }

    /// Presentation-only style overlays, bound to the exact searched snapshot.
    /// Changing their coverage retires captured layout jobs and regional runs.
    pub(crate) fn set_search_matches(
        &mut self,
        document: DocumentId,
        revision: Revision,
        ranges: Vec<Range<usize>>,
        changes_metrics: bool,
    ) -> bool {
        let next = (!ranges.is_empty()).then_some((document, revision, ranges));
        if self.search_matches == next {
            return false;
        }
        self.search_matches = next;
        self.bump_configuration(changes_metrics);
        true
    }

    /// Install or clear diff mode's presentation. `changed_lines` names the
    /// hard lines whose diff appearance or filler changed, when known; other
    /// cached geometry stays valid. `None` relays out every line.
    pub(crate) fn set_diff_presentation(
        &mut self,
        document: DocumentId,
        revision: Revision,
        presentation: Option<std::sync::Arc<super::style::DiffLayoutInput>>,
        changed_lines: Option<&[Range<usize>]>,
    ) -> bool {
        let next = presentation.map(|input| (document, revision, input));
        if self.diff_presentation == next && (next.is_none() || self.diff_margins_current) {
            return false;
        }
        let previous = std::mem::replace(&mut self.diff_presentation, next);
        // Margins left unapplied while an edit renumbered lines apply again.
        let reestimate = !self.diff_margins_current;
        self.diff_margins_current = self.diff_presentation.is_some();
        self.height_index
            .track_changes(self.diff_presentation.is_some());
        self.apply_diff_row_estimate();
        match changed_lines {
            Some(lines) => {
                // A line whose margin changed keeps what was measured of its
                // text, so diff mode can compare it with its counterpart.
                if let (false, Some((_, _, old)), Some((_, _, new))) =
                    (reestimate, &previous, &self.diff_presentation)
                {
                    let mut index = self.height_index.clone();
                    for (line, delta) in margin_height_changes(old, new, self.scale) {
                        if line < index.hard_line_count() && self.elided.run_at(line).is_none() {
                            let _ = index.adjust_line(line, delta);
                        }
                    }
                    self.height_index = index;
                }
                for lines in lines {
                    self.invalidate_geometry_lines(lines.clone());
                }
                if reestimate {
                    self.restore_diff_heights(None);
                }
                self.bump_configuration(false);
            }
            None => self.bump_configuration(true),
        }
        true
    }

    /// Advance the already installed live overlay through a verified change
    /// within one changed hard line. The transaction invalidated that line's
    /// geometry. All other lines retain their styles and margin ownership.
    pub(crate) fn rebase_diff_line(
        &mut self,
        id: DocumentId,
        change: &DocumentLayoutChange,
        line: Range<usize>,
        spans: Vec<Range<usize>>,
    ) {
        let DocumentLayoutChange::Local {
            old_revision,
            new_revision,
            old_hull,
            new_hull,
            invalidated_lines,
            ..
        } = change
        else {
            return;
        };
        let Some((document, revision, input)) = &mut self.diff_presentation else {
            return;
        };
        if *document != id
            || *revision != *old_revision
            || self.rebased_document_revision != Some(*new_revision)
            || !input.added
            || !input.changes_line_at(line.start)
        {
            return;
        }
        let old_end = line.end - new_hull.len() + old_hull.len();
        Arc::make_mut(input).replace_line_spans(line, old_end, spans);
        *revision = *new_revision;
        self.diff_margins_current = true;
        self.restore_diff_heights(Some(invalidated_lines.clone()));
    }

    /// The lines whose heights changed since the last call, while diff mode
    /// presents this view.
    pub(crate) fn take_height_changes(&mut self) -> super::height_index::HeightChanges {
        self.height_index.take_changes()
    }

    /// The runs of equal height covering `range`, clipped to it.
    pub(crate) fn height_runs(
        &self,
        range: Range<usize>,
    ) -> Result<Vec<(Range<usize>, f64)>, ViewHeightIndexError> {
        self.height_index.runs_in(range)
    }

    /// A diff view estimates a line it has not measured as one default row,
    /// the unit its filler is measured in, so both sides of an aligned pair
    /// agree on a line's position whatever each has measured. Other views
    /// use a fixed estimate.
    fn apply_diff_row_estimate(&mut self) {
        let estimate = self
            .diff_presentation
            .as_ref()
            .map(|(_, _, input)| f64::from(input.row_points * self.scale))
            .filter(|height| height.is_finite() && *height > 0.0)
            .unwrap_or(DEFAULT_ESTIMATED_HARD_LINE_HEIGHT);
        let _ = self.height_index.set_estimated_line_height(estimate);
    }

    /// Search matches and diff presentation current for one snapshot.
    pub(crate) fn presentation_overlays(
        &self,
        document: DocumentId,
        revision: Revision,
    ) -> super::style::PresentationOverlays<'_> {
        super::style::PresentationOverlays {
            search_matches: self.search_matches(document, revision),
            diff: self
                .diff_presentation
                .as_ref()
                .filter(|(id, rev, _)| *id == document && *rev == revision)
                .map(|(_, _, input)| input.as_ref()),
        }
    }

    pub(crate) fn awaits_live_diff(&self, document: DocumentId, revision: Revision) -> bool {
        self.diff_presentation
            .as_ref()
            .is_some_and(|(id, rev, diff)| {
                *id == document && diff.added && (*rev != revision || !self.diff_margins_current)
            })
    }

    pub(crate) fn has_current_diff(&self, document: DocumentId, revision: Revision) -> bool {
        self.diff_margins_current
            && self
                .diff_presentation
                .as_ref()
                .is_some_and(|(id, rev, _)| (*id, *rev) == (document, revision))
    }

    pub(crate) fn search_matches(
        &self,
        document: DocumentId,
        revision: Revision,
    ) -> &[Range<usize>] {
        self.search_matches
            .as_ref()
            .filter(|(id, rev, _)| *id == document && *rev == revision)
            .map_or(&[], |(_, _, ranges)| ranges.as_slice())
    }

    /// Current search coverage with the paragraph style cache, borrowed together.
    pub(crate) fn style_resolution_inputs(
        &mut self,
        document: DocumentId,
        revision: Revision,
    ) -> (
        super::style::PresentationOverlays<'_>,
        &mut super::style::ParagraphStyleCache,
    ) {
        let matches = self
            .search_matches
            .as_ref()
            .filter(|(id, rev, _)| *id == document && *rev == revision)
            .map_or(&[][..], |(_, _, ranges)| ranges.as_slice());
        let diff = self
            .diff_presentation
            .as_ref()
            .filter(|(id, rev, _)| *id == document && *rev == revision)
            .map(|(_, _, input)| input.as_ref());
        (
            super::style::PresentationOverlays {
                search_matches: matches,
                diff,
            },
            &mut self.paragraph_styles,
        )
    }

    /// An internal style has no authored assignment ranges to invalidate.
    /// Retire its captured paint/geometry when its declarations change while
    /// the visible search coverage remains the same.
    pub(crate) fn invalidate_search_style(&mut self, changes_metrics: bool) {
        self.bump_configuration(changes_metrics);
    }

    pub fn whitespace_presentation(&self) -> &WhitespacePresentationOptions {
        &self.whitespace.options
    }

    pub(super) fn initial_wrap_break_state(&self) -> WrapBreakState {
        WrapBreakState::new(self.whitespace.format.is_code())
    }
    pub fn whitespace_tabstop(&self) -> u32 {
        self.whitespace.tabstop
    }
    pub fn set_whitespace_presentation(
        &mut self,
        options: WhitespacePresentationOptions,
        format: crate::document::Format,
        tabstop: u32,
    ) -> Result<(), ListCharsError> {
        options.validate()?;
        if tabstop == 0 || tabstop > 1024 {
            return Err(ListCharsError("tabstop must be between 1 and 1024".into()));
        }
        let next = WhitespaceConfiguration {
            options,
            format,
            tabstop,
        };
        if self.whitespace != next {
            let geometry_changed = self.whitespace.options.align_indents_to_previous_line
                != next.options.align_indents_to_previous_line
                || (next.options.align_indents_to_previous_line
                    && self.whitespace.format.is_code() != next.format.is_code())
                || self.whitespace.basis() != next.basis()
                || self.whitespace.tabstop != next.tabstop
                || (self.wrap
                    && (self.whitespace.format.is_code() != next.format.is_code()
                        || (next.format.is_code()
                            && self.whitespace.options.code_wrapped_line_indent
                                != next.options.code_wrapped_line_indent)));
            if !next.options.align_indents_to_previous_line || !next.format.is_code() {
                self.indent_index = None;
            }
            self.whitespace = next;
            self.bump_configuration(geometry_changed);
        }
        Ok(())
    }
    /// Caller validates that the text tree and positioned snapshot represent
    /// the same document projection. Also usable with an IME overlay snapshot.
    pub fn whitespace_markers(
        &self,
        text: &crate::document::FormattedTextTree,
        snapshot: &LayoutSnapshot,
        viewport: LayoutRect,
    ) -> Vec<WhitespaceMarker> {
        super::whitespace::marker_plan(
            &self.whitespace,
            &mut self.whitespace_bounds.borrow_mut(),
            text,
            snapshot,
            viewport,
            self.wrap,
        )
    }

    pub fn set_insets(&mut self, insets: EdgeInsets) {
        let insets = EdgeInsets {
            top: finite_nonnegative(insets.top),
            left: finite_nonnegative(insets.left),
            bottom: finite_nonnegative(insets.bottom),
            right: finite_nonnegative(insets.right),
        };
        if self.insets != insets {
            self.insets = insets;
            self.bump_configuration(true);
        }
    }

    pub fn set_wrap(&mut self, wrap: bool) {
        if wrap {
            self.viewport_left = 0.0;
        }
        if self.wrap != wrap {
            self.wrap = wrap;
            self.bump_configuration(true);
        }
    }

    pub fn set_scale(&mut self, scale: f32) -> Result<(), LayoutError> {
        if !super::valid_zoom_scale(scale) {
            return Err(LayoutError::InvalidScale);
        }
        if self.scale != scale {
            self.scale = scale;
            self.apply_diff_row_estimate();
            self.bump_configuration(true);
        }
        Ok(())
    }

    pub fn set_default_style(&mut self, style: ResolvedTextStyle) -> Result<(), LayoutError> {
        if !style.is_valid() {
            return Err(LayoutError::InvalidStyle);
        }
        let style = style.with_implicit_kerning();
        if !self.default_style_is_override || self.default_style != style {
            self.default_style = style;
            self.default_style_is_override = true;
            self.bump_configuration(true);
        }
        Ok(())
    }

    /// Resume using the formatted document's resolved default character style.
    pub fn clear_default_style_override(&mut self) {
        if self.default_style_is_override {
            self.default_style_is_override = false;
            self.bump_configuration(true);
        }
    }

    pub fn set_style_runs(&mut self, style_runs: Vec<ShapeStyleRun>) -> Result<(), LayoutError> {
        validate_style_runs_structure(&style_runs)?;
        let style_runs = style_runs
            .into_iter()
            .map(|run| ShapeStyleRun {
                style: run.style.with_implicit_kerning(),
                ..run
            })
            .collect::<Vec<_>>();
        if !self.style_runs_are_override || self.style_runs.as_ref() != &style_runs {
            self.style_runs = Arc::new(style_runs);
            self.style_runs_are_override = true;
            self.bump_configuration(true);
        }
        Ok(())
    }

    pub fn width(&self) -> f32 {
        self.width
    }

    pub fn height(&self) -> f32 {
        self.height
    }

    /// Shared reveal policy also used when preparing a relative long-line slice.
    pub(crate) fn reveal_viewport_top(&self, row: &VisualRow, current: f32) -> f32 {
        super::scroll::reveal_viewport_top(row, current, self.height, self.insets)
    }

    /// Fit a complete changed area when possible, retaining the caret-only
    /// origin for changes taller than the viewport.
    pub(crate) fn reveal_fitting_vertical_bounds(&self, bounds: std::ops::Range<f32>) -> f32 {
        if bounds.end - bounds.start > self.height {
            return self.viewport_top;
        }
        let visible = super::scroll::reveal_vertical_range(
            self.height,
            self.insets,
            bounds.end - bounds.start,
        );
        self.viewport_top
            .max(bounds.end - visible.end)
            .min(bounds.start - visible.start)
    }

    pub(crate) fn reveal_viewport_left(&self, bounds: std::ops::Range<f32>, start: f32) -> f32 {
        super::scroll::reveal_viewport_left(
            bounds,
            start,
            self.viewport_left,
            self.width,
            self.insets,
        )
    }

    pub(crate) fn reveal_search_viewport_left(
        &self,
        bounds: std::ops::Range<f32>,
        cursor: f32,
        right_to_left: bool,
        complete: bool,
    ) -> f32 {
        super::scroll::reveal_search_viewport_left(
            bounds,
            cursor,
            self.width,
            right_to_left,
            complete,
        )
    }

    /// Horizontal presentation offset in document layout coordinates.
    /// Immutable row, caret, selection, and hit-test geometry never includes
    /// this offset. Frontends translate between viewport and document x by
    /// applying it at presentation time.
    pub fn viewport_left(&self) -> f32 {
        self.viewport_left
    }

    /// Set the horizontal presentation offset. Non-finite values are rejected
    /// without changing state, negative values clamp to zero, and the exact width
    /// of the currently visible rows supplies the upper clamp.
    ///
    /// When visible coverage is incomplete or stale there is no honest
    /// upper bound, so the non-negative request is retained until exact layout
    /// becomes available.
    pub fn set_viewport_left(&mut self, left: f32) -> Result<(), LayoutError> {
        if !left.is_finite() {
            return Err(LayoutError::InvalidGeometry);
        }
        if left <= 0.0
            || self
                .visible_content_width()
                .is_some_and(|(width, exact)| exact && left <= (width - self.width).max(0.0))
        {
            self.preserved_scroll_origin.0 = 0.0;
        }
        self.viewport_left = self.clamp_viewport_left(left);
        Ok(())
    }

    /// Exact maximum horizontal offset for rows intersecting this viewport.
    /// A partial document snapshot is sufficient when it covers the viewport;
    /// distant rows and estimated document height cannot enlarge this range.
    pub fn maximum_viewport_left(&self) -> Option<f32> {
        self.visible_content_width()
            .filter(|(_, exact)| *exact)
            .map(|(width, _)| {
                (width - self.width)
                    .max(0.0)
                    .max(self.preserved_scroll_origin.0)
            })
    }

    /// Current visible lower bound when coverage is incomplete. Never derives
    /// a horizontal extent from rows outside the current vertical viewport.
    pub fn estimated_maximum_viewport_left(&self) -> f32 {
        self.visible_content_width()
            .map_or(self.viewport_left, |(width, _)| {
                (width - self.width).max(0.0)
            })
            .max(self.preserved_scroll_origin.0)
    }

    fn visible_content_width(&self) -> Option<(f32, bool)> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.configuration_generation != self.configuration_generation {
            return None;
        }
        let top = self.viewport_top;
        let bottom = top + self.height;
        let mut width = self.width;
        snapshot.row_intervals.intersecting(top, bottom, |index| {
            width = width.max(snapshot.row_content_widths[index])
        });
        let exact = snapshot.missing_viewport_edges(top, self.height) == (false, false);
        Some((width, exact))
    }

    /// Vertical scroll position in the unpaginated layout coordinate space.
    /// Scrolling does not change the immutable layout snapshot identity.
    pub fn viewport_top(&self) -> f32 {
        self.viewport_top
    }

    pub(crate) fn own_vertical_bound(&self) -> VerticalScrollBound {
        let snapshot = self
            .snapshot
            .as_ref()
            .filter(|s| s.configuration_generation == self.configuration_generation);
        let exact = snapshot.and_then(|s| s.maximum_viewport_top(self.height));
        let maximum = exact.unwrap_or_else(|| {
            snapshot.map_or(self.viewport_top, |s| {
                s.estimated_maximum_viewport_top(self.height)
            })
        });
        VerticalScrollBound {
            maximum: maximum.max(self.preserved_scroll_origin.1),
            exact: exact.is_some(),
        }
    }

    pub(crate) fn set_diff_peer_bound(&mut self, bound: Option<VerticalScrollBound>) {
        let leaving = self.diff_peer_bound.is_some() && bound.is_none();
        self.diff_peer_bound = bound;
        if bound.is_none() {
            self.diff_scroll_request = None;
        }
        if leaving {
            self.viewport_top = self.clamp_viewport_top(self.viewport_top);
        }
    }

    pub(crate) fn has_shared_scroll_range(&self) -> bool {
        self.diff_peer_bound.is_some()
    }

    fn vertical_bound(&self) -> VerticalScrollBound {
        let own = self.own_vertical_bound();
        self.diff_peer_bound
            .map_or(own, |peer| VerticalScrollBound {
                maximum: own.maximum.max(peer.maximum),
                exact: own.exact && peer.exact,
            })
    }

    pub fn maximum_viewport_top(&self) -> Option<f32> {
        let bound = self.vertical_bound();
        bound.exact.then_some(bound.maximum)
    }

    pub fn estimated_maximum_viewport_top(&self) -> f32 {
        self.vertical_bound().maximum
    }

    pub fn set_viewport_top(&mut self, top: f32) -> Result<(), LayoutError> {
        if !top.is_finite() {
            return Err(LayoutError::InvalidGeometry);
        }
        if top <= 0.0
            || self
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.maximum_viewport_top(self.height))
                .is_some_and(|maximum| top <= maximum)
        {
            self.preserved_scroll_origin.1 = 0.0;
        }
        self.viewport_top = self.clamp_viewport_top(top);
        self.viewport_left = self.clamp_viewport_left(self.viewport_left);
        Ok(())
    }

    /// Retain the previous origin through a formatting-only content shrink.
    /// Blank space after a proven document end is covered without fake rows.
    pub(crate) fn retain_viewport_origin(
        &mut self,
        left: f32,
        top: f32,
    ) -> Result<(), LayoutError> {
        if !left.is_finite() || !top.is_finite() {
            return Err(LayoutError::InvalidGeometry);
        }
        let snapshot = self.snapshot.as_ref().ok_or(LayoutError::NoRows)?;
        if snapshot.configuration_generation != self.configuration_generation
            || snapshot.missing_viewport_edges(top.max(0.0), self.height) != (false, false)
        {
            return Err(LayoutError::OutsideMaterializedCoverage);
        }
        self.preserved_scroll_origin = (left.max(0.0), top.max(0.0));
        self.viewport_left = left.max(0.0);
        self.viewport_top = top.max(0.0);
        Ok(())
    }

    pub fn usable_width(&self) -> f32 {
        (self.width - self.insets.left - self.insets.right).max(0.0)
    }

    pub fn wrap(&self) -> bool {
        self.wrap
    }

    /// View-local magnification applied during shaping and layout. Document
    /// style distances remain expressed in unscaled layout units; the scale is
    /// an independent presentation input and therefore part of the immutable
    /// layout configuration identity.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn configuration_generation(&self) -> ViewConfigurationGeneration {
        self.configuration_generation
    }

    pub(crate) fn geometry_generation(&self) -> u64 {
        self.geometry_generation
    }

    fn advance_geometry(&mut self, lines: Option<Range<usize>>) {
        // A configuration stamp belongs to one view. Remember the predecessor
        // explicitly since other views can allocate intervening stamps.
        let previous = self.geometry_generation;
        self.geometry_generation = self.configuration_generation.0;
        self.geometry_changes.push_back((previous, lines));
        while self.geometry_changes.len() > MAX_GEOMETRY_CHANGES {
            self.geometry_changes.pop_front();
        }
    }

    /// Whether geometry computed at `generation` for `lines` is still exact:
    /// every later change was confined to other lines. Changes older than the
    /// retained record count as affecting every line.
    pub(crate) fn geometry_unchanged_since(&self, generation: u64, lines: &Range<usize>) -> bool {
        if generation == self.geometry_generation {
            return true;
        }
        let Some(start) = self
            .geometry_changes
            .iter()
            .rposition(|(old, _)| *old == generation)
        else {
            return false;
        };
        self.geometry_changes.range(start..).all(|(_, changed)| {
            changed
                .as_ref()
                .is_some_and(|changed| changed.end <= lines.start || lines.end <= changed.start)
        })
    }

    pub fn snapshot(&self) -> Option<&LayoutSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn last_error(&self) -> Option<&LayoutError> {
        self.last_error.as_ref()
    }

    /// Retain a synchronous presentation failure without disturbing the last
    /// immutable snapshot. Coordinator/model publication has already
    /// completed when this is used after an edit.
    pub(crate) fn record_error(&mut self, error: LayoutError) {
        self.last_error = Some(error);
    }

    /// The current exact or estimated height of the unpaginated content.
    /// Certainty is false whenever any hard line still needs layout for this
    /// view configuration.
    pub fn content_height(&self) -> HeightMeasurement {
        self.height_index.total_extent()
    }

    /// Height of hard lines `[0, hard_line_end)` in the current view.
    pub fn hard_line_prefix_height(
        &self,
        hard_line_end: usize,
    ) -> Result<HeightMeasurement, ViewHeightIndexError> {
        self.height_index.prefix_height(hard_line_end)
    }

    /// Height and certainty of an ordered half-open hard-line range.
    pub fn hard_line_range_height(
        &self,
        range: Range<usize>,
    ) -> Result<HeightMeasurement, ViewHeightIndexError> {
        self.height_index.range_height(range)
    }

    /// Locate the hard line whose indexed vertical band contains `y`.
    pub fn hard_line_at_y(
        &self,
        y: f64,
    ) -> Result<Option<HardLineHeightHit>, ViewHeightIndexError> {
        self.height_index.hard_line_at_y(y)
    }

    pub(crate) fn first_line_reaching_y(
        &self,
        y: f64,
    ) -> Result<Option<usize>, ViewHeightIndexError> {
        self.height_index.first_line_reaching_y(y)
    }

    /// Constant-time structural diagnostics, primarily useful for schedulers
    /// and tests that must verify the estimate remains compact.
    pub fn height_index_statistics(&self) -> ViewHeightIndexStatistics {
        self.height_index.statistics()
    }

    /// Compact summary of bounded hard-line results installed independently
    /// from the current full or partial visible snapshot.
    pub fn regional_cache_statistics(&self) -> RegionalLayoutCacheStatistics {
        let mut contiguous_region_count = 0usize;
        let mut previous = None;
        let mut visual_row_count = 0usize;
        for (hard_line, cached) in &self.regional_cache.lines {
            if previous.is_none_or(|value| *hard_line != value + 1) {
                contiguous_region_count += 1;
            }
            previous = Some(*hard_line);
            visual_row_count += cached.line.rows.len();
        }
        RegionalLayoutCacheStatistics {
            hard_line_count: self.regional_cache.lines.len(),
            contiguous_region_count,
            visual_row_count,
            estimated_bytes: self.regional_cache.estimated_bytes,
            eviction_count: self.regional_cache.eviction_count,
        }
    }

    /// Whether the cache's running accounting agrees with its entries, and
    /// every entry's pending shift is well formed.
    #[cfg(test)]
    pub(crate) fn regional_cache_is_consistent(&self) -> bool {
        let cache = &self.regional_cache;
        let bytes = cache
            .lines
            .values()
            .map(|cached| estimated_regional_line_bytes(&cached.line))
            .sum::<usize>();
        let rows = cache
            .lines
            .values()
            .map(|cached| cached.line.rows.len())
            .sum::<usize>();
        bytes == cache.estimated_bytes
            && rows == cache.visual_row_count
            && cache.lines.iter().all(|(index, cached)| {
                cached.line.hard_line_index as i128 + cached.line_delta == *index as i128
            })
    }

    pub fn regional_cache_limits(&self) -> RegionalLayoutCacheLimits {
        self.regional_cache_limits
    }

    /// Update regional-cache budgets and synchronously evict the oldest
    /// installed entries until all three bounds are satisfied. The immutable
    /// viewport snapshot and height index remain installed and exact.
    pub fn set_regional_cache_limits(&mut self, limits: RegionalLayoutCacheLimits) {
        self.regional_cache_limits = limits;
        self.regional_cache
            .enforce_limits(self.effective_regional_cache_limits());
    }

    /// Retain every hard line (bounded only by a byte guard) instead of
    /// evicting by distance from the viewport. A zero limit still disables
    /// retention entirely.
    pub fn set_regional_cache_retains_document(&mut self, retains: bool) {
        if self.regional_cache_retains_document == retains {
            return;
        }
        self.regional_cache_retains_document = retains;
        self.regional_cache
            .enforce_limits(self.effective_regional_cache_limits());
    }

    pub fn regional_cache_retains_document(&self) -> bool {
        self.regional_cache_retains_document
    }

    pub(crate) fn effective_regional_cache_limits(&self) -> RegionalLayoutCacheLimits {
        let limits = self.regional_cache_limits;
        let disabled = limits.max_hard_lines == 0
            || limits.max_visual_rows == 0
            || limits.max_estimated_bytes == 0;
        if !self.regional_cache_retains_document || disabled {
            return limits;
        }
        RegionalLayoutCacheLimits {
            max_hard_lines: usize::MAX,
            max_visual_rows: usize::MAX,
            max_estimated_bytes: limits
                .max_estimated_bytes
                .max(RETAINED_REGIONAL_CACHE_ESTIMATED_BYTES),
        }
    }

    /// Hard lines with complete cached geometry.
    /// Lines with cached geometry, counting hidden lines as cached.
    pub(crate) fn regional_cached_line_count(&self) -> usize {
        let hidden: usize = self.elided.runs().iter().map(Range::len).sum();
        let cached_hidden: usize = self
            .elided
            .runs()
            .iter()
            .map(|run| self.regional_cache.lines.range(run.clone()).count())
            .sum();
        self.regional_cache.lines.len() - cached_hidden + hidden
    }

    /// Whether `hard_line` has complete cached geometry. A pending rebase
    /// shift still counts: it is applied on the next hit. A hidden line needs
    /// no geometry.
    pub(crate) fn regional_line_is_cached(&self, hard_line: usize) -> bool {
        self.regional_cache.lines.contains_key(&hard_line)
            || self.elided.run_at(hard_line).is_some()
    }

    /// Whether `hard_line` is retained whole with exact geometry for these
    /// identities in a pre-rendered document. Visible layout reuses such a
    /// line, even a giant one, instead of shaping resumable slices; the
    /// document's size bounds it.
    pub(crate) fn regional_line_prepared_whole(
        &self,
        document_id: DocumentId,
        document_revision: Revision,
        requirements: super::jobs::LayoutProviderRequirements,
        document_hard_line_count: usize,
        hard_line: usize,
    ) -> bool {
        let identity = RegionalCacheIdentity {
            document_id,
            document_revision,
            configuration_generation: self.configuration_generation,
            measurement_environment_id: requirements.measurement_environment_id,
            metrics_generation: requirements.metrics_generation,
            document_hard_line_count,
        };
        self.regional_cache_retains_document
            && self.regional_cache.identity == Some(identity)
            && self
                .regional_cache
                .lines
                .get(&hard_line)
                .is_some_and(|cached| {
                    cached.line.height_is_exact
                        && cached.line.text_coverage == cached.line.hard_line_range
                        && (!cached.is_shifted() || cached.document_revision.is_some())
                })
    }

    pub(crate) fn regional_cache_identity_matches(
        &self,
        document_id: DocumentId,
        document_revision: Revision,
        document_hard_line_count: usize,
    ) -> bool {
        self.regional_cache.identity.is_some_and(|identity| {
            identity.document_id == document_id
                && identity.document_revision == document_revision
                && identity.configuration_generation == self.configuration_generation
                && identity.document_hard_line_count == document_hard_line_count
        })
    }

    /// First hard line in `range`, scanning forward or backward, without
    /// cached geometry. Iterates only cached keys.
    /// Hidden collapsed-context lines need no geometry and count as cached;
    /// each run is skipped whole.
    pub(crate) fn first_uncached_regional_line(
        &self,
        mut range: Range<usize>,
        forward: bool,
    ) -> Option<usize> {
        loop {
            let line = self.first_uncached_unhidden_line(range.clone(), forward)?;
            let Some(run) = self.elided.run_at(line) else {
                return Some(line);
            };
            if forward {
                range.start = run.end.max(range.start);
            } else {
                range.end = run.start.min(range.end);
            }
            if range.is_empty() {
                return None;
            }
        }
    }

    fn first_uncached_unhidden_line(&self, range: Range<usize>, forward: bool) -> Option<usize> {
        if range.is_empty() {
            return None;
        }
        let cache = &self.regional_cache;
        if forward {
            let mut expected = range.start;
            for index in cache.lines.range(range.clone()).map(|(index, _)| *index) {
                if index != expected {
                    return Some(expected);
                }
                expected += 1;
            }
            (expected < range.end).then_some(expected)
        } else {
            let mut expected = range.end - 1;
            for index in cache
                .lines
                .range(range.clone())
                .rev()
                .map(|(index, _)| *index)
            {
                if index != expected {
                    return Some(expected);
                }
                if expected == range.start {
                    return None;
                }
                expected -= 1;
            }
            Some(expected)
        }
    }

    /// Usage relative to the effective budget, as the largest fraction of
    /// any dimension.
    pub(crate) fn regional_cache_usage(&self) -> f64 {
        let limits = self.effective_regional_cache_limits();
        let cache = &self.regional_cache;
        let ratio = |used: usize, limit: usize| {
            if limit == 0 {
                f64::INFINITY
            } else {
                used as f64 / limit as f64
            }
        };
        ratio(cache.lines.len(), limits.max_hard_lines)
            .max(ratio(cache.visual_row_count, limits.max_visual_rows))
            .max(ratio(cache.estimated_bytes, limits.max_estimated_bytes))
    }

    /// Discard cached lines outside `keep`, farthest first, until usage is at
    /// most `fraction`. Lines inside `keep` are never discarded here.
    pub(crate) fn evict_regional_lines_outside(&mut self, keep: Range<usize>, fraction: f64) {
        let limits = self.effective_regional_cache_limits();
        self.regional_cache.evict_outside(&keep, limits, fraction);
    }

    /// Inspect one exact cached hard-line layout without materializing the
    /// rest of the document.
    pub fn regional_hard_line_layout(&self, hard_line: usize) -> Option<&RegionalHardLineLayout> {
        // A pending shift is resolved only by a layout hit; an inspection
        // must not return geometry in stale coordinates.
        self.regional_cache
            .lines
            .get(&hard_line)
            .filter(|cached| !cached.is_shifted())
            .map(|cached| cached.line.as_ref())
    }

    pub(super) fn capture_regional_cache_hits(
        &self,
        document_id: DocumentId,
        document_revision: Revision,
        measurement_environment_id: MeasurementEnvironmentId,
        metrics_generation: MetricsGeneration,
        document_hard_line_count: usize,
        range: Range<usize>,
    ) -> BTreeMap<usize, Arc<RegionalHardLineLayout>> {
        let identity = RegionalCacheIdentity {
            document_id,
            document_revision,
            measurement_environment_id,
            metrics_generation,
            configuration_generation: self.configuration_generation,
            document_hard_line_count,
        };
        if self.regional_cache.identity != Some(identity) {
            return BTreeMap::new();
        }
        self.regional_cache
            .lines
            .range(range)
            .filter(|(_, cached)| {
                cached.line.height_is_exact
                    && cached.line.text_coverage == cached.line.hard_line_range
            })
            .filter_map(|(index, cached)| Some((*index, cached.materialize()?)))
            .collect()
    }

    /// Ordered compact ranges currently represented by regional cache entries.
    pub fn regional_cached_ranges(&self) -> Vec<Range<usize>> {
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for hard_line in self.regional_cache.lines.keys().copied() {
            if let Some(last) = ranges.last_mut() {
                if last.end == hard_line {
                    last.end += 1;
                    continue;
                }
            }
            ranges.push(hard_line..hard_line + 1);
        }
        ranges
    }

    /// Invalidate heights when the frontend's font resolver or measurement
    /// environment advances to a new generation. The installed immutable
    /// snapshot remains available while its replacement is computed, but its
    /// heights are no longer advertised as exact for the new environment.
    pub fn invalidate_text_metrics(&mut self) {
        self.height_index
            .invalidate_retaining_estimates(0..self.height_index.hard_line_count())
            .expect("retiring certainty preserves valid measurements");
        self.restore_diff_heights(None);
        self.regional_cache = self.regional_cache.replacement(None);
    }

    /// Resource publication retires every old-generation render handle. Keep
    /// learned numeric extents so discovering one image cannot collapse all
    /// offscreen image rows to a generic text-line estimate. The global provider
    /// generation cannot prove individual image dependencies unchanged, so size
    /// changes retire certainty until each requested region is measured again.
    pub(crate) fn invalidate_image_metrics(
        &mut self,
        environment: MeasurementEnvironmentId,
        generation: MetricsGeneration,
        geometry_changed: bool,
    ) {
        let identity = self.regional_cache.identity.or_else(|| {
            self.snapshot
                .as_ref()
                .map(|snapshot| RegionalCacheIdentity {
                    document_id: snapshot.document_id,
                    document_revision: snapshot.document_revision,
                    configuration_generation: snapshot.configuration_generation,
                    measurement_environment_id: snapshot.measurement_environment_id,
                    metrics_generation: snapshot.metrics_generation,
                    document_hard_line_count: snapshot_hard_line_count(snapshot),
                })
        });
        if geometry_changed
            || identity.is_some_and(|identity| identity.measurement_environment_id != environment)
        {
            self.height_index
                .invalidate_retaining_estimates(0..self.height_index.hard_line_count())
                .expect("retiring certainty preserves valid measurements");
            self.restore_diff_heights(None);
        }
        self.regional_cache = self
            .regional_cache
            .replacement(identity.map(|mut identity| {
                identity.measurement_environment_id = environment;
                identity.metrics_generation = generation;
                identity
            }));
    }

    pub(crate) fn height_metrics_match(
        &self,
        environment: MeasurementEnvironmentId,
        generation: MetricsGeneration,
    ) -> bool {
        self.regional_cache.identity.is_some_and(|identity| {
            identity.measurement_environment_id == environment
                && identity.metrics_generation == generation
        })
    }

    /// A syntax/settings presentation revision is independent of text. Retain
    /// immutable old geometry until replacement; generation rejects stale jobs.
    /// Metrics changed only within `lines`: their cached geometry is dropped
    /// and their heights become estimates retaining the measured values, so a
    /// style that keeps line heights cannot move the scroll extent. Every other
    /// line is retained as for a paint-only publication.
    pub(crate) fn invalidate_syntax_presentation_lines(
        &mut self,
        lines: Range<usize>,
    ) -> Option<Range<usize>> {
        let lines = if self.whitespace.options.align_indents_to_previous_line
            && self.whitespace.format.is_code()
        {
            lines.start
                ..self
                    .indent_index
                    .as_ref()
                    .map_or(lines.end, |index| index.dependent_end(&lines))
        } else {
            lines
        };
        self.invalidate_geometry_lines(lines.clone())
            .then_some(lines)
    }

    /// Invalidate an already expanded dependency range. Callers that have
    /// proved a geometry barrier must not expand the same dependency twice.
    pub(crate) fn invalidate_geometry_lines(&mut self, lines: Range<usize>) -> bool {
        let count = self.height_index.hard_line_count();
        let lines = lines.start.min(count)..lines.end.min(count);
        if self
            .height_index
            .invalidate_retaining_estimates(lines.clone())
            .is_err()
        {
            self.bump_configuration(true);
            return false;
        }
        self.restore_diff_heights(Some(lines.clone()));
        self.invalidate_syntax_presentation(false);
        // Results computed before this publication may hold the old metrics.
        self.advance_geometry(Some(lines.clone()));
        self.regional_cache.remove_range(lines);
        true
    }

    /// A local Code publication retires the old configuration even when the
    /// displayed rows survive. Keep their layout revision only if every row,
    /// including overscan and indent dependencies, still has the same geometry.
    pub(crate) fn refresh_code_snapshot(
        &mut self,
        document: &Document,
        previous: ViewConfigurationGeneration,
        replaced: &[Range<usize>],
        invalidated: Range<usize>,
    ) -> bool {
        let Some(snapshot) = &self.snapshot else {
            return false;
        };
        if snapshot.configuration_generation != previous
            || snapshot.rows.is_empty()
            || snapshot
                .rows
                .iter()
                .any(|row| invalidated.contains(&row.hard_line_index))
        {
            return false;
        }
        // Invalidated heights retain their estimates, except for diff bands.
        // Refuse a moved origin or extent. Only exactness may have changed.
        let mut exact = None;
        if !invalidated.is_empty() {
            let LayoutCoverage::PartialHardLines {
                hard_lines,
                vertical_range,
                ..
            } = &snapshot.coverage
            else {
                return false;
            };
            let Ok(prefix) = self.height_index.prefix_height(hard_lines.start) else {
                return false;
            };
            let total = self.height_index.total_extent();
            if prefix.height() as f32 != vertical_range.start
                || total.height() as f32 != snapshot.total_height
            {
                return false;
            }
            exact = Some((prefix.is_exact(), total.is_exact()));
        }
        let touches_paint = replaced.iter().any(|range| {
            snapshot.rows.iter().any(|row| {
                row.hard_line_range.start < range.end && range.start < row.hard_line_range.end
            })
        });
        let paint = if touches_paint {
            // Resolve only contiguous shown lines. Never walk a collapsed
            // diff gap or ask for an entire giant line to recolor a slice.
            let mut runs = Vec::new();
            let mut rows = snapshot.rows.as_slice();
            let mut remaining = super::jobs::MAX_LONG_LINE_LAYOUT_SLICE_BYTES;
            while let Some(first) = rows.first() {
                let mut count = 1;
                while count < rows.len()
                    && rows[count].hard_line_index <= rows[count - 1].hard_line_index + 1
                {
                    count += 1;
                }
                let range = first.hard_line_range.start..rows[count - 1].hard_line_range.end;
                if range.len() > remaining {
                    return false;
                }
                remaining -= range.len();
                let Ok(mut styles) = DocumentLayoutStyles::resolve_region_for_presentation(
                    document.projection(),
                    range,
                    self.presentation_overlays(document.id(), document.revision()),
                    document.format(),
                ) else {
                    return false;
                };
                if styles.default_paint != snapshot.default_paint
                    || Some(styles.style_sheet_revision) != snapshot.document_style_revision
                {
                    return false;
                }
                normalize_search_paint(
                    &mut styles.paint_runs,
                    &styles.default_paint,
                    rows[..count]
                        .iter()
                        .flat_map(|row| &row.clusters)
                        .map(|cluster| &cluster.text_range),
                    styles.search_paint_overlay.as_ref(),
                );
                runs.extend(styles.paint_runs);
                rows = &rows[count..];
            }
            Some(runs)
        } else {
            None
        };
        let snapshot = self.snapshot.as_mut().unwrap();
        if let Some(runs) = paint {
            snapshot.paint_runs = runs;
        }
        if let Some((prefix, total)) = exact {
            if let LayoutCoverage::PartialHardLines {
                prefix_is_exact, ..
            } = &mut snapshot.coverage
            {
                *prefix_is_exact = prefix;
            }
            snapshot.total_height_is_exact = total;
        }
        snapshot.configuration_generation = self.configuration_generation;
        true
    }

    pub fn invalidate_syntax_presentation(&mut self, metrics_changed: bool) {
        // A paint-only publication changes no geometry. Paint is resolved when
        // a viewport is assembled, and cached hard lines carry their shaping
        // inputs, so a line whose shaping did change is re-laid on its next hit.
        self.bump_configuration(metrics_changed);
    }

    /// Prepare the compact height index for a newly observed document shape
    /// before a regional request chooses its y-derived hard-line interval.
    /// Existing estimates are retained; exact entries are invalidated when
    /// they belong to an older document revision.
    pub(crate) fn synchronize_document_hard_line_count(
        &mut self,
        hard_line_count: usize,
        invalidate_exact: bool,
    ) -> Result<(), ViewHeightIndexError> {
        let count_changed = self.height_index.hard_line_count() != hard_line_count;
        reconcile_height_index_count(&mut self.height_index, hard_line_count)?;
        if invalidate_exact || count_changed {
            // Without a local rebase the runs no longer name the same lines.
            let shown = self.elided.clear();
            self.show_elided_lines(shown);
            self.diff_margins_current = false;
        }
        if invalidate_exact {
            self.invalidate_all_heights();
            self.regional_cache = self.regional_cache.replacement(None);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn capture_for_layout_job(&self) -> LayoutJobViewConfiguration {
        let style_runs = if self.style_runs_are_override {
            self.style_runs.as_ref().clone()
        } else {
            Vec::new()
        };
        self.capture_layout_job_with_style_runs(style_runs)
    }

    fn capture_layout_job_with_style_runs(
        &self,
        style_runs: Vec<ShapeStyleRun>,
    ) -> LayoutJobViewConfiguration {
        LayoutJobViewConfiguration {
            cached_lines: BTreeMap::new(),
            default_font_metrics: None,
            whitespace: self.whitespace.clone(),
            alignment_style_runs: (self.style_runs_are_override
                && self.whitespace.options.align_indents_to_previous_line)
                .then(|| self.style_runs.clone()),
            width: self.width,
            height: self.height,
            viewport_left: self.viewport_left,
            horizontal_focus_offset: None,
            horizontal_anchor_offset: None,
            complete_horizontal_geometry: false,
            complete_table_columns: false,
            horizontal_desired_x: None,
            regional_viewport_top: 0.0,
            insets: self.insets,
            wrap: self.wrap,
            scale: self.scale,
            configuration_generation: self.configuration_generation,
            geometry_generation: self.geometry_generation,
            default_style: self.default_style.clone(),
            default_style_is_override: self.default_style_is_override,
            style_runs,
            style_runs_are_override: self.style_runs_are_override,
        }
    }

    pub(crate) fn capture_for_regional_layout_job(
        &self,
        text: Range<usize>,
    ) -> LayoutJobViewConfiguration {
        let style_runs = if self.style_runs_are_override {
            self.style_runs
                .iter()
                .filter(|run| run.text_range.start < text.end && text.start < run.text_range.end)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        self.capture_layout_job_with_style_runs(style_runs)
    }

    pub(crate) fn begin_layout_job(&mut self, job_id: LayoutJobId) -> bool {
        let newest = self
            .active_layout_job
            .into_iter()
            .chain(self.last_installed_layout_job)
            .max();
        if newest.is_some_and(|current| job_id <= current) {
            return false;
        }
        self.active_layout_job = Some(job_id);
        true
    }

    pub(crate) fn active_layout_job(&self) -> Option<LayoutJobId> {
        self.active_layout_job
    }

    pub(crate) fn last_installed_layout_job(&self) -> Option<LayoutJobId> {
        self.last_installed_layout_job
    }

    /// Speculation populates the geometry cache and publishes its exact
    /// heights, so the scroll extent converges before the lines are visible.
    /// It does not rebind the visible snapshot; the coordinator realigns that
    /// snapshot so its text keeps its screen position.
    pub(crate) fn cache_layout_job_region(
        &mut self,
        region: RegionalLayoutSnapshot,
    ) -> Result<LayoutRevision, LayoutError> {
        let prepared = self.prepare_layout_job_region(region)?;
        self.commit_regional_cache(&prepared, false);
        self.height_index = prepared.height_index;
        // Foreground job ordering is independent of speculative completion.
        Ok(prepared.installed_revision)
    }

    /// Speculative installation can make heights outside the visible snapshot
    /// exact. Keep its text at the same screen position by translating it, and
    /// publish the new extent, under a new revision. Returns whether the
    /// visible snapshot or viewport changed.
    pub(crate) fn realign_snapshot_with_heights(&mut self) -> Result<bool, LayoutError> {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return Ok(false);
        };
        let LayoutCoverage::PartialHardLines {
            hard_lines,
            text_ranges,
            prefix_is_exact,
            ..
        } = &snapshot.coverage
        else {
            return Ok(false);
        };
        let matches = self.regional_cache.identity.is_some_and(|identity| {
            identity.document_id == snapshot.document_id
                && identity.document_revision == snapshot.document_revision
                && identity.configuration_generation == snapshot.configuration_generation
                && identity.measurement_environment_id == snapshot.measurement_environment_id
                && identity.metrics_generation == snapshot.metrics_generation
                && identity.document_hard_line_count == snapshot_hard_line_count(snapshot)
        });
        // A long-line continuation starts inside its hard line; its prefix
        // cannot be translated exactly (see the visible refinement path).
        if !matches
            || snapshot
                .rows
                .first()
                .is_some_and(|row| text_ranges.first() != Some(&row.hard_line_range))
        {
            return Ok(false);
        }
        let prefix = self.height_index.prefix_height(hard_lines.start)?;
        let total = self.height_index.total_extent();
        let start = snapshot
            .coverage
            .vertical_range()
            .expect("partial coverage always has a vertical range")
            .start;
        let delta = height_as_layout_unit(prefix.height())? - start;
        if delta == 0.0
            && prefix.is_exact() == *prefix_is_exact
            && height_as_layout_unit(total.height())? == snapshot.total_height
            && total.is_exact() == snapshot.total_height_is_exact
        {
            return Ok(false);
        }
        let revision = LayoutRevision::allocate()?;
        let refreshed = translate_partial_snapshot(snapshot, &self.height_index, revision)?;
        self.snapshot = Some(refreshed);
        self.viewport_top = self.clamp_viewport_top(self.viewport_top + delta);
        Ok(true)
    }

    pub(crate) fn publish_layout_job_region(
        &mut self,
        job_id: LayoutJobId,
        region: RegionalLayoutSnapshot,
    ) -> Result<LayoutRevision, LayoutError> {
        let changed_range = region.hard_lines.clone();
        let prepared = self.prepare_layout_job_region(region)?;
        let previous_coverage_start = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.coverage.vertical_range())
            .map(|range| range.start);
        let next_snapshot = refresh_partial_snapshot_after_height_change(
            self.snapshot.as_ref(),
            &prepared.region,
            &prepared.height_index,
            changed_range,
            prepared.installed_revision,
        )?;
        let next_coverage_start = next_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.coverage.vertical_range())
            .map(|range| range.start);
        let adjusted_viewport_top = match (previous_coverage_start, next_coverage_start) {
            (Some(previous), Some(next)) => self.viewport_top + (next - previous),
            _ => self.viewport_top,
        };

        self.commit_regional_cache(&prepared, true);
        self.snapshot = next_snapshot;
        self.height_index = prepared.height_index;
        self.viewport_top = self.clamp_viewport_top(adjusted_viewport_top);
        self.viewport_left = self.clamp_viewport_left(self.viewport_left);
        self.last_error = None;
        self.active_layout_job = None;
        self.last_installed_layout_job = Some(job_id);
        Ok(prepared.installed_revision)
    }

    pub(crate) fn publish_layout_job_viewport(
        &mut self,
        job_id: LayoutJobId,
        region: RegionalLayoutSnapshot,
        requested_viewport_top: f32,
    ) -> Result<LayoutRevision, LayoutError> {
        let prepared = self.prepare_layout_job_region(region)?;
        let mut snapshot =
            partial_snapshot_from_region(&prepared.region, &prepared.height_index, self.scale)?;
        if let Some(previous) = self.snapshot.as_ref().filter(|previous| {
            previous.document_id == snapshot.document_id
                && previous.document_revision == snapshot.document_revision
                && previous.configuration_generation == snapshot.configuration_generation
                && previous.measurement_environment_id == snapshot.measurement_environment_id
                && previous.metrics_generation == snapshot.metrics_generation
                && previous.document_style_revision == snapshot.document_style_revision
        }) {
            // Keep a measured trailing flow distance when a later viewport
            // contains only the middle of this same line. Retain only keys in
            // the new local snapshot, so this cannot grow with scrolling.
            for (index, insets) in &mut snapshot.hard_line_text_insets {
                if !insets.after_is_exact {
                    if let Some(old) = previous
                        .hard_line_text_insets
                        .get(index)
                        .filter(|old| old.after_is_exact)
                    {
                        insets.after = old.after;
                        insets.after_is_exact = true;
                    }
                }
            }
        }
        if let Some(previous) = self.snapshot.as_ref().filter(|previous| {
            previous.content_width_is_exact
                && previous.document_id == snapshot.document_id
                && previous.document_revision == snapshot.document_revision
                && previous.configuration_generation == snapshot.configuration_generation
                && previous.measurement_environment_id == snapshot.measurement_environment_id
                && previous.metrics_generation == snapshot.metrics_generation
        }) {
            // A partial viewport does not invalidate an exact extent already
            // known for the same dependencies. Its own materialized width is a
            // lower bound and deterministic layout must not exceed that exact
            // prior result.
            if snapshot.content_width <= previous.content_width {
                snapshot.content_width = previous.content_width;
                snapshot.content_width_is_exact = true;
            }
        }

        self.commit_regional_cache(&prepared, true);
        self.snapshot = Some(snapshot);
        self.height_index = prepared.height_index;
        self.viewport_top = self.clamp_viewport_top(requested_viewport_top);
        self.viewport_left = self.clamp_viewport_left(self.viewport_left);
        self.last_error = None;
        self.active_layout_job = None;
        self.last_installed_layout_job = Some(job_id);
        Ok(prepared.installed_revision)
    }

    fn prepare_layout_job_region(
        &self,
        mut region: RegionalLayoutSnapshot,
    ) -> Result<PreparedRegionalInstall, LayoutError> {
        // Installation can join independently computed regions or translate
        // an existing viewport. Stamp the final geometry in publication order.
        let installed_revision = LayoutRevision::allocate()?;
        region.rebind_revision(installed_revision);

        let identity = RegionalCacheIdentity {
            document_id: region.document_id,
            document_revision: region.document_revision,
            configuration_generation: region.configuration_generation,
            measurement_environment_id: region.measurement_environment_id,
            metrics_generation: region.metrics_generation,
            document_hard_line_count: region.document_hard_line_count,
        };
        let mut next_index = self.height_index.clone();
        let reset_cache = self.regional_cache.identity != Some(identity);
        if reset_cache {
            let installed_snapshot_matches = self.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.document_id == identity.document_id
                    && snapshot.document_revision == identity.document_revision
                    && snapshot.configuration_generation == identity.configuration_generation
                    && snapshot.measurement_environment_id == identity.measurement_environment_id
                    && snapshot.metrics_generation == identity.metrics_generation
                    && snapshot_hard_line_count(snapshot) == identity.document_hard_line_count
            });
            if !installed_snapshot_matches {
                let old_count = next_index.hard_line_count();
                let metrics_only = self.snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.document_id == identity.document_id
                        && snapshot.document_revision == identity.document_revision
                        && snapshot.configuration_generation == identity.configuration_generation
                        && snapshot_hard_line_count(snapshot) == identity.document_hard_line_count
                });
                if metrics_only {
                    next_index.invalidate_retaining_estimates(0..old_count)?;
                } else {
                    next_index.invalidate(0..old_count)?;
                }
            }
            reconcile_height_index_count(&mut next_index, region.document_hard_line_count)?;
        }

        // Records are ordered and contiguous; a hidden run's one record spans
        // all of its lines.
        let mut expected = region.hard_lines.start;
        for line in &region.lines {
            if line.hard_line_index != expected {
                return Err(ViewHeightIndexError::InconsistentLayoutSnapshot(
                    "regional hard-line records are not contiguous and ordered",
                )
                .into());
            }
            expected += line.hard_line_span();
        }
        if expected != region.hard_lines.end {
            return Err(ViewHeightIndexError::InconsistentLayoutSnapshot(
                "regional result count does not match its hard-line range",
            )
            .into());
        }
        // Contiguous exact lines replace one index range: each replacement
        // splits and rejoins the persistent tree.
        let mut exact_start = 0;
        let mut exact = Vec::with_capacity(region.lines.len());
        for line in &region.lines {
            if !line.height_is_exact || line.is_elided() {
                next_index.set_exact_heights_with_extents(exact_start, &exact)?;
                exact.clear();
                if line.is_elided() {
                    next_index.set_hidden_range(
                        line.hard_line_index..line.hard_line_index + line.hard_line_span(),
                    )?;
                } else if let Some(height) = extrapolated_long_line_height(line) {
                    next_index.extend_line_estimate(line.hard_line_index, height)?;
                }
                continue;
            }
            if exact.is_empty() {
                exact_start = line.hard_line_index;
            }
            let extent = line.rows.iter().fold(line.height, |end, row| {
                end.max(f64::from(
                    row.reveal_bounds().end + region.content_insets.bottom,
                ))
            });
            exact.push((line.height, extent));
        }
        next_index.set_exact_heights_with_extents(exact_start, &exact)?;
        // A region captured before lines were hidden cannot give them height,
        // and a reset index has lost diff mode's estimates.
        let changed = (!reset_cache).then(|| region.hard_lines.clone());
        self.restore_diff_heights_in(&mut next_index, changed);
        Ok(PreparedRegionalInstall {
            installed_revision,
            region,
            height_index: next_index,
            cache_identity: identity,
            reset_cache,
        })
    }

    /// Infallible half of an installation: retain the region's complete
    /// lines, move the eviction focus for a visible publication, and apply
    /// the current budget.
    fn commit_regional_cache(&mut self, prepared: &PreparedRegionalInstall, visible: bool) {
        if prepared.reset_cache {
            self.regional_cache = self
                .regional_cache
                .replacement(Some(prepared.cache_identity));
        }
        let region = &prepared.region;
        if region.horizontal_materialization.is_none() {
            for line in region.lines.iter().filter(|line| !line.is_elided()) {
                if line.text_coverage == line.hard_line_range {
                    self.regional_cache.insert_arc(Arc::clone(line));
                }
            }
        }
        if visible && !region.hard_lines.is_empty() {
            self.regional_cache.focus = Some(region.hard_lines.start + region.hard_lines.len() / 2);
        }
        self.regional_cache
            .enforce_limits(self.effective_regional_cache_limits());
    }

    fn bump_configuration(&mut self, invalidates_heights: bool) {
        self.configuration_generation = ViewConfigurationGeneration::fresh();
        if invalidates_heights {
            self.advance_geometry(None);
            self.regional_cache = self.regional_cache.replacement(None);
            self.invalidate_all_heights();
        } else if let Some(identity) = self.regional_cache.identity.as_mut() {
            // A height-only resize or paint change leaves measured flow,
            // painted extents and cached geometry valid: paint is resolved when
            // a viewport is assembled, and each cached line is reused only
            // when its shaping inputs still match. Keep the cache current.
            identity.configuration_generation = self.configuration_generation;
        } else {
            // Keep measured heights under the new identity so the next
            // regional install does not mistake them for another configuration.
            let identity = self
                .snapshot
                .as_ref()
                .map(|snapshot| RegionalCacheIdentity {
                    document_id: snapshot.document_id,
                    document_revision: snapshot.document_revision,
                    configuration_generation: self.configuration_generation,
                    measurement_environment_id: snapshot.measurement_environment_id,
                    metrics_generation: snapshot.metrics_generation,
                    document_hard_line_count: snapshot_hard_line_count(snapshot),
                });
            self.regional_cache = self.regional_cache.replacement(identity);
        }
    }

    fn invalidate_all_heights(&mut self) {
        let count = self.height_index.hard_line_count();
        self.height_index
            .invalidate(0..count)
            .expect("an index can always be reset to its validated estimate");
        self.restore_diff_heights(None);
    }

    /// Diff mode's heights for lines not yet measured, whatever else was
    /// invalidated: a line with filler or a divider is estimated as one
    /// default row plus that margin, and hidden lines are exact zero height.
    /// `within` limits the work to the lines a change touched.
    fn restore_diff_heights(&mut self, within: Option<Range<usize>>) {
        // Clones share the tree's nodes.
        let mut index = self.height_index.clone();
        self.restore_diff_heights_in(&mut index, within);
        self.height_index = index;
    }

    fn restore_diff_heights_in(&self, index: &mut ViewHeightIndex, within: Option<Range<usize>>) {
        if let Some((_, _, input)) = self
            .diff_presentation
            .as_ref()
            .filter(|_| self.diff_margins_current)
        {
            let count = index.hard_line_count();
            let range = within.clone().unwrap_or(0..usize::MAX);
            let range = range.start..range.end.min(count);
            // The first and last laid-out lines also hold the document's
            // insets, as their measured heights do.
            let (first, last) = self.elided.shown_ends(count);
            let insets = self
                .snapshot
                .as_ref()
                .map_or(self.insets, |snapshot| snapshot.content_insets);
            let inset = |line: usize| {
                f64::from(if Some(line) == first { insets.top } else { 0.0 })
                    + f64::from(if Some(line) == last {
                        insets.bottom
                    } else {
                        0.0
                    })
            };
            let mut bands = input.band_margins(range.clone());
            for line in [first, last]
                .into_iter()
                .flatten()
                .filter(|line| range.contains(line))
            {
                if let Err(at) = bands.binary_search_by_key(&line, |(line, _)| *line) {
                    bands.insert(at, (line, 0.0));
                }
            }
            for (line, points) in bands {
                let height = f64::from((input.row_points + points) * self.scale) + inset(line);
                let _ = index.estimate_line(line, height);
            }
        }
        self.elided.hide_in(index, within);
    }

    /// Lines that are no longer hidden return to estimated heights.
    fn show_elided_lines(&mut self, shown: Vec<Range<usize>>) {
        let count = self.height_index.hard_line_count();
        for lines in shown {
            let lines = lines.start.min(count)..lines.end.min(count);
            if !lines.is_empty() {
                let _ = self.height_index.invalidate(lines);
            }
        }
    }

    /// Install diff mode's collapsed context, a sorted, disjoint list of hidden
    /// hard-line runs. Newly shown lines return to estimates; hidden ones become
    /// exact zero height without visiting their lines. Returns whether the set
    /// changed, after which the visible snapshot must be rebuilt.
    pub(crate) fn set_elided_lines(&mut self, runs: Vec<Range<usize>>) -> bool {
        let Some(shown) = self
            .elided
            .replace(runs, self.height_index.hard_line_count())
        else {
            return false;
        };
        self.show_elided_lines(shown);
        self.restore_diff_heights(None);
        self.bump_configuration(false);
        true
    }

    pub(crate) fn elided(&self) -> &ElidedLines {
        &self.elided
    }

    /// Show the hidden run `run` because the caret moved onto it, without
    /// waiting for diff mode to reinstall this side, and drop the divider
    /// drawn in the margin of the paragraph at `divider` (its hard line and
    /// start offset). The run is kept for [`Self::take_opened_elided`].
    pub(crate) fn open_elided_run(&mut self, run: Range<usize>, divider: Option<(usize, usize)>) {
        if !self.elided.open(&run) {
            return;
        }
        let before = run.start == 0;
        self.show_elided_lines(vec![run]);
        self.bump_configuration(false);
        if let (Some((line, offset)), Some((document, revision, input))) =
            (divider, self.diff_presentation.clone())
        {
            let mut next = (*input).clone();
            next.remove_divider(offset, before);
            if next != *input {
                self.set_diff_presentation(
                    document,
                    revision,
                    Some(std::sync::Arc::new(next)),
                    Some(&[line..line + 1]),
                );
            }
        }
    }

    /// A caret entering the source behind a blank diff gap needs its real
    /// text immediately, even before the peer view synchronizes.
    pub(crate) fn open_diff_gap(&mut self, line: usize, at: usize) {
        let Some((document, revision, input)) = self.diff_presentation.clone() else {
            return;
        };
        let mut next = (*input).clone();
        if !next.show_gap_text(at) {
            return;
        }
        self.elided.record_opened(line..line + 1);
        self.set_diff_presentation(
            document,
            revision,
            Some(std::sync::Arc::new(next)),
            Some(&[line..line + 1]),
        );
    }

    /// The runs the caret opened since the last call.
    pub(crate) fn take_opened_elided(&mut self) -> Vec<Range<usize>> {
        self.elided.take_opened()
    }

    /// The number of lines of `range` that are not hidden.
    pub(crate) fn visible_line_count(&self, range: Range<usize>) -> usize {
        self.elided.visible_count(range)
    }

    /// Move from `line` by `count` visible lines in either direction, stopping
    /// at the document's edges; hidden runs are crossed without counting.
    pub(crate) fn step_visible_lines(&self, line: usize, count: usize, forward: bool) -> usize {
        self.elided
            .step(line, count, forward, self.height_index.hard_line_count())
    }

    fn clamp_viewport_top(&self, requested: f32) -> f32 {
        if self.has_shared_scroll_range() {
            let bound = self.vertical_bound();
            // An end gesture first refines each document's own end. Never
            // install its sentinel as a coordinate while waiting for the peer.
            return if bound.exact || requested == f32::MAX {
                requested.clamp(0.0, bound.maximum)
            } else {
                requested.max(0.0)
            };
        }
        self.snapshot
            .as_ref()
            .map_or(requested.max(0.0), |snapshot| {
                snapshot.clamp_viewport_top(requested, self.height)
            })
            .max(requested.max(0.0).min(self.preserved_scroll_origin.1))
    }

    fn clamp_viewport_left(&self, requested: f32) -> f32 {
        let requested = requested.max(0.0);
        self.maximum_viewport_left()
            .map_or(requested, |maximum| requested.min(maximum))
    }
}

impl LayoutSnapshot {
    pub fn table_cells(&self) -> &[TableCellGeometry] {
        &self.table_cells
    }
    pub fn has_provisional_table_widths(&self) -> bool {
        self.rows
            .iter()
            .any(|row| row.table_widths_are_exact == Some(false))
    }
    pub fn tables(&self) -> &[TableGeometry] {
        &self.tables
    }

    pub(crate) fn hard_line_text_band_insets(&self, index: usize) -> Option<(f32, f32, bool)> {
        self.hard_line_text_insets
            .get(&index)
            .map(|insets| (insets.before, insets.after, insets.after_is_exact))
    }

    /// Caret stops carry no identity, so the shared rows are not copied.
    fn rebind_revision(&mut self, revision: LayoutRevision) {
        self.revision = revision;
    }

    /// A caret stop of this snapshot, with the document and layout identity
    /// that callers validate it against.
    pub fn stamp(&self, stop: CaretStop) -> CaretPoint {
        CaretPoint {
            document_id: self.document_id,
            document_revision: self.document_revision,
            layout_revision: self.revision,
            text_offset: stop.text_offset,
            affinity: stop.affinity,
        }
    }
}

fn partial_snapshot_from_region(
    region: &RegionalLayoutSnapshot,
    height_index: &ViewHeightIndex,
    scale: f32,
) -> Result<LayoutSnapshot, ViewHeightIndexError> {
    let prefix = height_index.prefix_height(region.hard_lines.start)?;
    let mut rows = Vec::new();
    let mut hard_line_text_insets = BTreeMap::new();
    let mut ends_at_fold = false;
    for line in &region.lines {
        let line_top =
            height_as_layout_unit(height_index.prefix_height(line.hard_line_index)?.height())?;
        if line
            .rows
            .first()
            .is_some_and(|row| row.table_cell.is_none())
        {
            let before = if starts_document(line.hard_line_index, &line.inputs.paragraph) {
                block_box::editable_flow_position(
                    None,
                    region.content_insets.top + block_box::before(&line.inputs.paragraph) * scale,
                    scale,
                )
                .0
            } else {
                0.
            };
            let last = line.rows.last().expect("nonempty line");
            let has_final_row = line.height_is_exact
                && !last.wraps_to_next
                && last.text_range.end == line.hard_line_range.end;
            ends_at_fold = has_final_row && ends_document(&line.inputs.paragraph);
            let after_is_exact = has_final_row
                || line
                    .inputs
                    .next
                    .is_some_and(|(new_paragraph, gap)| !new_paragraph || gap >= 0.);
            let after = if has_final_row {
                line.height as f32 - last.y - last.height()
            } else {
                match line.inputs.next {
                    Some((true, gap)) => gap * scale,
                    Some((false, _)) => 0.,
                    None => {
                        block_box::after(&line.inputs.paragraph) * scale
                            + region.content_insets.bottom
                    }
                }
            };
            hard_line_text_insets.insert(
                line.hard_line_index,
                HardLineTextInsets {
                    before,
                    after,
                    after_is_exact,
                },
            );
        }
        for relative_row in &line.rows {
            let mut row = relative_row.clone();
            translate_row_vertically(&mut row, line_top)?;
            let row_index = rows.len();
            for caret in &mut row.carets {
                caret.row_index = row_index;
            }
            rows.push(row);
        }
    }
    if rows.is_empty() {
        return Err(ViewHeightIndexError::InconsistentLayoutSnapshot(
            "a materialized viewport must contain visual rows",
        ));
    }

    let fully_materialized = region
        .lines
        .iter()
        .all(|line| line.height_is_exact && line.text_coverage == line.hard_line_range);
    let mut vertical_range = if fully_materialized {
        let materialized_height = height_index.range_height(region.hard_lines.clone())?;
        let vertical_end = prefix.height() + materialized_height.height();
        if !vertical_end.is_finite() {
            return Err(ViewHeightIndexError::HeightOverflow);
        }
        height_as_layout_unit(prefix.height())?..height_as_layout_unit(vertical_end)?
    } else {
        let start = rows.first().map(|row| row.y).ok_or(
            ViewHeightIndexError::InconsistentLayoutSnapshot(
                "a materialized viewport must contain visual rows",
            ),
        )?;
        let mut end = rows.last().map(|row| row.y + row.height()).ok_or(
            ViewHeightIndexError::InconsistentLayoutSnapshot(
                "a materialized viewport must contain visual rows",
            ),
        )?;
        if let Some(last) = region.lines.last().filter(|line| {
            line.height_is_exact && line.text_coverage.end == line.hard_line_range.end
        }) {
            end = height_as_layout_unit(
                height_index.prefix_height(last.hard_line_index)?.height() + last.height,
            )?;
        }
        if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start {
            return Err(ViewHeightIndexError::InconsistentLayoutSnapshot(
                "partial long-line rows have invalid vertical coverage",
            ));
        }
        start..end
    };

    if region.hard_lines.end == region.document_hard_line_count {
        vertical_range.end = rows
            .iter()
            .map(|row| row.reveal_bounds().end)
            .fold(vertical_range.end, f32::max);
    }

    let row_content_widths = rows
        .iter()
        .map(|row| content_width_from_row(row, region.viewport_width))
        .collect::<Vec<_>>();
    let content_width = row_content_widths
        .iter()
        .copied()
        .fold(region.viewport_width, f32::max);
    let content_width_is_exact = fully_materialized
        && region.hard_lines.start == 0
        && region.hard_lines.end == region.document_hard_line_count;
    let total = height_index.total_extent();
    Ok(LayoutSnapshot {
        table_navigation: tables::TableNavigationIndex::new(&rows),
        table_cells: tables::collect_cells(&rows),
        tables: tables::collect_tables(&rows),
        whitespace_unit: region.whitespace_unit,
        default_row_advance: region.default_row_advance,
        default_font_metrics: region.default_font_metrics.clone(),
        hard_line_text_insets,
        revision: region.revision,
        document_id: region.document_id,
        document_revision: region.document_revision,
        configuration_generation: region.configuration_generation,
        measurement_environment_id: region.measurement_environment_id,
        metrics_generation: region.metrics_generation,
        viewport_width: region.viewport_width,
        viewport_height: region.viewport_height,
        usable_width: region.usable_width,
        content_insets: region.content_insets,
        document_insets: region.document_insets,
        document_style_revision: region.document_style_revision,
        canvas_background: region.canvas_background,
        canvas_background_is_default: region.canvas_background_is_default,
        default_paint: region.default_paint.clone(),
        paint_runs: region.paint_runs.clone(),
        ends_at_fold,
        coverage: LayoutCoverage::PartialHardLines {
            hard_lines: region.hard_lines.clone(),
            document_hard_line_count: region.document_hard_line_count,
            text_ranges: region
                .lines
                .iter()
                .map(|line| line.text_coverage.clone())
                .collect(),
            vertical_range,
            prefix_is_exact: prefix.is_exact(),
        },
        row_intervals: super::row_intervals::RowIntervalIndex::new(
            rows.iter().map(|row| (row.y, row.y + row.height())),
        ),
        rows: Arc::new(rows),
        content_width,
        content_width_is_exact,
        row_content_widths,
        total_height: height_as_layout_unit(total.height())?,
        total_height_is_exact: total.is_exact(),
        diagnostics: region.diagnostics.clone(),
        text_len: region.document_text_len,
        grapheme_boundaries: region.grapheme_boundaries.clone(),
        horizontal_materialization: region.horizontal_materialization.clone(),
    })
}

fn refresh_partial_snapshot_after_height_change(
    snapshot: Option<&LayoutSnapshot>,
    region: &RegionalLayoutSnapshot,
    height_index: &ViewHeightIndex,
    changed_hard_lines: Range<usize>,
    revision: LayoutRevision,
) -> Result<Option<LayoutSnapshot>, ViewHeightIndexError> {
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    let LayoutCoverage::PartialHardLines {
        hard_lines,
        text_ranges,
        ..
    } = &snapshot.coverage
    else {
        return Ok(Some(snapshot.clone()));
    };
    if snapshot.document_id != region.document_id
        || snapshot.document_revision != region.document_revision
        || snapshot.configuration_generation != region.configuration_generation
        || snapshot.measurement_environment_id != region.measurement_environment_id
        || snapshot.metrics_generation != region.metrics_generation
        || snapshot.coverage.document_hard_line_count() != region.document_hard_line_count
    {
        return Ok(None);
    }
    if hard_lines.start < changed_hard_lines.end && changed_hard_lines.start < hard_lines.end {
        // The regional result may contain different wrapping from the visible
        // snapshot. Removing it is preferable to publishing internally
        // inconsistent rows; a viewport request will rematerialize it.
        return Ok(None);
    }
    if snapshot
        .rows
        .first()
        .is_some_and(|row| text_ranges.first() != Some(&row.hard_line_range))
    {
        // A long-line continuation snapshot starts inside its hard-line band.
        // Without retaining the old estimated prefix separately, an unrelated
        // height refinement cannot shift it exactly; discard it and request a
        // fresh revision-bound viewport slice instead.
        return Ok(None);
    }

    translate_partial_snapshot(snapshot, height_index, revision).map(Some)
}

/// Move a partial snapshot to the y given by `height_index` for its first
/// hard line, refreshing its document extent, under a new revision.
fn translate_partial_snapshot(
    snapshot: &LayoutSnapshot,
    height_index: &ViewHeightIndex,
    revision: LayoutRevision,
) -> Result<LayoutSnapshot, ViewHeightIndexError> {
    let LayoutCoverage::PartialHardLines { hard_lines, .. } = &snapshot.coverage else {
        return Ok(snapshot.clone());
    };
    let prefix = height_index.prefix_height(hard_lines.start)?;
    let new_start = height_as_layout_unit(prefix.height())?;
    let old_range = snapshot
        .coverage
        .vertical_range()
        .expect("partial coverage always has a vertical range");
    let old_start = old_range.start;
    let delta = new_start - old_start;
    let new_end = checked_layout_sum(old_range.end, delta)?;

    let mut refreshed = snapshot.clone();
    for row in Arc::make_mut(&mut refreshed.rows) {
        translate_row_vertically(row, delta)?;
    }
    refreshed.row_intervals.translate(delta);
    for cell in &mut refreshed.table_cells {
        let mut owner = Some(cell);
        while let Some(cell) = owner {
            cell.rect.y += delta;
            cell.table_row_rect.y += delta;
            owner = cell.parent.as_mut().map(Arc::make_mut);
        }
    }
    for table in &mut refreshed.tables {
        table.rect.y += delta;
    }
    let LayoutCoverage::PartialHardLines {
        vertical_range,
        prefix_is_exact,
        ..
    } = &mut refreshed.coverage
    else {
        unreachable!("a cloned partial snapshot remains partial")
    };
    *vertical_range = new_start..new_end;
    *prefix_is_exact = prefix.is_exact();
    let total = height_index.total_extent();
    refreshed.total_height = height_as_layout_unit(total.height())?;
    refreshed.total_height_is_exact = total.is_exact();
    refreshed.rebind_revision(revision);
    Ok(refreshed)
}

/// A partially wrapped giant line estimates its full height from the bytes
/// its completed slices consumed, so scrolling past the measured part resumes
/// from a nearby checkpoint instead of treating the line as one default row
/// and wrapping everything up to the document end.
fn extrapolated_long_line_height(line: &RegionalHardLineLayout) -> Option<f64> {
    let checkpoint = line.next_checkpoint.as_ref()?;
    let consumed = checkpoint
        .next_text_offset()
        .checked_sub(line.hard_line_range.start)?;
    if consumed == 0 {
        return None;
    }
    let total = line.hard_line_range.len() as f64;
    let height = f64::from(checkpoint.completed_height()) * total / consumed as f64;
    (height.is_finite() && height > 0.0).then_some(height.max(line.height))
}

fn height_as_layout_unit(height: f64) -> Result<f32, ViewHeightIndexError> {
    if !height.is_finite() || height < 0.0 || height > f64::from(f32::MAX) {
        return Err(ViewHeightIndexError::HeightOverflow);
    }
    Ok(height as f32)
}

fn checked_layout_sum(left: f32, right: f32) -> Result<f32, ViewHeightIndexError> {
    let sum = left + right;
    if !sum.is_finite() || sum < 0.0 {
        Err(ViewHeightIndexError::HeightOverflow)
    } else {
        Ok(sum)
    }
}

/// Move every absolute vertical coordinate owned by a positioned row while
/// preserving cluster-local geometry. Regional layout initially positions
/// rows relative to their hard-line band; globalization and later height-index
/// refinements must therefore translate provider bounds along with the row and
/// baseline used to draw them.
fn translate_row_vertically(row: &mut VisualRow, delta: f32) -> Result<(), ViewHeightIndexError> {
    let mut owner = row.table_cell.as_mut();
    while let Some(cell) = owner {
        cell.rect.y = checked_layout_sum(cell.rect.y, delta)?;
        cell.table_row_rect.y = checked_layout_sum(cell.table_row_rect.y, delta)?;
        owner = cell.parent.as_mut().map(Arc::make_mut);
    }
    row.y = checked_layout_sum(row.y, delta)?;
    row.baseline = checked_layout_sum(row.baseline, delta)?;
    for cluster in &mut row.clusters {
        cluster.typographic_bounds.y =
            checked_layout_coordinate_sum(cluster.typographic_bounds.y, delta)?;
        cluster.ink_bounds.y = checked_layout_coordinate_sum(cluster.ink_bounds.y, delta)?;
    }
    for decoration in &mut row.decorations {
        decoration.typographic_bounds.y =
            checked_layout_coordinate_sum(decoration.typographic_bounds.y, delta)?;
        decoration.ink_bounds.y = checked_layout_coordinate_sum(decoration.ink_bounds.y, delta)?;
        if matches!(
            decoration.kind,
            DecorationKind::Text | DecorationKind::AlertTitle { .. }
        ) {
            decoration.baseline = checked_layout_coordinate_sum(decoration.baseline, delta)?;
        }
    }
    Ok(())
}

fn checked_layout_coordinate_sum(left: f32, right: f32) -> Result<f32, ViewHeightIndexError> {
    let sum = left + right;
    if sum.is_finite() {
        Ok(sum)
    } else {
        Err(ViewHeightIndexError::HeightOverflow)
    }
}

/// Measure the rightward document-coordinate extent represented by positioned
/// rows. The viewport width is the minimum canvas extent, so ordinary content
/// that fits produces no horizontal scroll range. Provider ink overhangs are
/// included to keep the complete drawn result reachable.
fn content_width_from_row(row: &VisualRow, viewport_width: f32) -> f32 {
    let positioned_right = row
        .clusters
        .iter()
        .flat_map(|cluster| {
            [
                cluster.x + cluster.advance,
                cluster.typographic_bounds.x + cluster.typographic_bounds.width,
                cluster.ink_bounds.x + cluster.ink_bounds.width,
            ]
        })
        .chain(
            row.decorations
                .iter()
                .filter(|item| item.kind == DecorationKind::Text)
                .flat_map(|item| {
                    [
                        item.x + item.advance,
                        item.ink_bounds.x + item.ink_bounds.width,
                    ]
                }),
        )
        .chain(row.carets.iter().map(|caret| caret.x))
        .fold(row.paragraph_content_x, f32::max);
    // Backgrounds and borders already include their owner's padding. Their
    // absolute right edge must not acquire the text content box's trailing
    // inset again, or fitting padded blocks create horizontal overflow.
    let decoration_right = row
        .decorations
        .iter()
        .filter(|item| {
            !matches!(
                item.kind,
                DecorationKind::Text | DecorationKind::CodeLanguage { .. }
            )
        })
        .flat_map(|item| {
            [
                item.x + item.advance,
                item.ink_bounds.x + item.ink_bounds.width,
            ]
        })
        .fold(viewport_width, f32::max);
    if let Some(cell) = &row.table_cell {
        // A cell content box is not the viewport's paragraph box. Treating
        // the space after it as canvas padding duplicates its trailing padding
        // and makes every fitting table spuriously horizontally scrollable.
        return std::iter::successors(Some(cell), |owner| owner.parent.as_deref())
            .fold(decoration_right.max(positioned_right), |right, owner| {
                right.max(owner.table_x + owner.table_width)
            });
    }
    let paragraph_box_right = row.paragraph_content_x + row.paragraph_content_width;
    let trailing_canvas = (viewport_width - paragraph_box_right).max(0.0);
    // Existing right padding already accommodates a thin caret. Reserve
    // extra reach only when it extends beyond that padding, so normally
    // wrapped rows do not acquire a spurious horizontal scrollbar.
    let caret_right = row
        .carets
        .iter()
        .map(|caret| caret.x + super::CARET_REVEAL_WIDTH)
        .fold(0.0, f32::max);
    decoration_right
        .max(positioned_right + trailing_canvas)
        .max(caret_right)
}

fn snapshot_hard_line_count(snapshot: &LayoutSnapshot) -> usize {
    snapshot.coverage.document_hard_line_count()
}

/// The change, in scaled height, that diff margins make to each line's band
/// from `old` to `new`.
fn margin_height_changes(
    old: &super::style::DiffLayoutInput,
    new: &super::style::DiffLayoutInput,
    scale: f32,
) -> Vec<(usize, f64)> {
    let (old, new) = (
        old.band_margins(0..usize::MAX),
        new.band_margins(0..usize::MAX),
    );
    let (mut i, mut j) = (0, 0);
    let mut changes = Vec::new();
    while i < old.len() || j < new.len() {
        let (a, b) = (old.get(i), new.get(j));
        let line = a
            .map_or(usize::MAX, |a| a.0)
            .min(b.map_or(usize::MAX, |b| b.0));
        let before = match a.filter(|a| a.0 == line) {
            Some(a) => {
                i += 1;
                a.1
            }
            None => 0.0,
        };
        let after = match b.filter(|b| b.0 == line) {
            Some(b) => {
                j += 1;
                b.1
            }
            None => 0.0,
        };
        let delta = f64::from(after * scale) - f64::from(before * scale);
        if delta != 0.0 {
            changes.push((line, delta));
        }
    }
    changes
}

fn reconcile_height_index_count(
    index: &mut ViewHeightIndex,
    new_count: usize,
) -> Result<(), ViewHeightIndexError> {
    let old_count = index.hard_line_count();
    match old_count.cmp(&new_count) {
        Ordering::Greater => index.splice(new_count..old_count, 0),
        Ordering::Less => index.splice(old_count..old_count, new_count - old_count),
        Ordering::Equal => Ok(()),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayoutError {
    RevisionExhausted,
    Measurement(MeasurementError),
    DocumentStyle(DocumentStyleError),
    HeightIndex(ViewHeightIndexError),
    InvalidScale,
    InvalidStyle,
    InvalidStyleRun {
        index: usize,
        reason: &'static str,
    },
    InvalidGeometry,
    OutsideMaterializedCoverage,
    NoRows,
    NoCaretStops,
    InvalidTextOffset(usize),
    InvalidGraphemeBoundary {
        text_offset: usize,
    },
    LongLineSliceNeedsMoreText {
        text_offset: usize,
    },
    NotACaretStop {
        text_offset: usize,
    },
    WrongDocumentRevision,
    WrongDocument,
    StaleLayout {
        expected: LayoutRevision,
        actual: LayoutRevision,
    },
    StaleMeasurementResponse,
    MeasurementEnvironmentChangedDuringShape,
    MetricsChangedDuringShape,
    MalformedMeasurement(&'static str),
}

impl From<MeasurementError> for LayoutError {
    fn from(value: MeasurementError) -> Self {
        Self::Measurement(value)
    }
}

impl From<DocumentStyleError> for LayoutError {
    fn from(value: DocumentStyleError) -> Self {
        Self::DocumentStyle(value)
    }
}

impl From<ViewHeightIndexError> for LayoutError {
    fn from(value: ViewHeightIndexError) -> Self {
        Self::HeightIndex(value)
    }
}

#[derive(Clone)]
struct RelativeCluster {
    text_range: Range<usize>,
    advance: f32,
    metrics: TextMetrics,
    typographic_bounds: ShapedBounds,
    ink_bounds: ShapedBounds,
    bidi_level: u8,
    fallback_font: Arc<str>,
    caret_stops: Vec<ClusterCaretStop>,
    render_run: Option<RenderRunHandle>,
}

#[derive(Clone)]
struct RelativeClusterRun {
    template: RelativeCluster,
    count: usize,
}

/// Cache geometry once for adjacent clusters with exactly the same metrics
/// and relative caret stops. Native render resources remain separate: equal
/// geometry does not imply equal glyphs or interchangeable resource leases.
#[derive(Clone)]
enum RelativeClusters {
    Individual(Vec<RelativeCluster>),
    Runs {
        runs: Vec<RelativeClusterRun>,
        render_runs: Vec<Option<RenderRunHandle>>,
    },
}

impl RelativeClusters {
    fn from_absolute(clusters: &[ShapedCluster], origin: usize) -> Self {
        fn same_geometry(left: &ShapedCluster, right: &ShapedCluster) -> bool {
            left.text_range.len() == right.text_range.len()
                && left.advance == right.advance
                && left.metrics == right.metrics
                && left.typographic_bounds == right.typographic_bounds
                && left.ink_bounds == right.ink_bounds
                && left.bidi_level == right.bidi_level
                && left.fallback_font == right.fallback_font
                && left.caret_stops.len() == right.caret_stops.len()
                && left.caret_stops.iter().zip(&right.caret_stops).all(
                    |(left_caret, right_caret)| {
                        left_caret.text_offset - left.text_range.start
                            == right_caret.text_offset - right.text_range.start
                            && left_caret.inline_offset == right_caret.inline_offset
                            && left_caret.affinity == right_caret.affinity
                    },
                )
        }
        let mut groups: Vec<Range<usize>> = Vec::new();
        for (index, cluster) in clusters.iter().enumerate() {
            if let Some(group) = groups.last_mut() {
                if clusters[index - 1].text_range.end == cluster.text_range.start
                    && same_geometry(&clusters[group.start], cluster)
                {
                    group.end += 1;
                    continue;
                }
            }
            groups.push(index..index + 1);
        }
        let caret_size = std::mem::size_of::<ClusterCaretStop>();
        let individual_bytes = clusters.len() * std::mem::size_of::<RelativeCluster>()
            + clusters
                .iter()
                .map(|cluster| cluster.caret_stops.len() * caret_size)
                .sum::<usize>();
        let run_bytes = groups.len() * std::mem::size_of::<RelativeClusterRun>()
            + clusters.len() * std::mem::size_of::<Option<RenderRunHandle>>()
            + groups
                .iter()
                .map(|group| clusters[group.start].caret_stops.len() * caret_size)
                .sum::<usize>();
        if run_bytes >= individual_bytes {
            return Self::Individual(
                clusters
                    .iter()
                    .map(|cluster| RelativeCluster::from_absolute(cluster, origin))
                    .collect(),
            );
        }
        Self::Runs {
            runs: groups
                .into_iter()
                .map(|group| {
                    let mut template =
                        RelativeCluster::from_absolute(&clusters[group.start], origin);
                    template.render_run = None;
                    RelativeClusterRun {
                        template,
                        count: group.len(),
                    }
                })
                .collect(),
            render_runs: clusters
                .iter()
                .map(|cluster| cluster.render_run.clone())
                .collect(),
        }
    }

    fn templates(&self) -> impl Iterator<Item = &RelativeCluster> {
        let (individual, runs): (&[RelativeCluster], &[RelativeClusterRun]) = match self {
            Self::Individual(clusters) => (clusters, &[]),
            Self::Runs { runs, .. } => (&[], runs),
        };
        individual
            .iter()
            .chain(runs.iter().map(|run| &run.template))
    }

    fn owned_heap_bytes(&self) -> usize {
        let storage = match self {
            Self::Individual(clusters) => {
                clusters.capacity() * std::mem::size_of::<RelativeCluster>()
            }
            Self::Runs { runs, render_runs } => {
                runs.capacity() * std::mem::size_of::<RelativeClusterRun>()
                    + render_runs.capacity() * std::mem::size_of::<Option<RenderRunHandle>>()
            }
        };
        storage
            + self
                .templates()
                .map(|cluster| {
                    cluster.caret_stops.capacity() * std::mem::size_of::<ClusterCaretStop>()
                })
                .sum::<usize>()
    }

    fn to_absolute(&self, origin: usize) -> Vec<ShapedCluster> {
        match self {
            Self::Individual(clusters) => clusters
                .iter()
                .map(|cluster| cluster.to_absolute(origin, cluster.render_run.clone()))
                .collect(),
            Self::Runs { runs, render_runs } => {
                let mut output = Vec::with_capacity(render_runs.len());
                for run in runs {
                    for index in 0..run.count {
                        output.push(run.template.to_absolute(
                            origin + index * run.template.text_range.len(),
                            render_runs[output.len()].clone(),
                        ));
                    }
                }
                output
            }
        }
    }
}

impl RelativeCluster {
    fn from_absolute(cluster: &ShapedCluster, origin: usize) -> Self {
        Self {
            text_range: (cluster.text_range.start - origin)..(cluster.text_range.end - origin),
            advance: cluster.advance,
            metrics: cluster.metrics.clone(),
            typographic_bounds: cluster.typographic_bounds,
            ink_bounds: cluster.ink_bounds,
            bidi_level: cluster.bidi_level,
            fallback_font: Arc::clone(&cluster.fallback_font),
            caret_stops: cluster
                .caret_stops
                .iter()
                .map(|caret| ClusterCaretStop {
                    text_offset: caret.text_offset - origin,
                    inline_offset: caret.inline_offset,
                    affinity: caret.affinity,
                })
                .collect(),
            render_run: cluster.render_run.clone(),
        }
    }

    fn to_absolute(&self, origin: usize, render_run: Option<RenderRunHandle>) -> ShapedCluster {
        ShapedCluster {
            text_range: (self.text_range.start + origin)..(self.text_range.end + origin),
            advance: self.advance,
            metrics: self.metrics.clone(),
            typographic_bounds: self.typographic_bounds,
            ink_bounds: self.ink_bounds,
            bidi_level: self.bidi_level,
            fallback_font: Arc::clone(&self.fallback_font),
            caret_stops: self
                .caret_stops
                .iter()
                .map(|caret| ClusterCaretStop {
                    text_offset: caret.text_offset + origin,
                    inline_offset: caret.inline_offset,
                    affinity: caret.affinity,
                })
                .collect(),
            render_run,
        }
    }
}

#[derive(Clone)]
struct RelativeDiagnostic {
    text_range: Range<usize>,
    message: String,
}

#[derive(Clone)]
struct RelativeFragment {
    /// Length of the stable ownership interior. Cluster ranges are relative to
    /// its start and may extend past this length into following context.
    ownership_len: usize,
    clusters: RelativeClusters,
    visual_order: Vec<usize>,
    default_metrics: TextMetrics,
    default_font_is_monospaced: bool,
    diagnostics: Vec<RelativeDiagnostic>,
}

#[derive(Clone)]
struct ShapeCacheEntry {
    text: String,
    context_before: String,
    context_after: String,
    style_runs: Vec<ShapeStyleRun>,
    inline_images: Vec<ShapeInlineImage>,
    default_style: ResolvedTextStyle,
    paragraph_base_direction: TextDirection,
    scale_bits: u32,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
    purpose: ShapePurpose,
    render_run_policy: Option<RenderRunPolicy>,
    fragment: Arc<RelativeFragment>,
}

/// Retained shaping payload accounting, excluding allocator bookkeeping and
/// native render resources owned by the provider. Main text and decoration
/// caches have independent budgets so list ordinals cannot evict prose.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShapingCacheStatistics {
    pub fragment_count: usize,
    pub estimated_bytes: usize,
    pub eviction_count: u64,
}

struct ShapeCache {
    entries: VecDeque<(ShapeCacheEntry, usize)>,
    estimated_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    eviction_count: u64,
}

impl ShapeCache {
    fn new(max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            estimated_bytes: 0,
            max_entries: DEFAULT_CACHE_ENTRIES,
            max_bytes,
            eviction_count: 0,
        }
    }

    fn clear(&mut self) {
        self.entries = VecDeque::new();
        self.estimated_bytes = 0;
    }

    fn evict_oldest(&mut self) {
        if let Some((_, bytes)) = self.entries.pop_front() {
            self.estimated_bytes -= bytes;
            self.eviction_count = self.eviction_count.saturating_add(1);
        }
    }

    fn enforce_limits(&mut self) {
        while self.entries.len() > self.max_entries || self.estimated_bytes > self.max_bytes {
            self.evict_oldest();
        }
    }

    fn insert(&mut self, entry: ShapeCacheEntry) {
        let bytes = entry.estimated_bytes();
        // A single expensive result remains usable by its current layout but
        // must not consume the off-screen cache or flush useful smaller hits.
        if self.max_entries == 0 || bytes > self.max_bytes {
            return;
        }
        while self.entries.len() >= self.max_entries
            || self.estimated_bytes > self.max_bytes - bytes
        {
            self.evict_oldest();
        }
        self.estimated_bytes += bytes;
        self.entries.push_back((entry, bytes));
    }

    fn statistics(&self) -> ShapingCacheStatistics {
        ShapingCacheStatistics {
            fragment_count: self.entries.len(),
            estimated_bytes: self.estimated_bytes,
            eviction_count: self.eviction_count,
        }
    }
}

impl ShapeCacheEntry {
    fn estimated_bytes(&self) -> usize {
        fn style_heap(style: &ResolvedTextStyle) -> usize {
            style.font_families.capacity() * std::mem::size_of::<String>()
                + style
                    .font_families
                    .iter()
                    .map(String::capacity)
                    .sum::<usize>()
                + style.language.as_ref().map_or(0, String::capacity)
                + style.script.as_ref().map_or(0, String::capacity)
                + style.features.capacity() * std::mem::size_of::<OpenTypeFeature>()
                + style.font_face.capacity()
                + style.font_axes.len() * 96
        }
        let fragment = &self.fragment;
        let mut bytes = std::mem::size_of::<(Self, usize)>()
            + self.text.capacity()
            + self.context_before.capacity()
            + self.context_after.capacity()
            + self.style_runs.capacity() * std::mem::size_of::<ShapeStyleRun>()
            + self.inline_images.capacity() * std::mem::size_of::<ShapeInlineImage>()
            + self.inline_images.iter().map(|image| image.destination.capacity()).sum::<usize>()
            + style_heap(&self.default_style)
            + std::mem::size_of::<RelativeFragment>()
            + 2 * std::mem::size_of::<usize>() // Arc control words
            + fragment.clusters.owned_heap_bytes()
            + fragment.visual_order.capacity() * std::mem::size_of::<usize>()
            + fragment.diagnostics.capacity() * std::mem::size_of::<RelativeDiagnostic>();
        for run in &self.style_runs {
            bytes = bytes.saturating_add(style_heap(&run.style));
        }
        let mut fonts = BTreeSet::new();
        for cluster in fragment.clusters.templates() {
            if fonts.insert(cluster.fallback_font.as_ptr()) {
                bytes = bytes
                    .saturating_add(cluster.fallback_font.len() + 2 * std::mem::size_of::<usize>());
            }
        }
        for diagnostic in &fragment.diagnostics {
            bytes = bytes.saturating_add(diagnostic.message.capacity());
        }
        bytes
    }
}

struct PendingShape<'a> {
    output_index: usize,
    text_range: Range<usize>,
    text: &'a str,
    context_before: &'a str,
    context_after: &'a str,
    global_style_runs: Vec<ShapeStyleRun>,
    relative_style_runs: Vec<ShapeStyleRun>,
    global_inline_images: Vec<ShapeInlineImage>,
    relative_inline_images: Vec<ShapeInlineImage>,
    default_style: ResolvedTextStyle,
    paragraph_base_direction: TextDirection,
}

#[derive(Clone)]
pub(super) struct LineParagraphLayout {
    paragraph_index: Option<usize>,
    paragraph_id: Option<u64>,
    is_first_hard_line: bool,
    style: ParagraphLayoutStyle,
}

#[derive(Clone, Debug)]
pub(crate) struct HardLineLayoutSlice {
    /// Only initial partial Code lines need a tree for unusually long indents.
    pub indentation_tree: Option<crate::document::FormattedTextTree>,
    pub full_range: Range<usize>,
    pub work_range: Range<usize>,
    pub shaping_context_range: Range<usize>,
    pub hard_line_index: usize,
    pub checkpoint: Option<LongLineLayoutCheckpoint>,
}

#[derive(Clone, Copy)]
struct ParagraphRowBox {
    x: f32,
    width: f32,
}

struct NeverCancelled;

impl LayoutCancellationProbe for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
}

struct LayoutRunControl<'a> {
    cancellation: &'a dyn LayoutCancellationProbe,
    max_shape_batch_fragments: usize,
}

/// One intrinsic font-metrics entry, without glyphs or native render leases.
/// The ordinary paragraph basis is shared by every viewport layout job.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DefaultFontMetrics {
    style: ResolvedTextStyle,
    scale_bits: u32,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
    render_run_policy: Option<RenderRunPolicy>,
    height: f32,
}

impl<'a> LayoutRunControl<'a> {
    fn synchronous(cancellation: &'a dyn LayoutCancellationProbe) -> Self {
        Self {
            cancellation,
            max_shape_batch_fragments: usize::MAX,
        }
    }

    fn cancellable(cancellation: &'a dyn LayoutCancellationProbe) -> Self {
        Self {
            cancellation,
            max_shape_batch_fragments: MAX_CANCELLABLE_SHAPE_BATCH_FRAGMENTS,
        }
    }

    #[inline]
    fn checkpoint(&self) -> Result<(), LayoutComputationError> {
        if self.cancellation.is_cancelled() {
            Err(LayoutComputationError::Cancelled)
        } else {
            Ok(())
        }
    }
}

pub struct LayoutEngine<P: TextMeasurementProvider> {
    provider: P,
    shape_cache: ShapeCache,
    default_font_metrics: Option<DefaultFontMetrics>,
    decoration_shape_cache: ShapeCache,
    unwrapped_summary_cache: UnwrappedSummaryCache,
    table_cache: tables::TableMeasurementCache,
    pub(crate) indent_alignment: indent_alignment::IndentAlignment,
}

impl<P: TextMeasurementProvider> LayoutEngine<P> {
    /// Source edits can change image metrics without changing visible text.
    /// Reuse the transaction's exact old ranges to retire table contributions.
    pub(crate) fn rebase_document_change(&mut self, change: &DocumentLayoutChange) {
        self.table_cache.rebase_document_change(change);
    }
    pub(crate) fn table_measurements(&self) -> tables::TableMeasurementCache {
        self.table_cache.clone()
    }
    pub(crate) fn install_table_measurements(&mut self, cache: tables::TableMeasurementCache) {
        self.table_cache = cache;
    }
    /// Adopt a speculative worker's table measurements without discarding
    /// more complete entries this engine has measured since the capture.
    pub(crate) fn merge_table_measurements(&mut self, cache: tables::TableMeasurementCache) {
        self.table_cache.merge_from(cache);
    }
    pub fn new(provider: P) -> Self {
        Self {
            provider,
            shape_cache: ShapeCache::new(DEFAULT_SHAPE_CACHE_BYTES),
            default_font_metrics: None,
            decoration_shape_cache: ShapeCache::new(DEFAULT_DECORATION_SHAPE_CACHE_BYTES),
            unwrapped_summary_cache: UnwrappedSummaryCache::default(),
            table_cache: tables::TableMeasurementCache::default(),
            indent_alignment: Default::default(),
        }
    }

    pub fn provider(&self) -> &P {
        &self.provider
    }

    pub fn provider_mut(&mut self) -> &mut P {
        &mut self.provider
    }

    /// Use the same font measurement and cache as the rows being aligned.
    pub(crate) fn measured_row_advance(
        &mut self,
        document: DocumentId,
        revision: Revision,
        style: &ResolvedTextStyle,
        spacing: LineSpacing,
        scale: f32,
    ) -> Result<f32, LayoutError> {
        let environment = self.provider.measurement_environment_id();
        let generation = self.provider.metrics_generation();
        match self.default_row_advance(
            document,
            revision,
            style,
            spacing,
            scale,
            environment,
            generation,
            &LayoutRunControl::synchronous(&NeverCancelled),
        ) {
            Ok(height) => Ok(height),
            Err(LayoutComputationError::Layout(error)) => Err(error),
            Err(LayoutComputationError::Cancelled) => {
                unreachable!("synchronous measurement never cancels")
            }
        }
    }

    pub fn clear_caches(&mut self) {
        self.shape_cache.clear();
        // Intrinsic default-font metrics retain no glyphs or native render
        // resources. Keep their independently validated identity so a job
        // reusing positioned rows need not shape merely to recover its basis.
        self.decoration_shape_cache.clear();
        self.unwrapped_summary_cache.clear();
        self.table_cache.clear();
    }

    pub fn set_cache_capacity(&mut self, capacity: usize) {
        self.shape_cache.max_entries = capacity;
        self.decoration_shape_cache.max_entries = capacity;
        self.shape_cache.enforce_limits();
        self.decoration_shape_cache.enforce_limits();
    }

    /// Bound owned shaping payload independently of fragment count. Reducing
    /// a budget immediately evicts old entries, without retiring live layouts.
    pub fn set_shape_cache_byte_budgets(&mut self, text: usize, decorations: usize) {
        self.shape_cache.max_bytes = text;
        self.decoration_shape_cache.max_bytes = decorations;
        self.shape_cache.enforce_limits();
        self.decoration_shape_cache.enforce_limits();
    }

    pub fn shaping_cache_statistics(&self) -> ShapingCacheStatistics {
        self.shape_cache.statistics()
    }

    pub fn decoration_shaping_cache_statistics(&self) -> ShapingCacheStatistics {
        self.decoration_shape_cache.statistics()
    }

    /// Coordinator convenience entry point. Errors remain observable on the
    /// view while its previous valid immutable snapshot stays installed.
    pub fn layout(&mut self, document: &Document, view: &mut ViewLayout) {
        if let Err(error) = self.relayout(document, view) {
            view.last_error = Some(error);
        }
    }

    /// Lay out the whole document now, through the same job pipeline that
    /// serves a viewport. Work is proportional to the document, so this is for
    /// headless callers and tests; a frontend view schedules bounded jobs.
    pub fn relayout(
        &mut self,
        document: &Document,
        view: &mut ViewLayout,
    ) -> Result<(), LayoutError> {
        self.lay_out_whole(
            view,
            (document.id(), document.revision()),
            |view, requirements, job| {
                super::jobs::prepare_whole_document_layout_job(document, view, requirements, job)
            },
        )
    }

    fn lay_out_whole(
        &mut self,
        view: &mut ViewLayout,
        (document_id, document_revision): (DocumentId, Revision),
        prepare: impl FnOnce(
            &mut ViewLayout,
            super::jobs::LayoutProviderRequirements,
            super::jobs::LayoutJobId,
        )
            -> Result<super::jobs::LayoutJobRequest, super::jobs::LayoutJobError>,
    ) -> Result<(), LayoutError> {
        use super::jobs::{
            compute_layout_job, inspect_layout_provider, install_layout_job,
            LayoutExecutionContext, LayoutInstallTarget, LayoutJobError, LayoutJobId,
        };
        let job_error = |error| match error {
            LayoutJobError::Layout(error) => error,
            error => panic!("whole-document layout job failed: {error:?}"),
        };
        let requirements = inspect_layout_provider(self);
        // This layout is outside the caller's job sequence: it borrows the
        // next identifier and returns it, so later jobs keep their numbering.
        let installed = view.last_installed_layout_job;
        let newest = view.active_layout_job().into_iter().chain(installed).max();
        let job = LayoutJobId(
            newest
                .map_or(Some(1), |id| id.0.checked_add(1))
                .ok_or(LayoutError::RevisionExhausted)?,
        );
        let request = prepare(view, requirements, job).map_err(job_error)?;
        let candidate =
            compute_layout_job(self, &request, LayoutExecutionContext::FrontendMainThread)
                .map_err(job_error)?;
        install_layout_job(
            view,
            LayoutInstallTarget {
                document_id,
                document_revision,
                measurement_environment_id: requirements.measurement_environment_id,
                metrics_generation: requirements.metrics_generation,
            },
            candidate,
        )
        .map_err(|rejection| match rejection {
            super::jobs::LayoutJobInstallRejection::Layout(error) => error,
            other => panic!("whole-document layout was rejected: {other:?}"),
        })?;
        view.last_installed_layout_job = installed;
        Ok(())
    }

    /// Snapshot-oriented entry point for a normalized projection whose style
    /// sheet was resolved independently (for example by a background pipeline
    /// job). Lacking the owning projection's semantic index, this compatibility
    /// API treats U+000A as a hard-line boundary. Geometry-only differences do
    /// not enter the shaping cache key.
    pub fn relayout_styled_text(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        text: &str,
        document_styles: DocumentLayoutStyles,
        view: &mut ViewLayout,
    ) -> Result<(), LayoutError> {
        let lines = hard_line_ranges(text, 0);
        self.lay_out_whole(
            view,
            (document_id, document_revision),
            |view, requirements, job| {
                super::jobs::prepare_styled_text_layout_job(
                    (document_id, document_revision),
                    text,
                    lines,
                    document_styles,
                    view,
                    requirements,
                    job,
                )
            },
        )
    }

    /// Compute exact layout for a bounded, contiguous hard-line region. The
    /// supplied text contains only those hard lines (and their intervening
    /// U+000A separators), while every externally visible text coordinate
    /// remains relative to the complete formatted document.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_hard_line_region_cancellable(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        region_text: &str,
        text_origin: usize,
        line_ranges: &[Range<usize>],
        first_hard_line: usize,
        document_hard_line_count: usize,
        document_text_len: usize,
        following_line_range: Option<Range<usize>>,
        document_styles: &DocumentLayoutStyles,
        view: &LayoutJobViewConfiguration,
        cancellation: &dyn LayoutCancellationProbe,
    ) -> Result<RegionalLayoutSnapshot, LayoutComputationError> {
        let line_slices = line_ranges
            .iter()
            .enumerate()
            .map(|(offset, range)| HardLineLayoutSlice {
                indentation_tree: None,
                full_range: range.clone(),
                work_range: range.clone(),
                shaping_context_range: range.clone(),
                hard_line_index: first_hard_line + offset,
                checkpoint: None,
            })
            .collect::<Vec<_>>();
        self.layout_hard_line_slices_cancellable(
            document_id,
            document_revision,
            region_text,
            text_origin,
            &line_slices,
            document_hard_line_count,
            document_text_len,
            following_line_range,
            document_styles,
            view,
            cancellation,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_hard_line_slices_cancellable(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        region_text: &str,
        text_origin: usize,
        line_slices: &[HardLineLayoutSlice],
        document_hard_line_count: usize,
        document_text_len: usize,
        following_line_range: Option<Range<usize>>,
        document_styles: &DocumentLayoutStyles,
        view: &LayoutJobViewConfiguration,
        cancellation: &dyn LayoutCancellationProbe,
    ) -> Result<RegionalLayoutSnapshot, LayoutComputationError> {
        let table_work_before = (
            self.table_cache.measured_cells,
            self.table_cache.measured_text_bytes,
        );
        let control = LayoutRunControl::cancellable(cancellation);
        control.checkpoint()?;
        let Some(first_hard_line) = line_slices.first().map(|line| line.hard_line_index) else {
            return Err(LayoutError::MalformedMeasurement(
                "regional hard-line bounds are inconsistent",
            )
            .into());
        };
        if first_hard_line
            .checked_add(line_slices.len())
            .is_none_or(|end| end > document_hard_line_count)
            || line_slices
                .iter()
                .enumerate()
                .any(|(offset, line)| line.hard_line_index != first_hard_line + offset)
        {
            return Err(LayoutError::MalformedMeasurement(
                "regional hard-line bounds are inconsistent",
            )
            .into());
        }
        let regional_end = text_origin
            .checked_add(region_text.len())
            .ok_or(LayoutError::InvalidTextOffset(text_origin))?;
        if regional_end > document_text_len {
            return Err(LayoutError::InvalidTextOffset(regional_end).into());
        }
        for line in line_slices {
            control.checkpoint()?;
            let valid_range = |range: &Range<usize>| {
                range.start >= text_origin
                    && range.end <= regional_end
                    && range.start <= range.end
                    && region_text.is_char_boundary(range.start - text_origin)
                    && region_text.is_char_boundary(range.end - text_origin)
            };
            if line.full_range.start > line.work_range.start
                || line.work_range.end > line.full_range.end
                || line.work_range.start > line.work_range.end
                || line.shaping_context_range.start > line.work_range.start
                || line.work_range.end > line.shaping_context_range.end
                || !valid_range(&line.work_range)
                || !valid_range(&line.shaping_context_range)
            {
                return Err(LayoutError::MalformedMeasurement(
                    "regional hard-line slice is invalid",
                )
                .into());
            }
            if let Some(checkpoint) = &line.checkpoint {
                if checkpoint.document_id != document_id
                    || checkpoint.document_revision != document_revision
                    || checkpoint.configuration_generation != view.configuration_generation
                    || checkpoint.measurement_environment_id
                        != self.provider.measurement_environment_id()
                    || checkpoint.metrics_generation != self.provider.metrics_generation()
                    || checkpoint.hard_line_index != line.hard_line_index
                    || checkpoint.hard_line_range != line.full_range
                    || checkpoint.next_text_offset != line.work_range.start
                    || (view.wrap && checkpoint.last_candidate_break != Some(line.work_range.start))
                    || !checkpoint.completed_height.is_finite()
                    || checkpoint.completed_height < 0.0
                    || !checkpoint.cumulative_advance.is_finite()
                    || checkpoint.cumulative_advance < 0.0
                    || !checkpoint.code_wrap_indent.is_finite()
                    || checkpoint.code_wrap_indent < 0.0
                {
                    return Err(LayoutError::MalformedMeasurement(
                        "long-line checkpoint does not match captured dependencies",
                    )
                    .into());
                }
            } else if line.work_range.start != line.full_range.start {
                return Err(LayoutError::MalformedMeasurement(
                    "a partial hard line requires an exact break checkpoint",
                )
                .into());
            }
        }
        let requested_end = first_hard_line + line_slices.len();
        let reaches_last_line_end = line_slices
            .last()
            .is_some_and(|line| line.work_range.end == line.full_range.end);
        if ((requested_end < document_hard_line_count) && reaches_last_line_end)
            != following_line_range.is_some()
        {
            return Err(LayoutError::MalformedMeasurement(
                "regional layout requires exactly one following-line style context",
            )
            .into());
        }

        let default_style = if view.default_style_is_override {
            view.default_style.clone()
        } else {
            document_styles.default_shaping_style.clone()
        };
        if !default_style.is_valid() {
            return Err(LayoutError::InvalidStyle.into());
        }
        let style_runs = if view.style_runs_are_override {
            view.style_runs.as_slice()
        } else {
            document_styles.shaping_runs.as_slice()
        };
        validate_style_runs_structure(style_runs)?;

        let document_insets = document_styles.document_insets;
        let content_insets = add_insets(view.insets, document_insets);
        let usable_width = usable_width(view.width, content_insets);
        let paragraph_styles = &document_styles.paragraphs;
        let mut line_paragraphs = Vec::with_capacity(line_slices.len());
        let mut local_line_ranges = Vec::with_capacity(line_slices.len());
        let mut local_context_ranges = Vec::with_capacity(line_slices.len());
        for line in line_slices {
            control.checkpoint()?;
            line_paragraphs.push(resolve_flow_line_paragraph(
                &line.full_range,
                paragraph_styles,
                &default_style,
                document_styles.table_context.as_ref(),
            )?);
            local_line_ranges
                .push((line.work_range.start - text_origin)..(line.work_range.end - text_origin));
            local_context_ranges.push(
                (line.shaping_context_range.start - text_origin)
                    ..(line.shaping_context_range.end - text_origin),
            );
        }
        control.checkpoint()?;
        let following_paragraph = following_line_range
            .as_ref()
            .map(|line| {
                resolve_flow_line_paragraph(
                    line,
                    paragraph_styles,
                    &default_style,
                    document_styles.table_context.as_ref(),
                )
            })
            .transpose()?;

        let render_run_policy = self.provider.render_run_policy();
        let mut line_inputs = line_slices
            .iter()
            .enumerate()
            .map(|(offset, slice)| {
                line_layout_inputs(
                    &slice.full_range,
                    &line_paragraphs[offset],
                    line_paragraphs
                        .get(offset + 1)
                        .or(following_paragraph.as_ref()),
                    style_runs,
                    document_styles,
                )
            })
            .collect::<Vec<_>>();
        for (input, slice) in line_inputs.iter_mut().zip(line_slices) {
            input.aligned_indent_width = self
                .aligned_indent_width_for_line(
                    slice.full_range.start,
                    view,
                    &document_styles.whitespace_shaping_style,
                    document_id,
                    document_revision,
                    &control,
                )?
                .map(f64::to_bits);
        }
        let cached_any_line = |offset: usize, slice: &HardLineLayoutSlice| {
            view.cached_lines
                .get(&slice.hard_line_index)
                .filter(|cached| {
                    cached.render_run_policy == render_run_policy
                        && cached.hard_line_range == slice.full_range
                        && cached.text_coverage == slice.work_range
                        && slice.checkpoint.is_none()
                        && cached.inputs == line_inputs[offset]
                })
        };
        // Table rows depend on the whole table's widths and are validated
        // separately against the current measurements.
        let cached_line = |offset: usize, slice: &HardLineLayoutSlice| {
            if document_styles
                .table_context
                .as_ref()
                .is_some_and(|context| context.contains_line(&slice.full_range))
            {
                return None;
            }
            cached_any_line(offset, slice)
        };
        let mut reused_table_lines = vec![false; line_slices.len()];
        if let Some(context) = &document_styles.table_context {
            for (offset, slice) in line_slices.iter().enumerate() {
                if let Some(cached) = cached_any_line(offset, slice)
                    .filter(|_| context.contains_line(&slice.full_range))
                {
                    reused_table_lines[offset] = self.table_line_reusable(
                        context,
                        &slice.full_range,
                        document_id,
                        document_revision,
                        view,
                        cached,
                    );
                }
            }
        }
        let fragment_ranges: Vec<Vec<Range<usize>>> = local_line_ranges
            .iter()
            .zip(line_slices)
            .enumerate()
            .map(|(offset, (line, slice))| {
                if document_styles
                    .table_context
                    .as_ref()
                    .is_some_and(|context| context.contains_line(&slice.full_range))
                    || cached_line(offset, slice).is_some()
                {
                    Ok(Vec::new())
                } else {
                    fragment_range_at_graphemes(region_text, line.clone(), &control)
                }
            })
            .collect::<Result<_, _>>()?;
        let mut flat_fragment_ranges = Vec::new();
        let mut fragment_default_styles = Vec::new();
        let mut fragment_base_directions = Vec::new();
        let mut fragment_line_bounds = Vec::new();
        for (offset, ((ranges, paragraph), line)) in fragment_ranges
            .iter()
            .zip(&line_paragraphs)
            .zip(&local_context_ranges)
            .enumerate()
        {
            let style = if view.default_style_is_override {
                &default_style
            } else {
                &paragraph.style.default_shaping_style
            };
            let right_to_left = line_slices[offset].checkpoint.as_ref().map_or_else(
                || {
                    paragraph_is_right_to_left(
                        &paragraph.style,
                        &region_text[line.clone()],
                        text_origin + line.start,
                    )
                },
                |checkpoint| checkpoint.right_to_left,
            );
            let direction = if right_to_left {
                TextDirection::RightToLeft
            } else {
                TextDirection::LeftToRight
            };
            for (index, range) in ranges.iter().enumerate() {
                if index % MAX_CANCELLABLE_SHAPE_BATCH_FRAGMENTS == 0 {
                    control.checkpoint()?;
                }
                flat_fragment_ranges.push(range.clone());
                fragment_default_styles.push(style.clone());
                fragment_base_directions.push(direction);
                fragment_line_bounds.push(line.clone());
            }
        }

        let mut work_statistics = LayoutWorkStatistics {
            segmented_text_bytes: line_slices.iter().map(|line| line.work_range.len()).sum(),
            shaping_fragment_count: flat_fragment_ranges.len(),
            maximum_shaping_fragment_bytes: flat_fragment_ranges
                .iter()
                .map(Range::len)
                .max()
                .unwrap_or(0),
            ..LayoutWorkStatistics::default()
        };

        let measurement_environment_id = self.provider.measurement_environment_id();
        let metrics_generation = self.provider.metrics_generation();
        let whitespace_unit = document_styles.whitespace_shaping_style.size * view.scale * 0.5;
        let shaped = self.shape_ranges_with_origin(
            document_id,
            document_revision,
            region_text,
            &flat_fragment_ranges,
            &fragment_line_bounds,
            text_origin,
            style_runs,
            &document_styles.inline_images,
            &fragment_default_styles,
            &fragment_base_directions,
            view.scale,
            measurement_environment_id,
            metrics_generation,
            &control,
        )?;
        control.checkpoint()?;
        if self.provider.measurement_environment_id() != measurement_environment_id {
            return Err(LayoutError::MeasurementEnvironmentChangedDuringShape.into());
        }
        if self.provider.metrics_generation() != metrics_generation {
            return Err(LayoutError::MetricsChangedDuringShape.into());
        }

        let layout_revision = LayoutRevision::allocate()?;
        let mut diagnostics: Vec<_> = shaped
            .iter()
            .flat_map(|fragment| fragment.diagnostics.iter().cloned())
            .collect();
        diagnostics.extend(document_styles.recovery_diagnostic.iter().cloned());
        // Discover active-row contributions before positioning any row, so a
        // later visible maximum cannot leave earlier cells at stale widths.
        if let Some(context) = &document_styles.table_context {
            for (index, slice) in line_slices.iter().enumerate() {
                if context.contains_line(&slice.full_range) && !reused_table_lines[index] {
                    self.table_line(
                        context,
                        &slice.full_range,
                        document_id,
                        document_revision,
                        view,
                        slice.hard_line_index,
                        layout_revision,
                        content_insets,
                        &line_paragraphs[index].style,
                        0.,
                        true,
                        &control,
                    )?;
                }
            }
        }
        let mut fragment_cursor = 0usize;
        let mut lines = Vec::with_capacity(line_slices.len());

        for (line_offset, line_slice) in line_slices.iter().enumerate() {
            control.checkpoint()?;
            let hard_line_index = line_slice.hard_line_index;
            let cached = if reused_table_lines[line_offset] {
                cached_any_line(line_offset, line_slice)
            } else {
                cached_line(line_offset, line_slice)
            };
            if let Some(context) = document_styles
                .table_context
                .as_ref()
                .filter(|_| !reused_table_lines[line_offset])
            {
                let paragraph = &line_paragraphs[line_offset];
                let origin = if starts_document(hard_line_index, &paragraph.style) {
                    (content_insets.top + block_box::before(&paragraph.style) * view.scale).max(0.)
                } else {
                    0.
                };
                if let Some((mut rows, height)) = self.table_line(
                    context,
                    &line_slice.full_range,
                    document_id,
                    document_revision,
                    view,
                    hard_line_index,
                    layout_revision,
                    content_insets,
                    &paragraph.style,
                    origin,
                    false,
                    &control,
                )? {
                    let next = line_paragraphs
                        .get(line_offset + 1)
                        .or(following_paragraph.as_ref())
                        .filter(|_| !ends_document(&paragraph.style));
                    let (height, gap) = table_line_flow_height(
                        height + origin,
                        &rows,
                        paragraph,
                        next,
                        content_insets.bottom,
                        view.scale,
                    );
                    if let Some(row) = rows.first_mut().filter(|row| row.table_cell.is_some()) {
                        decorate_block_row(
                            row,
                            &paragraph.style,
                            gap,
                            content_insets.left,
                            usable_width,
                            view.scale,
                            paragraph.style.base_direction == WritingDirection::RightToLeft,
                        );
                        self.shape_alert_titles(
                            row,
                            &paragraph.style,
                            document_id,
                            document_revision,
                            view.scale,
                            &control,
                        )?;
                    }
                    lines.push(
                        RegionalHardLineLayout {
                            layout_revision,
                            hard_line_index,
                            hard_line_range: line_slice.full_range.clone(),
                            text_coverage: line_slice.full_range.clone(),
                            rows,
                            height: f64::from(height),
                            height_is_exact: true,
                            next_checkpoint: None,
                            diagnostics: Vec::new(),
                            render_run_policy,
                            inputs: line_inputs[line_offset].clone(),
                            elided: 0,
                        }
                        .into_retained(),
                    );
                    continue;
                }
            }
            if let Some(cached) = cached {
                // Caret stops carry no snapshot identity: share the line.
                diagnostics.extend(cached.diagnostics.iter().cloned());
                lines.push(cached.clone());
                continue;
            }
            let line_range = &line_slice.work_range;
            let paragraph = &line_paragraphs[line_offset];
            let count = fragment_ranges[line_offset].len();
            let line_fragments = &shaped[fragment_cursor..fragment_cursor + count];
            fragment_cursor += count;
            let extends_past_work = line_slice.work_range.end < line_slice.full_range.end;
            let (mut clusters, empty_metrics) = flatten_line_fragments_for_slice(
                line_range,
                line_fragments,
                extends_past_work,
                &control,
            )?;
            let whitespace_leading = line_slice
                .checkpoint
                .as_ref()
                .is_none_or(|c| c.whitespace_leading);
            let line_default_style = if view.default_style_is_override {
                &default_style
            } else {
                &paragraph.style.default_shaping_style
            };
            let (_, _, tab_units) = self.layout_whitespace_clusters(
                &mut clusters,
                region_text,
                text_origin,
                &view.whitespace,
                whitespace_unit,
                if view.default_style_is_override {
                    &default_style
                } else {
                    &paragraph.style.default_shaping_style
                },
                style_runs,
                view.scale,
                document_id,
                document_revision,
                &control,
                whitespace_leading,
                line_slice
                    .checkpoint
                    .as_ref()
                    .map_or(0.0, |c| c.cumulative_advance),
            )?;
            self.align_indent_clusters(
                &mut clusters,
                line_slice.full_range.start,
                view,
                &document_styles.whitespace_shaping_style,
                document_id,
                document_revision,
                &control,
            )?;
            let right_to_left = line_slice.checkpoint.as_ref().map_or_else(
                || {
                    paragraph_is_right_to_left(
                        &paragraph.style,
                        &region_text[local_context_ranges[line_offset].clone()],
                        line_slice.shaping_context_range.start,
                    )
                },
                |checkpoint| checkpoint.right_to_left,
            );
            let (paragraph_first_box, continuation_box) = paragraph_row_boxes(
                content_insets.left,
                usable_width,
                &paragraph.style,
                right_to_left,
                view.scale,
            );
            fit_inline_images(
                &mut clusters,
                &document_styles.inline_images,
                continuation_box.width,
                view.scale,
            );
            let first_row_box = if line_slice.checkpoint.is_none() && paragraph.is_first_hard_line {
                list_first_row_box(
                    paragraph_first_box,
                    continuation_box,
                    &paragraph.style,
                    &clusters,
                    right_to_left,
                )
            } else {
                continuation_box
            };
            let code_wrap_indent = if view.wrap && view.whitespace.format.is_code() {
                if let Some(checkpoint) = &line_slice.checkpoint {
                    checkpoint.code_wrap_indent
                } else {
                    let leading = if extends_past_work
                        && region_text[local_line_ranges[line_offset].clone()]
                            .bytes()
                            .all(|byte| byte == b' ' || byte == b'\t')
                    {
                        let tree = line_slice.indentation_tree.as_ref().ok_or(
                            LayoutError::MalformedMeasurement(
                                "a partial Code indent requires its text snapshot",
                            ),
                        )?;
                        let (leading, prefix_statistics) = self.code_leading_indent_from_tree(
                            tree,
                            &line_slice.full_range,
                            view,
                            whitespace_unit,
                            &document_styles.whitespace_shaping_style,
                            line_default_style,
                            style_runs,
                            document_id,
                            document_revision,
                            &control,
                        )?;
                        work_statistics.segmented_text_bytes +=
                            prefix_statistics.segmented_text_bytes;
                        work_statistics.shaping_fragment_count +=
                            prefix_statistics.shaping_fragment_count;
                        work_statistics.maximum_shaping_fragment_bytes = work_statistics
                            .maximum_shaping_fragment_bytes
                            .max(prefix_statistics.maximum_shaping_fragment_bytes);
                        leading
                    } else {
                        whitespace_geometry::leading_indent_advance(
                            &clusters,
                            region_text,
                            text_origin,
                        )
                    };
                    let extra = self.code_wrap_extra_indent(
                        line_slice.full_range.start,
                        view,
                        &document_styles.whitespace_shaping_style,
                        line_default_style,
                        style_runs,
                        document_id,
                        document_revision,
                        &control,
                    )?;
                    (leading + f64::from(extra)) as f32
                }
            } else {
                0.0
            };
            if !code_wrap_indent.is_finite() {
                return Err(LayoutError::InvalidGeometry.into());
            }
            let continuation_box =
                code_continuation_box(continuation_box, code_wrap_indent, right_to_left);
            let first_row_box = if line_slice.checkpoint.is_some() {
                continuation_box
            } else {
                first_row_box
            };
            let wrap_break_state = line_slice.checkpoint.as_ref().map_or_else(
                || WrapBreakState::new(view.whitespace.format.is_code()),
                |checkpoint| checkpoint.wrap_break_state,
            );
            let breaks = if view.wrap {
                line_break_opportunities_for_slice(
                    &region_text[local_context_ranges[line_offset].clone()],
                    line_slice.shaping_context_range.start,
                    line_slice.work_range.start,
                    wrap_break_state,
                    &control,
                )?
            } else {
                BTreeSet::new()
            };
            let mut row_cluster_ranges = wrap_cluster_ranges(
                &clusters,
                first_row_box.width,
                continuation_box.width,
                view.wrap,
                &breaks,
                &control,
            )?;
            work_statistics.wrapped_cluster_count = work_statistics
                .wrapped_cluster_count
                .saturating_add(clusters.len());
            work_statistics.maximum_wrap_checkpoint_clusters = work_statistics
                .maximum_wrap_checkpoint_clusters
                .max(clusters.len().min(CANCELLATION_CLUSTER_BATCH));
            if extends_past_work {
                // A real break at the capture edge is not enough: if this row
                // still has room, following text might fit. Publish it only
                // when the normal wrapper would stop here without lookahead.
                // Oversized first words already reach their first real break.
                if let Some(range) = row_cluster_ranges.last() {
                    let available = if row_cluster_ranges.len() == 1 {
                        first_row_box.width
                    } else {
                        continuation_box.width
                    };
                    let mut width = 0.0;
                    for (index, cluster) in clusters[range.clone()].iter().enumerate() {
                        if index % CANCELLATION_CLUSTER_BATCH == 0 {
                            control.checkpoint()?;
                        }
                        width += cluster.advance;
                    }
                    if !breaks.contains(&clusters[range.end - 1].text_range.end)
                        || width < available
                    {
                        row_cluster_ranges.pop();
                    }
                }
                if row_cluster_ranges.is_empty() {
                    return Err(LayoutError::LongLineSliceNeedsMoreText {
                        text_offset: line_slice.work_range.start,
                    }
                    .into());
                }
            }
            let mut rows = Vec::new();
            let starting_row = line_slice
                .checkpoint
                .as_ref()
                .map_or(0, |checkpoint| checkpoint.completed_visual_rows);
            let (hard_line_origin, limited_origin) = block_box::editable_flow_position(
                None,
                if starts_document(hard_line_index, &paragraph.style) {
                    content_insets.top + block_box::before(&paragraph.style) * view.scale
                } else {
                    0.
                },
                view.scale,
            );
            if limited_origin && line_slice.checkpoint.is_none() {
                diagnostics.push(ShapingDiagnostic {
                    text_range: line_range.clone(),
                    message: block_box::REVERSE_FLOW_DIAGNOSTIC.into(),
                });
            }
            let mut y = line_slice.checkpoint.as_ref().map_or_else(
                || hard_line_origin,
                |checkpoint| checkpoint.completed_height,
            );

            if clusters.is_empty() {
                let line_advance =
                    line_advance(empty_metrics.height(), paragraph.style.line_spacing);
                let x = aligned_row_x(first_row_box, 0.0, paragraph.style.alignment, right_to_left);
                let point_downstream = CaretPoint {
                    document_id,
                    document_revision,
                    layout_revision,
                    text_offset: line_range.start,
                    affinity: BoundaryAffinity::Downstream,
                };
                let point_upstream = CaretPoint {
                    affinity: BoundaryAffinity::Upstream,
                    ..point_downstream
                };
                rows.push(VisualRow {
                    table_cell: None,
                    table_widths_are_exact: None,
                    paragraph_id: paragraph.paragraph_id,
                    hard_line_index,
                    fragment_index: starting_row,
                    hard_line_range: line_slice.full_range.clone(),
                    text_range: line_range.clone(),
                    y,
                    baseline: y + empty_metrics.ascent,
                    ascent: empty_metrics.ascent,
                    descent: empty_metrics.descent,
                    leading: empty_metrics.leading,
                    line_advance,
                    width: 0.0,
                    paragraph_content_x: first_row_box.x,
                    paragraph_content_width: first_row_box.width,
                    wrapped_from_previous: starting_row > 0,
                    wraps_to_next: false,
                    clusters: Vec::new(),
                    decorations: Vec::new(),
                    carets: vec![
                        PositionedCaret {
                            point: point_downstream.into(),
                            x,
                            row_index: 0,
                        },
                        PositionedCaret {
                            point: point_upstream.into(),
                            x,
                            row_index: 0,
                        },
                    ],
                });
                if paragraph.is_first_hard_line && starting_row == 0 {
                    self.decorate_list_row(
                        rows.last_mut().unwrap(),
                        &paragraph.style,
                        right_to_left,
                        document_id,
                        document_revision,
                        view.default_style_is_override
                            .then_some(&view.default_style),
                        view.scale,
                        measurement_environment_id,
                        metrics_generation,
                        &control,
                    )?;
                }
                decorate_quote_row(rows.last_mut().unwrap(), &paragraph.style, view.scale);
                y += rows.last().unwrap().height();
            } else {
                for (relative_row, cluster_range) in row_cluster_ranges.iter().enumerate() {
                    control.checkpoint()?;
                    let row_in_line = starting_row + relative_row;
                    let rows_in_line =
                        starting_row + row_cluster_ranges.len() + usize::from(extends_past_work);
                    let mut row = position_row(
                        &clusters[cluster_range.clone()],
                        paragraph.paragraph_id,
                        if relative_row == 0 {
                            first_row_box
                        } else {
                            continuation_box
                        },
                        &paragraph.style,
                        right_to_left,
                        empty_metrics.height(),
                        hard_line_index,
                        line_slice.full_range.clone(),
                        relative_row,
                        row_in_line,
                        rows_in_line,
                        y,
                        document_id,
                        document_revision,
                        layout_revision,
                        &control,
                    )?;
                    attach_whitespace_units(&mut row, &tab_units);
                    if paragraph.is_first_hard_line && row_in_line == 0 {
                        self.decorate_list_row(
                            &mut row,
                            &paragraph.style,
                            right_to_left,
                            document_id,
                            document_revision,
                            view.default_style_is_override
                                .then_some(&view.default_style),
                            view.scale,
                            measurement_environment_id,
                            metrics_generation,
                            &control,
                        )?;
                    }
                    decorate_quote_row(&mut row, &paragraph.style, view.scale);
                    y += row.height();
                    work_statistics.positioned_cluster_count = work_statistics
                        .positioned_cluster_count
                        .saturating_add(cluster_range.len());
                    work_statistics.maximum_position_checkpoint_clusters = work_statistics
                        .maximum_position_checkpoint_clusters
                        .max(cluster_range.len().min(CANCELLATION_CLUSTER_BATCH));
                    rows.push(row);
                }
            }

            let next_paragraph = line_paragraphs
                .get(line_offset + 1)
                .or(following_paragraph.as_ref())
                .filter(|_| !ends_document(&paragraph.style));
            let mut resolved_gap = 0.;
            if !extends_past_work {
                if let Some(next) = next_paragraph {
                    if starts_new_paragraph(paragraph, next) {
                        let (position, limited) = block_box::editable_flow_position(
                            rows.last().map(|row| row.y),
                            y + block_box::between(&paragraph.style, &next.style) * view.scale,
                            view.scale,
                        );
                        resolved_gap = position - y;
                        y = position;
                        if limited {
                            diagnostics.push(ShapingDiagnostic {
                                text_range: line_range.clone(),
                                message: block_box::REVERSE_FLOW_DIAGNOSTIC.into(),
                            });
                        }
                    }
                }
            }
            let plan = BlockDecorationPlan::new(
                &paragraph.style,
                content_insets.left,
                usable_width,
                view.scale,
                right_to_left,
            );
            for row in &mut rows {
                decorate_block_row_with(row, &paragraph.style, &plan, resolved_gap);
                self.shape_alert_titles(
                    row,
                    &paragraph.style,
                    document_id,
                    document_revision,
                    view.scale,
                    &control,
                )?;
            }
            if !extends_past_work && next_paragraph.is_none() {
                y = document_end_extent(
                    y,
                    rows.last(),
                    block_box::after(&paragraph.style) * view.scale,
                    content_insets.bottom,
                );
            }
            let height = f64::from(y);
            if !height.is_finite() || height <= 0.0 {
                return Err(LayoutError::HeightIndex(
                    ViewHeightIndexError::InconsistentLayoutSnapshot(
                        "regional hard-line height must be finite and positive",
                    ),
                )
                .into());
            }
            let text_coverage_end = rows.last().map_or(line_range.end, |row| row.text_range.end);
            let consumed_advance = row_cluster_ranges
                .iter()
                .flat_map(|range| &clusters[range.clone()])
                .map(|cluster| f64::from(cluster.advance))
                .sum::<f64>();
            let mut next_wrap_break_state = wrap_break_state;
            if extends_past_work {
                for (index, character) in region_text
                    [line_range.start - text_origin..text_coverage_end - text_origin]
                    .chars()
                    .enumerate()
                {
                    if index % CANCELLATION_CLUSTER_BATCH == 0 {
                        control.checkpoint()?;
                    }
                    next_wrap_break_state.push(character);
                }
            }
            let next_checkpoint = extends_past_work.then(|| LongLineLayoutCheckpoint {
                wrap_break_state: next_wrap_break_state,
                code_wrap_indent,
                whitespace_leading: whitespace_leading
                    && region_text[line_range.start - text_origin..text_coverage_end - text_origin]
                        .bytes()
                        .all(|b| b == b' ' || b == b'\t'),
                document_id,
                document_revision,
                configuration_generation: view.configuration_generation,
                geometry_generation: view.geometry_generation,
                measurement_environment_id,
                metrics_generation,
                hard_line_index,
                hard_line_range: line_slice.full_range.clone(),
                next_text_offset: text_coverage_end,
                completed_visual_rows: starting_row + rows.len(),
                completed_height: y,
                cumulative_advance: line_slice
                    .checkpoint
                    .as_ref()
                    .map_or(0.0, |checkpoint| checkpoint.cumulative_advance)
                    + consumed_advance,
                last_candidate_break: breaks
                    .contains(&text_coverage_end)
                    .then_some(text_coverage_end),
                continuation_width: continuation_box.width,
                right_to_left,
            });
            lines.push(
                RegionalHardLineLayout {
                    render_run_policy,
                    elided: 0,
                    diagnostics: diagnostics
                        .iter()
                        .filter(|diagnostic| {
                            (diagnostic.text_range.start < text_coverage_end
                                && line_range.start < diagnostic.text_range.end)
                                || (diagnostic.text_range.is_empty()
                                    && line_range.start <= diagnostic.text_range.start
                                    && diagnostic.text_range.start <= text_coverage_end)
                        })
                        .cloned()
                        .collect(),
                    layout_revision,
                    hard_line_index,
                    hard_line_range: line_slice.full_range.clone(),
                    text_coverage: line_range.start..text_coverage_end,
                    rows,
                    height,
                    height_is_exact: !extends_past_work,
                    next_checkpoint,
                    inputs: line_inputs[line_offset].clone(),
                }
                .into_retained(),
            );
        }

        let paint_start = lines.first().expect("nonempty range").text_coverage.start;
        let paint_end = lines.last().expect("nonempty range").text_coverage.end;
        if self.provider.measurement_environment_id() != measurement_environment_id {
            return Err(LayoutError::MeasurementEnvironmentChangedDuringShape.into());
        }
        if self.provider.metrics_generation() != metrics_generation {
            return Err(LayoutError::MetricsChangedDuringShape.into());
        }
        let mut paint_runs = document_styles
            .paint_runs
            .iter()
            .filter(|run| run.text_range.start < paint_end && paint_start < run.text_range.end)
            .cloned()
            .collect();
        normalize_search_paint(
            &mut paint_runs,
            &document_styles.default_paint,
            lines
                .iter()
                .flat_map(|line| &line.rows)
                .flat_map(|row| &row.clusters)
                .map(|cluster| &cluster.text_range),
            document_styles.search_paint_overlay.as_ref(),
        );
        let hard_lines = first_hard_line..requested_end;
        let coverage_ranges = lines
            .iter()
            .map(|line| line.text_coverage.clone())
            .collect::<Vec<_>>();
        let grapheme_boundaries = boundaries_in_ordered_ranges(
            logical_grapheme_boundaries(region_text, text_origin, &control)?,
            &coverage_ranges,
            &control,
        )?;
        diagnostics.retain(|diagnostic| {
            coverage_ranges.iter().any(|range| {
                diagnostic.text_range.start < range.end && range.start < diagnostic.text_range.end
                    || (diagnostic.text_range.is_empty()
                        && range.start <= diagnostic.text_range.start
                        && diagnostic.text_range.start <= range.end)
            })
        });
        work_statistics.table_measured_cells = self
            .table_cache
            .measured_cells
            .saturating_sub(table_work_before.0);
        work_statistics.table_measured_text_bytes = self
            .table_cache
            .measured_text_bytes
            .saturating_sub(table_work_before.1);
        let default_row_advance = self.default_row_advance(
            document_id,
            document_revision,
            if view.default_style_is_override {
                &default_style
            } else {
                &document_styles.whitespace_shaping_style
            },
            document_styles.default_line_spacing,
            view.scale,
            measurement_environment_id,
            metrics_generation,
            &control,
        )?;
        let result = RegionalLayoutSnapshot {
            whitespace_unit,
            default_row_advance,
            default_font_metrics: self.default_font_metrics.clone(),
            revision: layout_revision,
            document_id,
            document_revision,
            configuration_generation: view.configuration_generation,
            measurement_environment_id,
            metrics_generation,
            hard_lines,
            document_hard_line_count,
            document_text_len,
            viewport_width: view.width,
            viewport_height: view.height,
            usable_width,
            content_insets,
            document_insets,
            document_style_revision: Some(document_styles.style_sheet_revision),
            canvas_background: document_styles.canvas_background,
            canvas_background_is_default: document_styles.canvas_background_is_default,
            default_paint: document_styles.default_paint.clone(),
            paint_runs,
            lines,
            diagnostics,
            grapheme_boundaries,
            work_statistics,
            horizontal_materialization: None,
        };
        control.checkpoint()?;
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_ranges(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        text: &str,
        ranges: &[Range<usize>],
        hard_line_bounds: &[Range<usize>],
        style_runs: &[ShapeStyleRun],
        inline_images: &[ShapeInlineImage],
        default_styles: &[ResolvedTextStyle],
        paragraph_base_directions: &[TextDirection],
        scale: f32,
        measurement_environment_id: MeasurementEnvironmentId,
        metrics_generation: MetricsGeneration,
        control: &LayoutRunControl<'_>,
    ) -> Result<Vec<ShapedFragment>, LayoutComputationError> {
        self.shape_ranges_with_origin(
            document_id,
            document_revision,
            text,
            ranges,
            hard_line_bounds,
            0,
            style_runs,
            inline_images,
            default_styles,
            paragraph_base_directions,
            scale,
            measurement_environment_id,
            metrics_generation,
            control,
        )
    }

    pub(super) fn reuse_captured_font_metrics(&mut self, view: &LayoutJobViewConfiguration) {
        if let Some(metrics) = &view.default_font_metrics {
            self.default_font_metrics = Some(metrics.clone());
        }
    }

    /// Measure only the unstyled ordinary paragraph font. Reusing the bounded
    /// shaping cache keeps this constant work independent of visible content.
    #[allow(clippy::too_many_arguments)]
    fn default_row_advance(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        style: &ResolvedTextStyle,
        spacing: LineSpacing,
        scale: f32,
        measurement_environment_id: MeasurementEnvironmentId,
        metrics_generation: MetricsGeneration,
        control: &LayoutRunControl<'_>,
    ) -> Result<f32, LayoutComputationError> {
        control.checkpoint()?;
        // Default metrics describe the request's font, independently of its
        // authored spans, images or paragraph direction. Reuse an ordinary
        // shaping request with exactly this font and measurement identity.
        let render_run_policy = self.provider.render_run_policy();
        let cached_height = self
            .default_font_metrics
            .as_ref()
            .filter(|entry| {
                entry.style == *style
                    && entry.scale_bits == scale.to_bits()
                    && entry.measurement_environment_id == measurement_environment_id
                    && entry.metrics_generation == metrics_generation
                    && entry.render_run_policy == render_run_policy
            })
            .map(|entry| entry.height);
        let natural_height = match cached_height {
            Some(height) => height,
            None => match self
                .shape_cache
                .entries
                .iter()
                .rev()
                .find_map(|(entry, _)| {
                    (entry.default_style == *style
                        && entry.scale_bits == scale.to_bits()
                        && entry.measurement_environment_id == measurement_environment_id
                        && entry.metrics_generation == metrics_generation
                        && entry.render_run_policy == render_run_policy)
                        .then(|| entry.fragment.default_metrics.height())
                }) {
                Some(height) => height,
                None => self.shape_ranges_with_origin(
                    document_id,
                    document_revision,
                    "",
                    &[0..0],
                    &[0..0],
                    0,
                    &[],
                    &[],
                    std::slice::from_ref(style),
                    &[TextDirection::LeftToRight],
                    scale,
                    measurement_environment_id,
                    metrics_generation,
                    control,
                )?[0]
                    .default_metrics
                    .height(),
            },
        };
        if self.provider.measurement_environment_id() != measurement_environment_id {
            return Err(LayoutError::MeasurementEnvironmentChangedDuringShape.into());
        }
        if self.provider.metrics_generation() != metrics_generation {
            return Err(LayoutError::MetricsChangedDuringShape.into());
        }
        let advance = line_advance(natural_height, spacing);
        if !advance.is_finite() || advance <= 0.0 {
            return Err(LayoutError::InvalidGeometry.into());
        }
        if cached_height.is_none() {
            self.default_font_metrics = Some(DefaultFontMetrics {
                style: style.clone(),
                scale_bits: scale.to_bits(),
                measurement_environment_id,
                metrics_generation,
                render_run_policy,
                height: natural_height,
            });
        }
        Ok(advance)
    }

    /// Replace each alert title placeholder with clusters shaped in its
    /// Heading 4 style and centered on the band, through the same bounded
    /// furniture cache as list labels.
    fn shape_alert_titles(
        &mut self,
        row: &mut VisualRow,
        paragraph: &ParagraphLayoutStyle,
        document_id: DocumentId,
        document_revision: Revision,
        scale: f32,
        control: &LayoutRunControl<'_>,
    ) -> Result<(), LayoutComputationError> {
        while let Some(index) = row.decorations.iter().position(|item| {
            matches!(item.kind, DecorationKind::AlertTitle { .. })
                && item.render_run.is_none()
                && !item.text.is_empty()
        }) {
            let placeholder = row.decorations.remove(index);
            let Some(alert) = paragraph
                .containers
                .iter()
                .find(|container| {
                    Some(DecorationOwner::Container(container.id)) == placeholder.owner
                })
                .and_then(|container| container.style.alert.as_ref())
            else {
                continue;
            };
            let mut style = alert.style.clone();
            style.direction = TextDirection::LeftToRight;
            let text = placeholder.text.clone();
            std::mem::swap(&mut self.shape_cache, &mut self.decoration_shape_cache);
            let result = self.shape_ranges_with_origin(
                document_id,
                document_revision,
                &text,
                &[0..text.len()],
                &[0..text.len()],
                0,
                &[],
                &[],
                std::slice::from_ref(&style),
                &[TextDirection::LeftToRight],
                scale,
                self.provider.measurement_environment_id(),
                self.provider.metrics_generation(),
                control,
            );
            std::mem::swap(&mut self.shape_cache, &mut self.decoration_shape_cache);
            let fragments = result?;
            let shaped = &fragments[0];
            let ascent = shaped
                .clusters
                .iter()
                .map(|cluster| cluster.metrics.ascent)
                .fold(shaped.default_metrics.ascent, f32::max);
            let descent = shaped
                .clusters
                .iter()
                .map(|cluster| cluster.metrics.descent)
                .fold(shaped.default_metrics.descent, f32::max);
            let bounds = placeholder.typographic_bounds;
            let baseline = bounds.y + (bounds.height - ascent - descent) * 0.5 + ascent;
            let mut x = placeholder.x;
            let mut clusters = Vec::with_capacity(shaped.clusters.len());
            for cluster_index in fragment_visual_order(&shaped.clusters) {
                let cluster = &shaped.clusters[cluster_index];
                clusters.push(PositionedDecoration {
                    kind: placeholder.kind,
                    owner: placeholder.owner,
                    text: text[cluster.text_range.clone()].into(),
                    x,
                    advance: cluster.advance,
                    typographic_bounds: position_shaped_bounds(
                        cluster.typographic_bounds,
                        x,
                        baseline,
                    ),
                    ink_bounds: position_shaped_bounds(cluster.ink_bounds, x, baseline),
                    render_run: cluster.render_run.clone(),
                    paint: placeholder.paint.clone(),
                    font_size: placeholder.font_size,
                    baseline,
                });
                x += cluster.advance;
            }
            row.decorations.splice(index..index, clusters);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn decorate_list_row(
        &mut self,
        row: &mut VisualRow,
        paragraph: &ParagraphLayoutStyle,
        right_to_left: bool,
        document_id: DocumentId,
        document_revision: Revision,
        override_style: Option<&ResolvedTextStyle>,
        scale: f32,
        environment: MeasurementEnvironmentId,
        metrics: MetricsGeneration,
        control: &LayoutRunControl<'_>,
    ) -> Result<(), LayoutComputationError> {
        let Some(marker) = &paragraph.list_marker_decoration else {
            return Ok(());
        };
        // The trailing measured space is the gutter gap, never document text.
        // A capital plus a space obtains the paragraph font's native cap height
        // and gutter gap through the same bounded furniture shaping cache.
        let text = if paragraph.task_checkbox.is_some() {
            "H ".to_owned()
        } else {
            format!("{marker} ")
        };
        let mut style = override_style
            .unwrap_or(&paragraph.default_shaping_style)
            .clone();
        // A decimal label is an isolated left-to-right run even in an RTL item.
        style.direction = TextDirection::LeftToRight;
        // Furniture has a separate bounded cache: many distinct ordinals must
        // never evict reusable prose fragments (or vice versa).
        std::mem::swap(&mut self.shape_cache, &mut self.decoration_shape_cache);
        let result = self.shape_ranges_with_origin(
            document_id,
            document_revision,
            &text,
            &[0..text.len()],
            &[0..text.len()],
            0,
            &[],
            &[],
            std::slice::from_ref(&style),
            &[TextDirection::LeftToRight],
            scale,
            environment,
            metrics,
            control,
        );
        std::mem::swap(&mut self.shape_cache, &mut self.decoration_shape_cache);
        let fragments = result?;
        let shaped = &fragments[0];
        let width: f32 = shaped.clusters.iter().map(|cluster| cluster.advance).sum();
        let marker_width: f32 = shaped
            .clusters
            .iter()
            .filter(|cluster| cluster.text_range.start < marker.len())
            .map(|cluster| cluster.advance)
            .sum();
        let old_baseline = row.baseline;
        for cluster in &shaped.clusters {
            row.ascent = row.ascent.max(cluster.metrics.ascent);
            row.descent = row.descent.max(cluster.metrics.descent);
            row.leading = row.leading.max(cluster.metrics.leading);
        }
        row.baseline = row.y + row.ascent;
        row.line_advance = line_advance(row.natural_height(), paragraph.line_spacing);
        let delta = row.baseline - old_baseline;
        for cluster in &mut row.clusters {
            cluster.typographic_bounds.y += delta;
            cluster.ink_bounds.y += delta;
        }
        if let Some(checked) = paragraph.task_checkbox {
            let cap_height = shaped.default_metrics.cap_height;
            // Some fonts omit the cap-height metric. Their shaped capital is
            // still authoritative geometry, unlike an em/ascent percentage.
            let size = if cap_height > 0.0 {
                cap_height
            } else {
                shaped
                    .clusters
                    .iter()
                    .find(|cluster| cluster.text_range.start == 0)
                    .map_or(0.0, |cluster| cluster.ink_bounds.height)
            };
            let gap: f32 = shaped
                .clusters
                .iter()
                .filter(|cluster| cluster.text_range.start >= 1)
                .map(|cluster| cluster.advance)
                .sum();
            let x = if right_to_left {
                row.paragraph_content_x + row.paragraph_content_width + gap
            } else {
                row.paragraph_content_x - gap - size
            };
            let bounds = LayoutRect {
                x,
                y: row.baseline - size,
                width: size,
                height: size,
            };
            row.decorations.push(PositionedDecoration {
                kind: DecorationKind::Checkbox { checked },
                owner: Some(DecorationOwner::Paragraph(paragraph.block_id)),
                text: String::new(),
                x,
                advance: size,
                typographic_bounds: bounds,
                ink_bounds: bounds,
                render_run: None,
                paint: paragraph.marker_paint.clone(),
                font_size: style.size * scale,
                baseline: 0.,
            });
            return Ok(());
        }
        let mut x = if right_to_left {
            row.paragraph_content_x + row.paragraph_content_width + (width - marker_width)
        } else {
            row.paragraph_content_x - width
        };
        for index in fragment_visual_order(&shaped.clusters) {
            let cluster = &shaped.clusters[index];
            if cluster.text_range.start < marker.len() {
                row.decorations.push(PositionedDecoration {
                    owner: None,
                    kind: DecorationKind::Text,
                    text: text[cluster.text_range.clone()].into(),
                    x,
                    advance: cluster.advance,
                    typographic_bounds: position_shaped_bounds(
                        cluster.typographic_bounds,
                        x,
                        row.baseline,
                    ),
                    ink_bounds: position_shaped_bounds(cluster.ink_bounds, x, row.baseline),
                    render_run: cluster.render_run.clone(),
                    paint: paragraph.marker_paint.clone(),
                    font_size: style.size * scale,
                    baseline: row.baseline,
                });
            }
            x += cluster.advance;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_ranges_with_origin(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        text: &str,
        ranges: &[Range<usize>],
        hard_line_bounds: &[Range<usize>],
        coordinate_origin: usize,
        style_runs: &[ShapeStyleRun],
        inline_images: &[ShapeInlineImage],
        default_styles: &[ResolvedTextStyle],
        paragraph_base_directions: &[TextDirection],
        scale: f32,
        measurement_environment_id: MeasurementEnvironmentId,
        metrics_generation: MetricsGeneration,
        control: &LayoutRunControl<'_>,
    ) -> Result<Vec<ShapedFragment>, LayoutComputationError> {
        let mut output: Vec<Option<ShapedFragment>> = vec![None; ranges.len()];
        let mut pending = Vec::new();
        let purpose = ShapePurpose::MetricsAndRenderData;
        let render_run_policy =
            self.provider
                .render_run_policy()
                .ok_or(LayoutError::MalformedMeasurement(
                    "render-data provider did not declare a render-run policy",
                ))?;

        if default_styles.len() != ranges.len()
            || paragraph_base_directions.len() != ranges.len()
            || hard_line_bounds.len() != ranges.len()
        {
            return Err(LayoutError::MalformedMeasurement(
                "shape-range metadata counts do not match",
            )
            .into());
        }

        for (output_index, (((local_text_range, hard_line), default_style), base_direction)) in
            ranges
                .iter()
                .zip(hard_line_bounds)
                .zip(default_styles)
                .zip(paragraph_base_directions)
                .enumerate()
        {
            if output_index % MAX_CANCELLABLE_SHAPE_BATCH_FRAGMENTS == 0 {
                control.checkpoint()?;
            }
            let text_range = local_text_range
                .start
                .checked_add(coordinate_origin)
                .zip(local_text_range.end.checked_add(coordinate_origin))
                .map(|(start, end)| start..end)
                .ok_or(LayoutError::InvalidTextOffset(coordinate_origin))?;
            if local_text_range.start < hard_line.start
                || local_text_range.end > hard_line.end
                || hard_line.start > hard_line.end
                || hard_line.end > text.len()
            {
                return Err(LayoutError::MalformedMeasurement(
                    "shape fragment lies outside its hard line",
                )
                .into());
            }
            let context_before_range =
                context_before_range(text, local_text_range.start, hard_line);
            let context_after_range = context_after_range(text, local_text_range.end, hard_line);
            let shaping_range = context_before_range
                .start
                .checked_add(coordinate_origin)
                .zip(context_after_range.end.checked_add(coordinate_origin))
                .map(|(start, end)| start..end)
                .ok_or(LayoutError::InvalidTextOffset(coordinate_origin))?;
            let text_slice = &text[local_text_range.clone()];
            let context_before = &text[context_before_range];
            let context_after = &text[context_after_range];
            let (global_style_runs, relative_style_runs) =
                styles_for_shaping_span(style_runs, &shaping_range);
            let (global_inline_images, relative_inline_images) =
                images_for_shaping_span(inline_images, &shaping_range);

            if let Some(relative) = self.cache_lookup(
                text_slice,
                context_before,
                context_after,
                &relative_style_runs,
                &relative_inline_images,
                default_style,
                *base_direction,
                scale,
                measurement_environment_id,
                metrics_generation,
                purpose,
                Some(render_run_policy),
            ) {
                output[output_index] = Some(relative.to_absolute(
                    document_id,
                    document_revision,
                    measurement_environment_id,
                    metrics_generation,
                    text_range.start,
                ));
            } else {
                pending.push(PendingShape {
                    output_index,
                    text_range,
                    text: text_slice,
                    context_before,
                    context_after,
                    global_style_runs,
                    relative_style_runs,
                    global_inline_images,
                    relative_inline_images,
                    default_style: default_style.clone(),
                    paragraph_base_direction: *base_direction,
                });
            }
        }

        if !pending.is_empty() {
            let batch_size = control.max_shape_batch_fragments.min(pending.len()).max(1);
            for batch in pending.chunks(batch_size) {
                control.checkpoint()?;
                let requests: Vec<ShapeRequest<'_>> = batch
                    .iter()
                    .map(|item| ShapeRequest {
                        document_id,
                        document_revision,
                        measurement_environment_id,
                        text_range: item.text_range.clone(),
                        text: item.text,
                        context_before: item.context_before,
                        context_after: item.context_after,
                        style_runs: &item.global_style_runs,
                        inline_images: &item.global_inline_images,
                        default_style: &item.default_style,
                        paragraph_base_direction: item.paragraph_base_direction,
                        scale,
                        metrics_generation,
                        purpose,
                        render_run_policy: Some(render_run_policy),
                    })
                    .collect();
                let responses = super::recovery::shape_with_fallback(&mut self.provider, &requests)
                    .map_err(LayoutError::from)?;
                control.checkpoint()?;
                if responses.len() != batch.len() {
                    return Err(LayoutError::Measurement(MeasurementError::ResponseCount {
                        expected: batch.len(),
                        actual: responses.len(),
                    })
                    .into());
                }

                for (request_index, (item, response)) in batch.iter().zip(responses).enumerate() {
                    if request_index % CANCELLATION_CLUSTER_BATCH == 0 {
                        control.checkpoint()?;
                    }
                    validate_response(&response, &requests[request_index], item.text)?;
                    let relative =
                        RelativeFragment::from_absolute(&response, item.text_range.start);
                    self.cache_insert(ShapeCacheEntry {
                        text: item.text.to_owned(),
                        context_before: item.context_before.to_owned(),
                        context_after: item.context_after.to_owned(),
                        style_runs: item.relative_style_runs.clone(),
                        inline_images: item.relative_inline_images.clone(),
                        default_style: item.default_style.clone(),
                        paragraph_base_direction: item.paragraph_base_direction,
                        scale_bits: scale.to_bits(),
                        measurement_environment_id,
                        metrics_generation,
                        purpose,
                        render_run_policy: Some(render_run_policy),
                        fragment: Arc::new(relative),
                    });
                    output[item.output_index] = Some(response);
                }
            }
        }

        control.checkpoint()?;
        let completed: Result<Vec<_>, LayoutError> = output
            .into_iter()
            .map(|fragment| fragment.ok_or(LayoutError::MalformedMeasurement("missing response")))
            .collect();
        completed.map_err(Into::into)
    }

    #[allow(clippy::too_many_arguments)]
    fn cache_lookup(
        &mut self,
        text: &str,
        context_before: &str,
        context_after: &str,
        style_runs: &[ShapeStyleRun],
        inline_images: &[ShapeInlineImage],
        default_style: &ResolvedTextStyle,
        paragraph_base_direction: TextDirection,
        scale: f32,
        measurement_environment_id: MeasurementEnvironmentId,
        metrics_generation: MetricsGeneration,
        purpose: ShapePurpose,
        render_run_policy: Option<RenderRunPolicy>,
    ) -> Option<Arc<RelativeFragment>> {
        let position = self.shape_cache.entries.iter().position(|(entry, _)| {
            entry.text == text
                && entry.context_before == context_before
                && entry.context_after == context_after
                && entry.style_runs == style_runs
                && entry.inline_images == inline_images
                && entry.default_style == *default_style
                && entry.paragraph_base_direction == paragraph_base_direction
                && entry.scale_bits == scale.to_bits()
                && entry.measurement_environment_id == measurement_environment_id
                && entry.metrics_generation == metrics_generation
                && entry.purpose == purpose
                && entry.render_run_policy == render_run_policy
        })?;
        let entry = self.shape_cache.entries.remove(position)?;
        let result = Arc::clone(&entry.0.fragment);
        self.shape_cache.entries.push_back(entry);
        Some(result)
    }

    fn cache_insert(&mut self, entry: ShapeCacheEntry) {
        self.shape_cache.insert(entry);
    }
}

impl RelativeFragment {
    fn from_absolute(fragment: &ShapedFragment, origin: usize) -> Self {
        debug_assert_eq!(fragment.text_range.start, origin);
        Self {
            ownership_len: fragment.text_range.end - origin,
            clusters: RelativeClusters::from_absolute(&fragment.clusters, origin),
            visual_order: fragment.visual_order.clone(),
            default_metrics: fragment.default_metrics.clone(),
            default_font_is_monospaced: fragment.default_font_is_monospaced,
            diagnostics: fragment
                .diagnostics
                .iter()
                .map(|diagnostic| RelativeDiagnostic {
                    text_range: (diagnostic.text_range.start - origin)
                        ..(diagnostic.text_range.end - origin),
                    message: diagnostic.message.clone(),
                })
                .collect(),
        }
    }

    fn to_absolute(
        &self,
        document_id: DocumentId,
        document_revision: Revision,
        measurement_environment_id: MeasurementEnvironmentId,
        metrics_generation: MetricsGeneration,
        origin: usize,
    ) -> ShapedFragment {
        let clusters = self.clusters.to_absolute(origin);
        let text_range = origin..origin + self.ownership_len;
        ShapedFragment {
            document_id,
            document_revision,
            measurement_environment_id,
            metrics_generation,
            text_range,
            clusters,
            visual_order: self.visual_order.clone(),
            default_metrics: self.default_metrics.clone(),
            default_font_is_monospaced: self.default_font_is_monospaced,
            diagnostics: self
                .diagnostics
                .iter()
                .map(|diagnostic| ShapingDiagnostic {
                    text_range: (diagnostic.text_range.start + origin)
                        ..(diagnostic.text_range.end + origin),
                    message: diagnostic.message.clone(),
                })
                .collect(),
        }
    }
}

fn validate_response(
    response: &ShapedFragment,
    request: &ShapeRequest<'_>,
    request_text: &str,
) -> Result<(), LayoutError> {
    if request.text_range.start > request.text_range.end
        || request.text_range.end - request.text_range.start != request_text.len()
        || request.text != request_text
    {
        return Err(LayoutError::MalformedMeasurement(
            "invalid shaping ownership request",
        ));
    }
    let context_start = request
        .text_range
        .start
        .checked_sub(request.context_before.len())
        .ok_or(LayoutError::MalformedMeasurement(
            "shaping context coordinates underflow",
        ))?;
    let context_end = request
        .text_range
        .end
        .checked_add(request.context_after.len())
        .ok_or(LayoutError::MalformedMeasurement(
            "shaping context coordinates overflow",
        ))?;
    if response.document_id != request.document_id
        || response.document_revision != request.document_revision
        || response.measurement_environment_id != request.measurement_environment_id
        || response.text_range != request.text_range
    {
        return Err(LayoutError::StaleMeasurementResponse);
    }
    if response.metrics_generation != request.metrics_generation {
        return Err(LayoutError::StaleMeasurementResponse);
    }
    if !response.default_metrics.is_valid() {
        return Err(LayoutError::MalformedMeasurement("invalid default metrics"));
    }
    if response.visual_order.len() != response.clusters.len() {
        return Err(LayoutError::MalformedMeasurement(
            "invalid visual order length",
        ));
    }
    let mut visual_seen = vec![false; response.clusters.len()];
    for &index in &response.visual_order {
        let Some(seen) = visual_seen.get_mut(index) else {
            return Err(LayoutError::MalformedMeasurement(
                "visual order index out of bounds",
            ));
        };
        if *seen {
            return Err(LayoutError::MalformedMeasurement(
                "duplicate visual order index",
            ));
        }
        *seen = true;
    }
    if response.visual_order != fragment_visual_order(&response.clusters) {
        return Err(LayoutError::MalformedMeasurement(
            "visual order conflicts with bidi levels",
        ));
    }

    let shaping_capacity = request
        .context_before
        .len()
        .checked_add(request_text.len())
        .and_then(|length| length.checked_add(request.context_after.len()))
        .ok_or(LayoutError::MalformedMeasurement(
            "shaping context length overflow",
        ))?;
    let mut shaping_text = String::with_capacity(shaping_capacity);
    shaping_text.push_str(request.context_before);
    shaping_text.push_str(request_text);
    shaping_text.push_str(request.context_after);
    let mut grapheme_boundaries: BTreeSet<usize> = std::iter::once(context_start)
        .chain(
            shaping_text
                .grapheme_indices(true)
                .map(|(offset, _)| context_start + offset),
        )
        .chain(std::iter::once(context_end))
        .collect();
    for image in request.inline_images {
        if image.text_range.start < context_start
            || image.text_range.end > context_end
            || image.text_range.len() != 3
            || shaping_text
                .get(image.text_range.start - context_start..image.text_range.end - context_start)
                != Some("\u{fffc}")
        {
            return Err(LayoutError::MalformedMeasurement(
                "invalid inline image range",
            ));
        }
        grapheme_boundaries.extend([image.text_range.start, image.text_range.end]);
        if request.text_range.contains(&image.text_range.start) {
            let index = response
                .clusters
                .partition_point(|cluster| cluster.text_range.start < image.text_range.start);
            let Some(cluster) = response
                .clusters
                .get(index)
                .filter(|cluster| cluster.text_range == image.text_range)
            else {
                return Err(LayoutError::MalformedMeasurement(
                    "image must be one atomic cluster",
                ));
            };
            if cluster.advance <= 0.
                || cluster.typographic_bounds.width <= 0.
                || cluster.typographic_bounds.height <= 0.
                || cluster.caret_stops.iter().any(|caret| {
                    caret.text_offset != image.text_range.start
                        && caret.text_offset != image.text_range.end
                })
            {
                return Err(LayoutError::MalformedMeasurement(
                    "invalid inline image geometry",
                ));
            }
        }
    }
    let mut previous_owned_end = None;
    for cluster in &response.clusters {
        if cluster.text_range.start < request.text_range.start
            || cluster.text_range.start >= request.text_range.end
            || cluster.text_range.end <= cluster.text_range.start
            || cluster.text_range.end > context_end
            || previous_owned_end.is_some_and(|end| cluster.text_range.start != end)
            || !cluster.advance.is_finite()
            || cluster.advance < 0.0
            || !cluster.metrics.is_valid()
            || !cluster.typographic_bounds.is_valid()
            || !cluster.ink_bounds.is_valid()
            || cluster.bidi_level > 125
            || cluster.fallback_font.is_empty()
        {
            return Err(LayoutError::MalformedMeasurement("invalid shaping cluster"));
        }
        match (
            request.purpose,
            request.render_run_policy,
            cluster.render_run.as_ref(),
        ) {
            (ShapePurpose::MetricsOnly, _, Some(_)) => {
                return Err(LayoutError::MalformedMeasurement(
                    "metrics-only response retained render data",
                ));
            }
            (ShapePurpose::MetricsAndRenderData, _, None) => {
                return Err(LayoutError::MalformedMeasurement(
                    "render response omitted render data",
                ));
            }
            (_, _, Some(handle)) if handle.metrics_generation != request.metrics_generation => {
                return Err(LayoutError::StaleMeasurementResponse);
            }
            (ShapePurpose::MetricsAndRenderData, Some(policy), Some(handle))
                if handle.owner != policy.owner || handle.threading != policy.threading =>
            {
                return Err(LayoutError::MalformedMeasurement(
                    "render handle violates requested owner policy",
                ));
            }
            (ShapePurpose::MetricsAndRenderData, None, Some(_)) => {
                return Err(LayoutError::MalformedMeasurement(
                    "render request omitted render-run policy",
                ));
            }
            _ => {}
        }
        if !grapheme_boundaries.contains(&cluster.text_range.start)
            || !grapheme_boundaries.contains(&cluster.text_range.end)
        {
            return Err(LayoutError::MalformedMeasurement("cluster splits grapheme"));
        }
        let mut has_start = false;
        let mut has_end = false;
        for (caret_index, caret) in cluster.caret_stops.iter().enumerate() {
            if caret.text_offset < cluster.text_range.start
                || caret.text_offset > cluster.text_range.end
                || !caret.inline_offset.is_finite()
                || caret.inline_offset < 0.0
                || caret.inline_offset > cluster.advance
                || cluster.caret_stops[..caret_index].iter().any(|previous| {
                    previous.text_offset == caret.text_offset && previous.affinity == caret.affinity
                })
            {
                return Err(LayoutError::MalformedMeasurement("invalid caret stop"));
            }
            if !grapheme_boundaries.contains(&caret.text_offset) {
                return Err(LayoutError::MalformedMeasurement("caret splits grapheme"));
            }
            has_start |= caret.text_offset == cluster.text_range.start;
            has_end |= caret.text_offset == cluster.text_range.end;
        }
        if !has_start || !has_end {
            return Err(LayoutError::MalformedMeasurement(
                "cluster lacks edge caret",
            ));
        }
        previous_owned_end = Some(cluster.text_range.end);
    }
    if request.context_before.is_empty()
        && response
            .clusters
            .first()
            .is_some_and(|cluster| cluster.text_range.start != request.text_range.start)
    {
        return Err(LayoutError::MalformedMeasurement(
            "owned clusters do not cover the interior prefix",
        ));
    }
    if previous_owned_end.is_some_and(|end| end < request.text_range.end)
        || (previous_owned_end.is_none()
            && !request_text.is_empty()
            && request.context_before.is_empty())
    {
        return Err(LayoutError::MalformedMeasurement(
            "owned clusters do not cover the interior suffix",
        ));
    }
    if request.text.is_empty() && !response.clusters.is_empty() {
        return Err(LayoutError::MalformedMeasurement(
            "empty request has clusters",
        ));
    }
    for diagnostic in &response.diagnostics {
        if diagnostic.text_range.start > diagnostic.text_range.end
            || diagnostic.text_range.start < request.text_range.start
            || diagnostic.text_range.end > request.text_range.end
        {
            return Err(LayoutError::MalformedMeasurement(
                "diagnostic range lies outside request",
            ));
        }
    }
    Ok(())
}

/// UAX #9 rule L2 reordering for one shaped fragment.
///
/// [`validate_response`] holds every measurement provider to this ordering, so
/// a provider computing its own `visual_order` must compute it with this
/// function rather than a parallel implementation of the same rule.
pub(crate) fn fragment_visual_order(clusters: &[ShapedCluster]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..clusters.len()).collect();
    let max_level = clusters
        .iter()
        .map(|cluster| cluster.bidi_level)
        .max()
        .unwrap_or(0);
    let Some(min_odd_level) = clusters
        .iter()
        .map(|cluster| cluster.bidi_level)
        .filter(|level| level % 2 == 1)
        .min()
    else {
        return order;
    };
    for level in (min_odd_level..=max_level).rev() {
        let mut start = 0;
        while start < order.len() {
            while start < order.len() && clusters[order[start]].bidi_level < level {
                start += 1;
            }
            let mut end = start;
            while end < order.len() && clusters[order[end]].bidi_level >= level {
                end += 1;
            }
            order[start..end].reverse();
            start = end;
        }
    }
    order
}

/// Return relative image dependencies for both shaping and line-cache keys.
fn images_for_shaping_span(
    images: &[ShapeInlineImage],
    range: &Range<usize>,
) -> (Vec<ShapeInlineImage>, Vec<ShapeInlineImage>) {
    let first = images.partition_point(|image| image.text_range.end <= range.start);
    let global: Vec<_> = images[first..]
        .iter()
        .take_while(|image| image.text_range.start < range.end)
        .cloned()
        .collect();
    let relative = global
        .iter()
        .map(|image| ShapeInlineImage {
            text_range: image.text_range.start.saturating_sub(range.start)
                ..image.text_range.end.saturating_sub(range.start),
            destination: image.destination.clone(),
            width: image.width,
            height: image.height,
        })
        .collect();
    (global, relative)
}

/// Use authored dimensions when present, otherwise retain intrinsic size. One
/// authored dimension preserves the intrinsic aspect ratio; two set that ratio.
/// Fit the result proportionally within the content width and a 1024-DIP square
/// after document zoom. Only explicit authored dimensions may enlarge an image.
/// Width-independent shaping remains reusable across changes to the view width.
fn fit_inline_images(
    clusters: &mut [ShapedCluster],
    images: &[ShapeInlineImage],
    max_width: f32,
    scale: f32,
) {
    if images.is_empty() {
        return;
    }
    for cluster in clusters {
        let i = images.partition_point(|image| image.text_range.start < cluster.text_range.start);
        let Some(image) = images
            .get(i)
            .filter(|image| image.text_range == cluster.text_range)
        else {
            continue;
        };
        let intrinsic_width = cluster.advance;
        let intrinsic_height = cluster.typographic_bounds.height;
        if intrinsic_width <= 0. || intrinsic_height <= 0. {
            continue;
        }
        let width = image
            .width
            .filter(|width| *width > 0)
            .map(|width| width as f32 * scale);
        let height = image
            .height
            .filter(|height| *height > 0)
            .map(|height| height as f32 * scale);
        let (width, height) = match (width, height) {
            (Some(width), Some(height)) => (width, height),
            (Some(width), None) => (width, intrinsic_height * (width / intrinsic_width)),
            (None, Some(height)) => (intrinsic_width * (height / intrinsic_height), height),
            (None, None) => (intrinsic_width, intrinsic_height),
        };
        let ratio = (max_width.clamp(1., 1024.) / width)
            .min(1024. / height)
            .min(1.);
        let horizontal = width * ratio / intrinsic_width;
        let vertical = height * ratio / intrinsic_height;
        if !horizontal.is_finite() || !vertical.is_finite() {
            continue;
        }
        cluster.advance *= horizontal;
        cluster.metrics.ascent *= vertical;
        cluster.metrics.descent *= vertical;
        cluster.metrics.leading *= vertical;
        for bounds in [&mut cluster.typographic_bounds, &mut cluster.ink_bounds] {
            bounds.x *= horizontal;
            bounds.y *= vertical;
            bounds.width *= horizontal;
            bounds.height *= vertical;
        }
        for caret in &mut cluster.caret_stops {
            caret.inline_offset *= horizontal;
        }
    }
}

fn flatten_line_fragments_for_slice(
    line_range: &Range<usize>,
    fragments: &[ShapedFragment],
    allow_context_suffix: bool,
    control: &LayoutRunControl<'_>,
) -> Result<(Vec<ShapedCluster>, TextMetrics), LayoutComputationError> {
    let mut clusters = Vec::new();
    let mut empty_metrics = TextMetrics {
        cap_height: 0.0,
        ascent: 0.0,
        descent: 0.0,
        leading: 0.0,
    };
    for fragment in fragments {
        control.checkpoint()?;
        empty_metrics.cap_height = empty_metrics
            .cap_height
            .max(fragment.default_metrics.cap_height);
        empty_metrics.ascent = empty_metrics.ascent.max(fragment.default_metrics.ascent);
        empty_metrics.descent = empty_metrics.descent.max(fragment.default_metrics.descent);
        empty_metrics.leading = empty_metrics.leading.max(fragment.default_metrics.leading);
        clusters.extend(fragment.clusters.iter().cloned());
    }
    if clusters.is_empty() {
        if !empty_metrics.is_valid() {
            return Err(LayoutError::MalformedMeasurement("empty line lacks metrics").into());
        }
    } else {
        let mut expected_start = line_range.start;
        for cluster in &clusters {
            if cluster.text_range.start != expected_start
                || (!allow_context_suffix && cluster.text_range.end > line_range.end)
            {
                return Err(
                    LayoutError::MalformedMeasurement("line fragments do not cover line").into(),
                );
            }
            expected_start = cluster.text_range.end;
        }
        if (!allow_context_suffix && expected_start != line_range.end)
            || (allow_context_suffix && expected_start < line_range.end)
        {
            return Err(
                LayoutError::MalformedMeasurement("line fragments do not cover line").into(),
            );
        }
    }
    Ok((clusters, empty_metrics))
}

#[allow(clippy::too_many_arguments)]
fn position_row(
    logical_clusters: &[ShapedCluster],
    paragraph_id: Option<u64>,
    paragraph_box: ParagraphRowBox,
    paragraph: &ParagraphLayoutStyle,
    right_to_left: bool,
    font_height: f32,
    hard_line_index: usize,
    hard_line_range: Range<usize>,
    row_index: usize,
    row_in_line: usize,
    rows_in_line: usize,
    y: f32,
    document_id: DocumentId,
    document_revision: Revision,
    layout_revision: LayoutRevision,
    control: &LayoutRunControl<'_>,
) -> Result<VisualRow, LayoutComputationError> {
    control.checkpoint()?;
    let mut ascent = 0.0_f32;
    let mut descent = 0.0_f32;
    let mut leading = 0.0_f32;
    let mut precise_row_width = 0.0_f64;
    for (index, cluster) in logical_clusters.iter().enumerate() {
        if index % CANCELLATION_CLUSTER_BATCH == 0 {
            control.checkpoint()?;
        }
        ascent = ascent.max(cluster.metrics.ascent);
        descent = descent.max(cluster.metrics.descent);
        leading = leading.max(cluster.metrics.leading);
        precise_row_width += f64::from(cluster.advance);
    }
    let natural_height = ascent + descent + leading;
    let row_width = precise_row_width as f32;
    let line_advance = paragraph_row_advance(paragraph, natural_height, font_height);
    let text_range = logical_clusters.first().unwrap().text_range.start
        ..logical_clusters.last().unwrap().text_range.end;
    let order = reorder_for_bidi(logical_clusters, control)?;
    let left = aligned_row_x(paragraph_box, row_width, paragraph.alignment, right_to_left);
    let mut x = f64::from(left);
    let mut clusters = Vec::with_capacity(logical_clusters.len());
    let mut carets = Vec::new();

    for (visual_index, logical_index) in order.into_iter().enumerate() {
        if visual_index % CANCELLATION_CLUSTER_BATCH == 0 {
            control.checkpoint()?;
        }
        let cluster = &logical_clusters[logical_index];
        let cluster_x = x as f32;
        clusters.push(PositionedCluster {
            whitespace_unit: None,
            text_range: cluster.text_range.clone(),
            x: cluster_x,
            advance: cluster.advance,
            typographic_bounds: position_shaped_bounds(
                cluster.typographic_bounds,
                cluster_x,
                y + ascent,
            ),
            ink_bounds: position_shaped_bounds(cluster.ink_bounds, cluster_x, y + ascent),
            bidi_level: cluster.bidi_level,
            fallback_font: cluster.fallback_font.clone(),
            render_run: cluster.render_run.clone(),
        });
        for caret in &cluster.caret_stops {
            let point = CaretPoint {
                document_id,
                document_revision,
                layout_revision,
                text_offset: caret.text_offset,
                affinity: caret.affinity,
            };
            carets.push(PositionedCaret {
                point: point.into(),
                x: cluster_x + caret.inline_offset,
                row_index,
            });
        }
        x += f64::from(cluster.advance);
    }
    control.checkpoint()?;
    carets.sort_by(|left, right| {
        left.x
            .partial_cmp(&right.x)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left.point.text_offset.cmp(&right.point.text_offset))
            .then_with(|| {
                affinity_rank(left.point.affinity).cmp(&affinity_rank(right.point.affinity))
            })
    });
    carets.dedup_by(|right, left| right.point == left.point && right.x == left.x);

    Ok(VisualRow {
        table_cell: None,
        table_widths_are_exact: None,
        paragraph_id,
        hard_line_index,
        fragment_index: row_in_line,
        hard_line_range,
        text_range,
        y,
        baseline: y + ascent,
        ascent,
        descent,
        leading,
        line_advance,
        width: row_width,
        paragraph_content_x: paragraph_box.x,
        paragraph_content_width: paragraph_box.width,
        wrapped_from_previous: row_in_line > 0,
        wraps_to_next: row_in_line + 1 < rows_in_line,
        clusters,
        decorations: Vec::new(),
        carets,
    })
}

fn position_shaped_bounds(bounds: ShapedBounds, x: f32, baseline: f32) -> LayoutRect {
    LayoutRect {
        x: x + bounds.x,
        y: baseline + bounds.y,
        width: bounds.width,
        height: bounds.height,
    }
}

fn reorder_for_bidi(
    clusters: &[ShapedCluster],
    control: &LayoutRunControl<'_>,
) -> Result<Vec<usize>, LayoutComputationError> {
    let mut order = Vec::with_capacity(clusters.len());
    let mut max_level = 0;
    let mut min_odd = None;
    for (index, cluster) in clusters.iter().enumerate() {
        if index % CANCELLATION_CLUSTER_BATCH == 0 {
            control.checkpoint()?;
        }
        order.push(index);
        max_level = max_level.max(cluster.bidi_level);
        if cluster.bidi_level % 2 == 1 {
            min_odd = Some(min_odd.map_or(cluster.bidi_level, |level: u8| {
                level.min(cluster.bidi_level)
            }));
        }
    }
    let Some(min_odd) = min_odd else {
        return Ok(order);
    };
    for level in (min_odd..=max_level).rev() {
        let mut start = 0;
        let mut scanned = 0;
        while start < order.len() {
            while start < order.len() && clusters[order[start]].bidi_level < level {
                start += 1;
                scanned += 1;
                if scanned % CANCELLATION_CLUSTER_BATCH == 0 {
                    control.checkpoint()?;
                }
            }
            let mut end = start;
            while end < order.len() && clusters[order[end]].bidi_level >= level {
                end += 1;
                scanned += 1;
                if scanned % CANCELLATION_CLUSTER_BATCH == 0 {
                    control.checkpoint()?;
                }
            }
            let mut left = start;
            let mut right = end.saturating_sub(1);
            let mut swaps = 0;
            while left < right {
                order.swap(left, right);
                left += 1;
                right -= 1;
                swaps += 1;
                if swaps % CANCELLATION_CLUSTER_BATCH == 0 {
                    control.checkpoint()?;
                }
            }
            start = end;
        }
    }
    Ok(order)
}

fn resolve_line_paragraph(
    line: &Range<usize>,
    paragraphs: &[ParagraphLayoutStyle],
    fallback_style: &ResolvedTextStyle,
) -> LineParagraphLayout {
    // An empty hard line at a nonempty paragraph's end follows that
    // paragraph's final internal hard break, so it is the paragraph's last
    // row (inside a code block's fence or a quote), not unowned canvas.
    let paragraph_index = if line.is_empty() {
        paragraphs
            .iter()
            .position(|paragraph| paragraph.text_range.start == line.start)
            .or_else(|| {
                paragraphs
                    .iter()
                    .position(|paragraph| paragraph.contains_hard_line(line))
            })
    } else {
        paragraphs
            .iter()
            .position(|paragraph| paragraph.contains_hard_line(line))
    };
    if let Some(index) = paragraph_index {
        let style = paragraphs[index].clone();
        return LineParagraphLayout {
            paragraph_index: Some(index),
            paragraph_id: Some(style.block_id),
            is_first_hard_line: line.start == style.text_range.start,
            style,
        };
    }

    LineParagraphLayout {
        paragraph_index: None,
        paragraph_id: None,
        is_first_hard_line: true,
        style: ParagraphLayoutStyle {
            block_id: 0,
            text_range: line.clone(),
            list_marker_range: None,
            list_marker_decoration: None,
            task_checkbox: None,
            quote_border: false,
            quote_depth: 0,
            thematic_break: false,
            image_paragraph: false,
            marker_paint: ResolvedTextPaint::default(),
            block_box: super::BlockBoxStyle::default(),
            containers: Arc::from([]),
            margin_top: 0.0,
            margin_bottom: 0.0,
            line_spacing: LineSpacing::Normal,
            first_line_indent: 0.0,
            leading_indent: 0.0,
            trailing_indent: 0.0,
            alignment: ParagraphAlignment::Start,
            base_direction: WritingDirection::Natural,
            default_shaping_style: fallback_style.clone(),
        },
    }
}

/// Table cells own their internal boxes, while the table participates once in
/// normal block flow. A row must not inherit a cell's paragraph margins or
/// leave the preceding paragraph active across the table.
fn resolve_flow_line_paragraph(
    line: &Range<usize>,
    paragraphs: &[ParagraphLayoutStyle],
    fallback_style: &ResolvedTextStyle,
    context: Option<&tables::TableLayoutContext>,
) -> Result<LineParagraphLayout, LayoutError> {
    let mut paragraph = resolve_line_paragraph(line, paragraphs, fallback_style);
    let Some(context) = context else {
        return Ok(paragraph);
    };
    let Some((table, row)) = context.row(line) else {
        return Ok(paragraph);
    };
    let (first_cell, last_cell, row_count) = {
        let cells = &table.rows[row].cells;
        (
            cells
                .iter()
                .find(|cell| table.html.is_none() || !cell.missing)
                .map(|cell| &cell.range),
            cells
                .iter()
                .rev()
                .find(|cell| table.html.is_none() || !cell.missing)
                .map(|cell| &cell.range),
            table.rows.len(),
        )
    };
    if let Some(first) = first_cell {
        paragraph = resolve_line_paragraph(first, paragraphs, fallback_style);
    }
    let last = last_cell.map(|range| resolve_line_paragraph(range, paragraphs, fallback_style));
    let table_style = context.table_style()?;
    paragraph.paragraph_index = None;
    paragraph.paragraph_id = None;
    paragraph.is_first_hard_line = true;
    paragraph.style.text_range = line.clone();
    let first_row = line.start == table.range.start;
    let last_row = row + 1 == row_count || line.end == table.range.end;
    paragraph.style.margin_top = if first_row {
        table_style.margin_top
    } else {
        0.
    };
    paragraph.style.margin_bottom = if last_row {
        table_style.margin_bottom
    } else {
        0.
    };
    paragraph.style.block_box = super::BlockBoxStyle::default();
    paragraph.style.containers = paragraph
        .style
        .containers
        .iter()
        .map(|container| {
            let mut container = container.clone();
            container.starts_here &= first_row;
            container.ends_here = last_row
                && last.as_ref().is_some_and(|last| {
                    last.style
                        .containers
                        .iter()
                        .any(|other| other.id == container.id && other.ends_here)
                });
            container
        })
        .collect();
    Ok(paragraph)
}

/// Regional heights own the gap to their following block. Table borders and
/// padding are already included in `height`; only external flow remains here.
/// Return the total height and the following gap for enclosing box painting.
fn table_line_flow_height(
    height: f32,
    rows: &[VisualRow],
    paragraph: &LineParagraphLayout,
    next: Option<&LineParagraphLayout>,
    bottom_inset: f32,
    scale: f32,
) -> (f32, f32) {
    match next {
        Some(next) if starts_new_paragraph(paragraph, next) => {
            let end = block_box::editable_flow_position(
                rows.last().map(|row| row.y),
                height + block_box::between(&paragraph.style, &next.style) * scale,
                scale,
            )
            .0;
            (end, end - height)
        }
        Some(_) => (height, 0.),
        None => (
            document_end_extent(
                height,
                rows.last(),
                block_box::after(&paragraph.style) * scale,
                bottom_inset,
            ),
            0.,
        ),
    }
}

/// Quote borders share the row's exact geometry and damage/caching lifecycle.
/// They are furniture, so no marker text or caret stops are synthesized.
fn decorate_quote_row(row: &mut VisualRow, paragraph: &ParagraphLayoutStyle, scale: f32) {
    let mut paint = paragraph.marker_paint.clone();
    paint.background = None;
    paint.underline = false;
    paint.strikethrough = false;
    paint.foreground = crate::document::Color {
        red: 0.6,
        green: 0.6,
        blue: 0.6,
        alpha: 1.0,
    };
    paint.foreground_is_default = false;
    let mut rectangles = Vec::new();
    let quote_depth = if paragraph.containers.is_empty() {
        paragraph
            .quote_depth
            .max(usize::from(paragraph.quote_border))
    } else {
        0
    };
    for depth in 0..quote_depth {
        rectangles.push((
            DecorationKind::BlockQuoteBorder,
            LayoutRect {
                x: row.paragraph_content_x - (16.0 + 32.0 * depth as f32) * scale,
                y: row.y,
                width: 2.0 * scale,
                height: row.height(),
            },
        ));
    }
    if paragraph.thematic_break && row.fragment_index == 0 {
        rectangles.push((
            DecorationKind::ThematicBreak,
            LayoutRect {
                x: row.paragraph_content_x,
                y: row.y + row.height() * 0.5,
                width: row.paragraph_content_width,
                height: 2.0 * scale,
            },
        ));
    }
    for (kind, rect) in rectangles {
        row.decorations.push(PositionedDecoration {
            owner: None,
            kind,
            text: String::new(),
            x: rect.x,
            advance: rect.width,
            typographic_bounds: rect,
            ink_bounds: rect,
            render_run: None,
            paint: paint.clone(),
            font_size: 0.0,
            baseline: 0.,
        });
    }
}

/// Paint row-sized slices of each enclosing normal-flow box. Owner edge flags
/// let a bounded viewport draw its portion without laying out distant children.
fn decorate_block_row(
    row: &mut VisualRow,
    paragraph: &ParagraphLayoutStyle,
    resolved_gap: f32,
    canvas_left: f32,
    canvas_width: f32,
    scale: f32,
    right_to_left: bool,
) {
    let plan = BlockDecorationPlan::new(paragraph, canvas_left, canvas_width, scale, right_to_left);
    decorate_block_row_with(row, paragraph, &plan, resolved_gap);
}

/// Row-independent decoration geometry for one paragraph: its vertical box
/// extents and the horizontal edges of each box that can paint. Boxes that
/// paint nothing only move those edges, so the wrapped rows of a deeply
/// nested paragraph (one row per grapheme once indentation exhausts the
/// width) do not each walk every enclosing container.
struct BlockDecorationPlan {
    top: Vec<f32>,
    bottom: Vec<f32>,
    scale: f32,
    /// The canvas's left and right edges, which a collapsed-context divider
    /// spans.
    canvas: (f32, f32),
    /// Box index with its left and right edges after margin and indent.
    painting: Vec<(usize, f32, f32)>,
}

impl BlockDecorationPlan {
    fn new(
        paragraph: &ParagraphLayoutStyle,
        canvas_left: f32,
        canvas_width: f32,
        scale: f32,
        right_to_left: bool,
    ) -> Self {
        let (top, bottom) = block_box::vertical_extents(paragraph);
        let mut painting = Vec::new();
        let mut left = canvas_left;
        let mut right = canvas_left + canvas_width;
        for index in 0..=paragraph.containers.len() {
            let style = paragraph
                .containers
                .get(index)
                .map_or(&paragraph.block_box, |container| &container.style);
            left += (style.margin.left
                + if right_to_left {
                    style.inline_end
                } else {
                    style.inline_start
                })
                * scale;
            right -= (style.margin.right
                + if right_to_left {
                    style.inline_start
                } else {
                    style.inline_end
                })
                * scale;
            let border = [
                style.border.top,
                style.border.right,
                style.border.bottom,
                style.border.left,
            ];
            if style.language_label.is_some()
                || style.background.is_some()
                || style.alert.is_some()
                || !border.iter().all(|weight| *weight <= 0.)
            {
                painting.push((index, left, right));
            }
            left += (style.border.left + style.padding.left) * scale;
            right -= (style.border.right + style.padding.right) * scale;
        }
        Self {
            top,
            bottom,
            scale,
            canvas: (canvas_left, canvas_left + canvas_width),
            painting,
        }
    }
}

fn decorate_block_row_with(
    row: &mut VisualRow,
    paragraph: &ParagraphLayoutStyle,
    plan: &BlockDecorationPlan,
    resolved_gap: f32,
) {
    let BlockDecorationPlan {
        top, bottom, scale, ..
    } = plan;
    let scale = *scale;
    // A table row is one normal-flow slice, including its cell and table
    // padding/borders. Individual cell text rows never own enclosing boxes.
    let (first, last, start_y, end_y) = if let Some(cell) = &row.table_cell {
        (
            true,
            true,
            cell.table_row_rect.y,
            cell.table_row_rect.y + cell.table_row_rect.height,
        )
    } else {
        (
            row.text_range.start == paragraph.text_range.start && row.fragment_index == 0,
            !row.wraps_to_next && row.text_range.end >= paragraph.text_range.end,
            row.y,
            row.y + row.height(),
        )
    };
    // Parent owners must precede table/cell owners in paint order, so a quote
    // background cannot paint over the table's own background or borders.
    let mut child_decorations = if row.table_cell.is_some() {
        std::mem::take(&mut row.decorations)
    } else {
        Vec::new()
    };
    let gap = if last { resolved_gap } else { 0. };
    let default_paint = ResolvedTextPaint::default();
    for &(index, left, right) in &plan.painting {
        let (style, starts, ends, quote) = if let Some(container) = paragraph.containers.get(index)
        {
            (
                &container.style,
                container.starts_here,
                container.ends_here,
                matches!(container.kind, crate::document::ContainerKind::Quote),
            )
        } else {
            (&paragraph.block_box, true, true, false)
        };
        let is_top = first && starts;
        let is_bottom = last && ends;
        let y = start_y - if is_top { top[index] * scale } else { 0. };
        let end = end_y
            + if is_bottom {
                bottom[index] * scale
            } else {
                gap
            };
        let rect = LayoutRect {
            x: left,
            y,
            width: (right - left).max(0.),
            height: (end - y).max(0.),
        };
        let owner = paragraph.containers.get(index).map_or(
            DecorationOwner::Paragraph(paragraph.block_id),
            |container| DecorationOwner::Container(container.id),
        );
        let mut paint = default_paint.clone();
        // Background covers content and padding, stopping at the inner border
        // edge. Only the first/last slice owns a horizontal border. Partition
        // the four border strips too, so translucent corners paint just once.
        let inner_top = y + if is_top { style.border.top * scale } else { 0. };
        let inner_bottom = end
            - if is_bottom {
                style.border.bottom * scale
            } else {
                0.
            };
        let inner_rect = LayoutRect {
            x: left + style.border.left * scale,
            y: inner_top,
            width: (rect.width - (style.border.left + style.border.right) * scale).max(0.),
            height: (inner_bottom - inner_top).max(0.),
        };
        if is_top {
            if let Some(language) = &style.language_label {
                // Native frontends paint this overlay beneath the code glyphs;
                // its bounds never reserve space in the normal-flow box.
                let text = if style.language_picker_disabled {
                    language.clone()
                } else {
                    format!("{language} ▾")
                };
                let inset_x = (4.0 * scale).min(inner_rect.width * 0.5);
                let inset_y = (2.0 * scale).min(inner_rect.height);
                let width = (text.chars().count() as f32 * 6.7 * scale)
                    .min(220.0 * scale)
                    .min((inner_rect.width - inset_x * 2.0).max(0.0));
                let bounds = LayoutRect {
                    x: inner_rect.x + inner_rect.width - width - inset_x,
                    y: inner_top + inset_y,
                    width,
                    height: (16.0 * scale).min((inner_rect.height - inset_y).max(0.0)),
                };
                row.decorations.push(PositionedDecoration {
                    kind: DecorationKind::CodeLanguage {
                        picker_disabled: style.language_picker_disabled,
                    },
                    owner: Some(owner),
                    text,
                    x: bounds.x,
                    advance: width,
                    typographic_bounds: bounds,
                    ink_bounds: bounds,
                    render_run: None,
                    paint: ResolvedTextPaint {
                        foreground: style.foreground,
                        foreground_is_default: style.foreground_is_default,
                        ..Default::default()
                    },
                    font_size: 11.0 * scale,
                    baseline: 0.,
                });
            }
            if let Some(alert) = &style.alert {
                push_alert_heading(
                    row,
                    owner,
                    alert,
                    inner_rect.x + style.padding.left * scale,
                    inner_top + style.padding.top * scale,
                    scale,
                );
            }
        }
        if let Some(color) = style.background {
            paint.foreground = color;
            paint.foreground_is_default = false;
            push_box_rectangle(
                row,
                owner,
                DecorationKind::BlockBackground,
                inner_rect,
                paint.clone(),
            );
        }
        let borders = [
            (
                is_top,
                style.border.top,
                LayoutRect {
                    height: style.border.top * scale,
                    ..rect
                },
            ),
            (
                true,
                style.border.right,
                LayoutRect {
                    x: right - style.border.right * scale,
                    width: style.border.right * scale,
                    y: inner_top,
                    height: inner_rect.height,
                },
            ),
            (
                is_bottom,
                style.border.bottom,
                LayoutRect {
                    y: end - style.border.bottom * scale,
                    height: style.border.bottom * scale,
                    ..rect
                },
            ),
            (
                true,
                style.border.left,
                LayoutRect {
                    x: left,
                    width: style.border.left * scale,
                    y: inner_top,
                    height: inner_rect.height,
                },
            ),
        ];
        for (side, (visible, weight, bounds)) in borders.into_iter().enumerate() {
            if !visible || weight <= 0. {
                continue;
            }
            paint.foreground = style.border_colors[side].unwrap_or(style.foreground);
            paint.foreground_is_default =
                style.border_colors[side].is_none() && style.foreground_is_default;
            let kind = if quote && side == 3 {
                DecorationKind::BlockQuoteBorder
            } else {
                DecorationKind::BlockBorder
            };
            push_box_rectangle(row, owner, kind, bounds, paint.clone());
        }
    }
    if let Some(divider) = &paragraph.block_box.collapsed_divider {
        if divider.positions.before && first {
            let y = start_y - (divider.height + divider.filler_before) * scale;
            push_collapsed_divider(row, paragraph, divider, plan, y);
        }
        // A diff gap represents a source paragraph by a single empty
        // line. Its displayed end can precede the source paragraph's end.
        if divider.positions.after
            && !row.wraps_to_next
            && row.text_range.end == row.hard_line_range.end
        {
            push_collapsed_divider(
                row,
                paragraph,
                divider,
                plan,
                end_y + divider.filler_after * scale,
            );
        }
    }
    row.decorations.append(&mut child_decorations);
}

/// The divider band fills the margin that stands for collapsed lines, across
/// the whole canvas, with its rules inside its top and bottom edges.
fn push_collapsed_divider(
    row: &mut VisualRow,
    paragraph: &ParagraphLayoutStyle,
    divider: &block_box::CollapsedDivider,
    plan: &BlockDecorationPlan,
    y: f32,
) {
    let owner = DecorationOwner::Paragraph(paragraph.block_id);
    let (left, right) = plan.canvas;
    let height = divider.height * plan.scale;
    let band = LayoutRect {
        x: left,
        y,
        width: (right - left).max(0.),
        height,
    };
    let mut paint = ResolvedTextPaint::default();
    if let Some(color) = divider.background {
        paint.foreground = color;
        paint.foreground_is_default = false;
        push_box_rectangle(
            row,
            owner,
            DecorationKind::CollapsedContext { rule: false },
            band,
            paint.clone(),
        );
    }
    for (index, (width, color)) in divider.rules.iter().enumerate() {
        let weight = (width * plan.scale).min(height * 0.5);
        if weight.is_nan() || weight <= 0. {
            continue;
        }
        paint.foreground = color.unwrap_or(paragraph.block_box.foreground);
        paint.foreground_is_default = color.is_none() && paragraph.block_box.foreground_is_default;
        let rule = LayoutRect {
            y: if index == 0 { y } else { y + height - weight },
            height: weight,
            ..band
        };
        push_box_rectangle(
            row,
            owner,
            DecorationKind::CollapsedContext { rule: true },
            rule,
            paint.clone(),
        );
    }
}

/// Whether a hard line begins the laid-out document: the first line, or the
/// first shown line after diff mode collapses the lines before it.
pub(crate) fn starts_document(hard_line_index: usize, paragraph: &ParagraphLayoutStyle) -> bool {
    hard_line_index == 0
        || paragraph
            .block_box
            .collapsed_divider
            .as_ref()
            .is_some_and(|divider| divider.positions.before)
}

/// Whether a paragraph ends the laid-out document although lines follow it:
/// diff mode collapses every one of them.
pub(crate) fn ends_document(paragraph: &ParagraphLayoutStyle) -> bool {
    paragraph
        .block_box
        .collapsed_divider
        .as_ref()
        .is_some_and(|divider| divider.positions.ends_document)
}

/// The icon is one title em square, vertically centered in the band, in the
/// title's color. The title is a placeholder spanning the band until
/// `shape_alert_titles` replaces it with shaped clusters on a baseline.
fn push_alert_heading(
    row: &mut VisualRow,
    owner: DecorationOwner,
    alert: &block_box::AlertHeading,
    x: f32,
    top: f32,
    scale: f32,
) {
    let size = alert.style.size * scale;
    let height = alert.height() * scale;
    let icon = LayoutRect {
        x,
        y: top + (height - size) * 0.5,
        width: size,
        height: size,
    };
    row.decorations.push(PositionedDecoration {
        kind: DecorationKind::AlertIcon { kind: alert.kind },
        owner: Some(owner),
        text: String::new(),
        x,
        advance: size,
        typographic_bounds: icon,
        ink_bounds: icon,
        render_run: None,
        paint: alert.paint.clone(),
        font_size: size,
        baseline: 0.,
    });
    let title = alert.kind.title();
    let start = x + size * 1.5;
    let width = title.chars().count() as f32 * size * 0.65;
    let bounds = LayoutRect {
        x: start,
        y: top,
        width,
        height,
    };
    row.decorations.push(PositionedDecoration {
        kind: DecorationKind::AlertTitle { kind: alert.kind },
        owner: Some(owner),
        text: title.into(),
        x: start,
        advance: width,
        typographic_bounds: bounds,
        ink_bounds: bounds,
        render_run: None,
        paint: alert.paint.clone(),
        font_size: size,
        baseline: top + height * 0.8,
    });
}

fn push_box_rectangle(
    row: &mut VisualRow,
    owner: DecorationOwner,
    kind: DecorationKind,
    rect: LayoutRect,
    paint: ResolvedTextPaint,
) {
    if rect.width <= 0. || rect.height <= 0. {
        return;
    }
    row.decorations.push(PositionedDecoration {
        kind,
        owner: Some(owner),
        text: String::new(),
        x: rect.x,
        advance: rect.width,
        typographic_bounds: rect,
        ink_bounds: rect,
        render_run: None,
        paint,
        font_size: 0.,
        baseline: 0.,
    });
}

fn starts_new_paragraph(current: &LineParagraphLayout, next: &LineParagraphLayout) -> bool {
    next.paragraph_index.is_none() || next.paragraph_index != current.paragraph_index
}

fn paragraph_row_boxes(
    canvas_left: f32,
    canvas_width: f32,
    paragraph: &ParagraphLayoutStyle,
    right_to_left: bool,
    scale: f32,
) -> (ParagraphRowBox, ParagraphRowBox) {
    let (left, right) = block_box::horizontal_insets(paragraph, right_to_left);
    let canvas_right = canvas_left + canvas_width - right * scale;
    let canvas_left = canvas_left + left * scale;
    let (continuation_left, continuation_right, first_left, first_right) = if right_to_left {
        let left = canvas_left + paragraph.trailing_indent;
        let right = canvas_right - paragraph.leading_indent;
        (left, right, left, right - paragraph.first_line_indent)
    } else {
        let left = canvas_left + paragraph.leading_indent;
        let right = canvas_right - paragraph.trailing_indent;
        (left, right, left + paragraph.first_line_indent, right)
    };
    (
        row_box(first_left, first_right),
        row_box(continuation_left, continuation_right),
    )
}

/// A continuation indent is paragraph margin geometry, never text or a run.
fn code_continuation_box(
    base: ParagraphRowBox,
    indent: f32,
    right_to_left: bool,
) -> ParagraphRowBox {
    if right_to_left {
        row_box(base.x, base.x + base.width - indent)
    } else {
        row_box(base.x + indent, base.x + base.width)
    }
}

/// List labels occupy an outside gutter. The measured label width determines
/// its left/right edge, so body text aligns with all continuation rows even
/// when proportional digits or a large font change the marker's advance.
fn list_first_row_box(
    first: ParagraphRowBox,
    continuation: ParagraphRowBox,
    paragraph: &ParagraphLayoutStyle,
    clusters: &[ShapedCluster],
    right_to_left: bool,
) -> ParagraphRowBox {
    let Some(marker) = &paragraph.list_marker_range else {
        return first;
    };
    if marker.is_empty()
        || clusters.first().map(|cluster| cluster.text_range.start) != Some(marker.start)
    {
        return first;
    }
    let mut width = 0.0;
    let mut end = marker.start;
    for cluster in clusters
        .iter()
        .take_while(|cluster| cluster.text_range.end <= marker.end)
    {
        width += cluster.advance;
        end = cluster.text_range.end;
    }
    if end != marker.end {
        return first;
    }
    let indent = paragraph.first_line_indent;
    if right_to_left {
        row_box(
            continuation.x,
            continuation.x + continuation.width - indent + width,
        )
    } else {
        row_box(
            continuation.x + indent - width,
            continuation.x + continuation.width,
        )
    }
}

fn row_box(left: f32, right: f32) -> ParagraphRowBox {
    ParagraphRowBox {
        x: left,
        width: (right - left).max(0.0),
    }
}

fn aligned_row_x(
    paragraph_box: ParagraphRowBox,
    row_width: f32,
    alignment: ParagraphAlignment,
    right_to_left: bool,
) -> f32 {
    let remaining = paragraph_box.width - row_width;
    match (alignment, right_to_left) {
        (ParagraphAlignment::Start, true) | (ParagraphAlignment::End, false) => {
            paragraph_box.x + remaining
        }
        (ParagraphAlignment::Center, _) => paragraph_box.x + remaining / 2.0,
        (ParagraphAlignment::Start, false) | (ParagraphAlignment::End, true) => paragraph_box.x,
    }
}

fn paragraph_row_advance(
    paragraph: &ParagraphLayoutStyle,
    row_height: f32,
    font_height: f32,
) -> f32 {
    if paragraph.image_paragraph {
        // The image occupies its fitted height. Only the extra space that the
        // paragraph font would receive is added below it.
        let extra = line_advance(font_height, paragraph.line_spacing) - font_height;
        row_height + extra.max(0.0)
    } else {
        line_advance(row_height, paragraph.line_spacing)
    }
}

pub(crate) fn line_advance(natural_height: f32, spacing: LineSpacing) -> f32 {
    match spacing {
        LineSpacing::Normal => natural_height,
        LineSpacing::Multiplier(multiplier) => natural_height * multiplier,
        LineSpacing::AtLeast(minimum) => natural_height.max(minimum),
        // Zero is an authored value accepted by both native style inspectors.
        // As in the AppKit paragraph preview's zero min/max line heights, it
        // leaves the font's natural height unconstrained. Preserve the saved
        // declaration while keeping row indexing, carets and navigation usable.
        LineSpacing::Exact(0.0) => natural_height,
        LineSpacing::Exact(exact) => exact,
    }
}

fn wrap_cluster_ranges(
    clusters: &[ShapedCluster],
    first_row_width: f32,
    continuation_width: f32,
    wrap: bool,
    word_breaks: &BTreeSet<usize>,
    control: &LayoutRunControl<'_>,
) -> Result<Vec<Range<usize>>, LayoutComputationError> {
    control.checkpoint()?;
    if clusters.is_empty() {
        return Ok(Vec::new());
    }
    if !wrap {
        return Ok(std::iter::once(0..clusters.len()).collect());
    }

    let mut rows = Vec::new();
    let mut start = 0;
    while start < clusters.len() {
        control.checkpoint()?;
        let usable_width = if rows.is_empty() {
            first_row_width
        } else {
            continuation_width
        };
        let mut width = 0.0;
        let mut next = start;
        let mut last_word_break = None;
        while next < clusters.len() {
            if (next - start) % CANCELLATION_CLUSTER_BATCH == 0 {
                control.checkpoint()?;
            }
            let candidate = width + clusters[next].advance;
            if candidate > usable_width {
                if let Some(word_break) = last_word_break {
                    next = word_break;
                    break;
                }
            }
            width = candidate;
            next += 1;
            if word_breaks.contains(&clusters[next - 1].text_range.end) {
                last_word_break = Some(next);
                if width >= usable_width {
                    break;
                }
            }
            // An indivisible word may exceed the row width. Continue through
            // its first Unicode line-break opportunity instead of inventing a
            // grapheme break; the positioned row exposes the horizontal overflow.
        }
        rows.push(start..next);
        start = next;
    }
    Ok(rows)
}

fn line_break_opportunities(
    line: &str,
    origin: usize,
    mut state: WrapBreakState,
    control: &LayoutRunControl<'_>,
) -> Result<BTreeSet<usize>, LayoutComputationError> {
    control.checkpoint()?;
    let mut result = BTreeSet::new();
    // Keep portable Unicode decisions in absolute UTF-8 coordinates. Wrapping
    // accepts an opportunity only at the end of a legal shaping cluster.
    // Check cancellation by consumed input, including an unbreakable giant word.
    for (index, (offset, character)) in line.char_indices().enumerate() {
        if index % CANCELLATION_CLUSTER_BATCH == 0 {
            control.checkpoint()?;
        }
        if state.push(character) && offset > 0 {
            let absolute = origin
                .checked_add(offset)
                .ok_or(LayoutError::InvalidTextOffset(origin))?;
            result.insert(absolute);
        }
    }
    control.checkpoint()?;
    result.insert(
        origin
            .checked_add(line.len())
            .ok_or(LayoutError::InvalidTextOffset(origin))?,
    );
    Ok(result)
}

fn line_break_opportunities_for_slice(
    captured: &str,
    capture_origin: usize,
    work_start: usize,
    state: WrapBreakState,
    control: &LayoutRunControl<'_>,
) -> Result<BTreeSet<usize>, LayoutComputationError> {
    let local_work_start = work_start
        .checked_sub(capture_origin)
        .filter(|offset| *offset <= captured.len() && captured.is_char_boundary(*offset))
        .ok_or(LayoutError::InvalidTextOffset(work_start))?;
    // Exact break state comes from the hard-line start or the resume checkpoint;
    // shaping context alone cannot recover arbitrary Unicode prefix state.
    line_break_opportunities(&captured[local_work_start..], work_start, state, control)
}

/// Split `text` into hard-line ranges expressed from `origin`, checkpointing
/// for cancellation as the scan proceeds.
///
/// This is the only definition of where the engine believes hard lines begin
/// and end. Callers preparing text for layout use it too, so a composition
/// overlay and the engine can never disagree about the same content.
fn hard_line_ranges_cancellable(
    text: &str,
    origin: usize,
    control: &LayoutRunControl<'_>,
) -> Result<Vec<Range<usize>>, LayoutComputationError> {
    control.checkpoint()?;
    let mut lines = Vec::new();
    let mut start = origin;
    let mut next_checkpoint = CANCELLATION_TEXT_SCAN_BYTES;
    for (local, character) in text.char_indices() {
        if local >= next_checkpoint {
            control.checkpoint()?;
            next_checkpoint = local.saturating_add(CANCELLATION_TEXT_SCAN_BYTES);
        }
        if character == '\n' {
            let offset = origin + local;
            lines.push(start..offset);
            start = offset + 1;
        }
    }
    lines.push(start..origin + text.len());
    control.checkpoint()?;
    Ok(lines)
}

/// Synchronous counterpart of [`hard_line_ranges_cancellable`]. A scan which
/// cannot be cancelled cannot fail.
pub(crate) fn hard_line_ranges(text: &str, origin: usize) -> Vec<Range<usize>> {
    hard_line_ranges_cancellable(
        text,
        origin,
        &LayoutRunControl::synchronous(&NeverCancelled),
    )
    .expect("a never-cancelled hard-line scan cannot fail")
}

fn logical_grapheme_boundaries(
    text: &str,
    origin: usize,
    control: &LayoutRunControl<'_>,
) -> Result<Vec<usize>, LayoutComputationError> {
    let mut boundaries = Vec::with_capacity(text.len() + 1);
    let mut index = 0usize;
    let mut push = |offset: usize, boundaries: &mut Vec<usize>| {
        if index.is_multiple_of(CANCELLATION_CLUSTER_BATCH) {
            control.checkpoint()?;
        }
        index += 1;
        boundaries.push(
            origin
                .checked_add(offset)
                .ok_or(LayoutError::InvalidTextOffset(origin))?,
        );
        Ok::<(), LayoutComputationError>(())
    };
    // Clusters always break after a line feed. Within a line, two adjacent
    // ASCII bytes other than CR LF always form a boundary, so ordinary prose
    // needs no segmentation.
    let mut line_start = 0;
    for line in text.split_inclusive('\n') {
        if line.is_ascii() {
            let bytes = line.as_bytes();
            for (offset, &byte) in bytes.iter().enumerate() {
                if offset == 0 || !(bytes[offset - 1] == b'\r' && byte == b'\n') {
                    push(line_start + offset, &mut boundaries)?;
                }
            }
        } else {
            for (offset, _) in line.grapheme_indices(true) {
                push(line_start + offset, &mut boundaries)?;
            }
        }
        line_start += line.len();
    }
    let end = origin
        .checked_add(text.len())
        .ok_or(LayoutError::InvalidTextOffset(origin))?;
    if boundaries.last().copied() != Some(end) {
        boundaries.push(end);
    }
    control.checkpoint()?;
    Ok(boundaries)
}

fn boundaries_in_ordered_ranges(
    boundaries: Vec<usize>,
    ranges: &[Range<usize>],
    control: &LayoutRunControl<'_>,
) -> Result<Vec<usize>, LayoutComputationError> {
    let mut selected = Vec::with_capacity(boundaries.len());
    let mut range_index = 0;
    for (index, boundary) in boundaries.into_iter().enumerate() {
        if index % CANCELLATION_CLUSTER_BATCH == 0 {
            control.checkpoint()?;
        }
        while ranges
            .get(range_index)
            .is_some_and(|range| range.end < boundary)
        {
            range_index += 1;
        }
        if ranges
            .get(range_index)
            .is_some_and(|range| range.start <= boundary && boundary <= range.end)
        {
            selected.push(boundary);
        }
    }
    control.checkpoint()?;
    Ok(selected)
}

fn fragment_range_at_graphemes(
    text: &str,
    range: Range<usize>,
    control: &LayoutRunControl<'_>,
) -> Result<Vec<Range<usize>>, LayoutComputationError> {
    control.checkpoint()?;
    if range.is_empty() {
        return Ok(vec![range]);
    }
    let mut result = Vec::new();
    let mut start = range.start;
    while start < range.end {
        // Each ordinary interval owns at most MAX_SHAPE_FRAGMENT_BYTES, so
        // checking once per interval bounds cancellation latency by one
        // shaping fragment. A single extended grapheme may exceed that bound
        // and remains necessarily indivisible.
        control.checkpoint()?;
        let target = (start + MAX_SHAPE_FRAGMENT_BYTES).min(range.end);
        let end = if target == range.end {
            range.end
        } else {
            let slice = &text[start..range.end];
            slice
                .grapheme_indices(true)
                .map(|(offset, _)| start + offset)
                .take_while(|boundary| *boundary <= target)
                .filter(|boundary| *boundary > start)
                .last()
                .unwrap_or_else(|| {
                    start
                        + slice
                            .grapheme_indices(true)
                            .nth(1)
                            .map_or(slice.len(), |(offset, _)| offset)
                })
        };
        result.push(start..end);
        start = end;
    }
    Ok(result)
}

fn context_before_range(text: &str, offset: usize, hard_line: &Range<usize>) -> Range<usize> {
    let target = offset
        .saturating_sub(SHAPING_CONTEXT_BYTES)
        .max(hard_line.start);
    let mut start = offset;
    for (relative_start, _) in text[hard_line.start..offset].grapheme_indices(true).rev() {
        start = hard_line.start + relative_start;
        if start <= target {
            break;
        }
    }
    start..offset
}

fn context_after_range(text: &str, offset: usize, hard_line: &Range<usize>) -> Range<usize> {
    let mut end = offset;
    for (relative_start, grapheme) in text[offset..hard_line.end].grapheme_indices(true) {
        end = offset + relative_start + grapheme.len();
        if end - offset >= SHAPING_CONTEXT_BYTES {
            break;
        }
    }
    offset..end
}

fn styles_for_shaping_span(
    style_runs: &[ShapeStyleRun],
    shaping_span: &Range<usize>,
) -> (Vec<ShapeStyleRun>, Vec<ShapeStyleRun>) {
    let global: Vec<_> = style_runs
        .iter()
        .filter_map(|run| {
            let start = run.text_range.start.max(shaping_span.start);
            let end = run.text_range.end.min(shaping_span.end);
            (start < end).then(|| ShapeStyleRun {
                text_range: start..end,
                style: run.style.clone(),
            })
        })
        .collect();
    let relative = global
        .iter()
        .map(|run| ShapeStyleRun {
            text_range: (run.text_range.start - shaping_span.start)
                ..(run.text_range.end - shaping_span.start),
            style: run.style.clone(),
        })
        .collect();
    (global, relative)
}

fn validate_style_runs_structure(style_runs: &[ShapeStyleRun]) -> Result<(), LayoutError> {
    let mut previous_end = 0;
    for (index, run) in style_runs.iter().enumerate() {
        if run.text_range.start >= run.text_range.end {
            return Err(LayoutError::InvalidStyleRun {
                index,
                reason: "style run must be non-empty",
            });
        }
        if index > 0 && run.text_range.start < previous_end {
            return Err(LayoutError::InvalidStyleRun {
                index,
                reason: "style runs must be sorted and non-overlapping",
            });
        }
        if !run.style.is_valid() {
            return Err(LayoutError::InvalidStyleRun {
                index,
                reason: "style metrics are invalid",
            });
        }
        previous_end = run.text_range.end;
    }
    Ok(())
}

/// Order two caret stops sharing an x so the downstream stop wins. Every
/// caret-placement path must agree on this, or the same click resolves to a
/// different boundary depending on which path resolved it.
pub(crate) fn affinity_rank(affinity: BoundaryAffinity) -> u8 {
    match affinity {
        BoundaryAffinity::Downstream => 0,
        BoundaryAffinity::Upstream => 1,
    }
}

/// The caret stop in `row` nearest to `x`, breaking ties by affinity and then
/// by text offset so the choice is total and reproducible.
///
/// This is the only definition of "nearest caret" available to callers outside
/// layout. Cursor placement, layout motions, and Visual Block endpoints all
/// resolve through it, so a click cannot land differently depending on which
/// one asked.
pub(crate) fn nearest_caret(row: &VisualRow, x: f32) -> Option<&PositionedCaret> {
    row.carets.iter().min_by(|left, right| {
        (left.x - x)
            .abs()
            .partial_cmp(&(right.x - x).abs())
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                affinity_rank(left.point.affinity).cmp(&affinity_rank(right.point.affinity))
            })
            .then_with(|| left.point.text_offset.cmp(&right.point.text_offset))
    })
}

fn finite_nonnegative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn add_insets(view: EdgeInsets, document: EdgeInsets) -> EdgeInsets {
    EdgeInsets {
        top: view.top + document.top,
        left: view.left + document.left,
        bottom: view.bottom + document.bottom,
        right: view.right + document.right,
    }
}

fn usable_width(width: f32, insets: EdgeInsets) -> f32 {
    (width - insets.left - insets.right).max(0.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn ascii_grapheme_fast_path_matches_unicode_segmentation() {
        let control = LayoutRunControl::synchronous(&NeverCancelled);
        for text in [
            "",
            "a",
            "ab\r\ncd\n",
            "\r\n\r\n",
            "\r\r\n\n",
            "plain prose.\nnext line",
            "e\u{301} x\ny",
            "a\u{200D}b",
            "\n\u{301}",
            "abc\r",
            "\r",
            "x\r\n\u{301}y",
            "👩🏽‍💻 ok\nfine\r\nend",
        ] {
            let expected: Vec<usize> = text
                .grapheme_indices(true)
                .map(|(offset, _)| offset + 7)
                .chain(std::iter::once(text.len() + 7))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            assert_eq!(
                logical_grapheme_boundaries(text, 7, &control).unwrap(),
                expected,
                "{text:?}"
            );
        }
    }

    use super::*;
    use crate::document::{
        Block, BlockKind, BlockProperties, BlockRole, BlockStyle, CharacterProperties, Document,
        DocumentStyleAssignment, Encoding, FileFormat, Format, StyleDefinitionMetadata, StyleId,
        StyleSheet, TextRange,
    };
    use crate::layout::DocumentStyleInput;
    use std::cell::Cell;

    fn lay_out(
        text: &str,
        width: f32,
    ) -> (
        Document,
        LayoutEngine<crate::layout::MockTextMeasurementProvider>,
        ViewLayout,
    ) {
        let document = Document::new(text);
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(width, 400.0);
        engine.relayout(&document, &mut view).unwrap();
        (document, engine, view)
    }

    fn lay_out_regional_line(
        engine: &mut LayoutEngine<crate::layout::MockTextMeasurementProvider>,
        document: &Document,
        view: &ViewLayout,
        hard_line: usize,
    ) -> RegionalLayoutSnapshot {
        let line_range =
            document.line_start(hard_line).unwrap()..document.line_end(hard_line).unwrap();
        let following_line_range = (hard_line + 1 < document.line_count()).then(|| {
            document.line_start(hard_line + 1).unwrap()..document.line_end(hard_line + 1).unwrap()
        });
        let styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
        let captured_view = view.capture_for_regional_layout_job(line_range.clone());

        engine
            .layout_hard_line_region_cancellable(
                document.id(),
                document.revision(),
                &document.owned_text()[line_range.clone()],
                line_range.start,
                std::slice::from_ref(&line_range),
                hard_line,
                document.line_count(),
                document.text_len(),
                following_line_range,
                &styles,
                &captured_view,
                &NeverCancelled,
            )
            .unwrap()
    }

    fn insert_paragraph_style(
        sheet: &mut StyleSheet,
        name: &str,
        block: BlockProperties,
        character: CharacterProperties,
    ) -> StyleId {
        let id: StyleId = name.into();
        sheet
            .insert_block_style(
                BlockStyle {
                    id: id.clone(),
                    based_on: Some(sheet.base_paragraph.clone()),
                    next_paragraph_style: None,
                    role: BlockRole::Paragraph,
                    character,
                    block,
                },
                StyleDefinitionMetadata::generated(name),
            )
            .unwrap();
        id
    }

    fn resolve_fixture_styles(
        text: &str,
        blocks: &[Block],
        sheet: &StyleSheet,
    ) -> DocumentLayoutStyles {
        let document_style = DocumentStyleAssignment::new(sheet.base_paragraph.clone());
        DocumentLayoutStyles::resolve_input(DocumentStyleInput {
            text,
            blocks,
            style_spans: &[],
            style_sheet: sheet,
            document_style: &document_style,
        })
        .unwrap()
    }

    fn assert_height_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= expected.abs().max(1.0) * 1.0e-6,
            "expected height {expected}, got {actual}"
        );
    }

    #[test]
    fn partial_snapshot_globalizes_cluster_bounds_with_their_visual_row() {
        let document = Document::new("zero\none\ntwo");
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let view = ViewLayout::new(200.0, 100.0);
        let region = lay_out_regional_line(&mut engine, &document, &view, 2);
        let relative_row = region.lines()[0].rows()[0].clone();
        assert!(!relative_row.clusters.is_empty());

        let mut height_index = ViewHeightIndex::new_estimated(document.line_count(), 40.0).unwrap();
        height_index
            .set_exact_height(2, region.lines()[0].height())
            .unwrap();
        let line_top = height_index.prefix_height(2).unwrap().height() as f32;
        let snapshot = partial_snapshot_from_region(&region, &height_index, 1.).unwrap();
        let positioned_row = &snapshot.rows[0];

        assert!((positioned_row.y - (relative_row.y + line_top)).abs() < 1.0e-5);
        assert!((positioned_row.baseline - (relative_row.baseline + line_top)).abs() < 1.0e-5);
        for (positioned, relative) in positioned_row.clusters.iter().zip(&relative_row.clusters) {
            assert!(
                (positioned.typographic_bounds.y - (relative.typographic_bounds.y + line_top))
                    .abs()
                    < 1.0e-5
            );
            assert!((positioned.ink_bounds.y - (relative.ink_bounds.y + line_top)).abs() < 1.0e-5);
        }
    }

    #[test]
    fn partial_snapshot_height_refresh_moves_cluster_bounds_with_their_visual_row() {
        let document = Document::new("zero\none\ntwo");
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let view = ViewLayout::new(200.0, 100.0);
        let visible_region = lay_out_regional_line(&mut engine, &document, &view, 2);

        let mut old_height_index =
            ViewHeightIndex::new_estimated(document.line_count(), 40.0).unwrap();
        old_height_index
            .set_exact_height(2, visible_region.lines()[0].height())
            .unwrap();
        let old_snapshot =
            partial_snapshot_from_region(&visible_region, &old_height_index, 1.).unwrap();

        let changed_region = lay_out_regional_line(&mut engine, &document, &view, 0);
        let mut new_height_index = old_height_index.clone();
        new_height_index
            .set_exact_height(0, changed_region.lines()[0].height())
            .unwrap();
        let old_start = old_snapshot.coverage.vertical_range().unwrap().start;
        let new_start = new_height_index.prefix_height(2).unwrap().height() as f32;
        let delta = new_start - old_start;
        assert!(delta.abs() > 1.0);

        let refreshed = refresh_partial_snapshot_after_height_change(
            Some(&old_snapshot),
            &changed_region,
            &new_height_index,
            0..1,
            LayoutRevision(99),
        )
        .unwrap()
        .unwrap();

        for (new_row, old_row) in refreshed.rows.iter().zip(old_snapshot.rows.iter()) {
            assert!((new_row.y - (old_row.y + delta)).abs() < 1.0e-5);
            assert!((new_row.baseline - (old_row.baseline + delta)).abs() < 1.0e-5);
            for (new_cluster, old_cluster) in new_row.clusters.iter().zip(&old_row.clusters) {
                assert!(
                    (new_cluster.typographic_bounds.y - (old_cluster.typographic_bounds.y + delta))
                        .abs()
                        < 1.0e-5
                );
                assert!(
                    (new_cluster.ink_bounds.y - (old_cluster.ink_bounds.y + delta)).abs() < 1.0e-5
                );
            }
        }
    }

    #[test]
    fn wide_proportional_text_scrolls_without_mutating_document_geometry() {
        let document = Document::new("Wi".repeat(16));
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(80.0, 100.0);
        view.set_wrap(false);
        engine.relayout(&document, &mut view).unwrap();

        let snapshot = view.snapshot().unwrap();
        assert!(snapshot.rows[0].clusters[0].advance > snapshot.rows[0].clusters[1].advance);
        assert!(snapshot.content_width_is_exact);
        assert!(snapshot.content_width > snapshot.viewport_width);
        let maximum = view.maximum_viewport_left().unwrap();
        assert!(maximum > 0.0);
        let revision = snapshot.revision;
        let configuration = view.configuration_generation();
        let rows = snapshot.rows.clone();
        let provider_requests = engine.provider().request_calls();

        view.set_viewport_left(maximum / 2.0).unwrap();

        assert_eq!(view.viewport_left(), maximum / 2.0);
        assert_eq!(view.configuration_generation(), configuration);
        assert_eq!(view.snapshot().unwrap().revision, revision);
        assert_eq!(view.snapshot().unwrap().rows, rows);
        assert_eq!(engine.provider().request_calls(), provider_requests);

        view.set_viewport_left(f32::MAX).unwrap();
        assert_eq!(view.viewport_left(), maximum);
        view.set_viewport_left(-50.0).unwrap();
        assert_eq!(view.viewport_left(), 0.0);
    }

    #[test]
    fn unwrapped_resize_preserves_then_clamps_scroll_after_exact_relayout() {
        let document = Document::new("W".repeat(40));
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(120.0, 100.0);
        view.set_wrap(false);
        engine.relayout(&document, &mut view).unwrap();
        let provider_requests = engine.provider().request_calls();
        let old_maximum = view.maximum_viewport_left().unwrap();
        assert!(old_maximum > 300.0);
        view.set_viewport_left(300.0).unwrap();

        view.resize(400.0, 100.0);
        assert_eq!(view.viewport_left(), 300.0);
        assert_eq!(view.maximum_viewport_left(), None);

        engine.relayout(&document, &mut view).unwrap();
        let resized_maximum = view.maximum_viewport_left().unwrap();
        assert!(resized_maximum < 300.0);
        assert_eq!(view.viewport_left(), resized_maximum);
        assert_eq!(engine.provider().request_calls(), provider_requests);

        let preserved = resized_maximum / 2.0;
        view.set_viewport_left(preserved).unwrap();
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(view.viewport_left(), preserved);
        assert_eq!(engine.provider().request_calls(), provider_requests);
    }

    #[test]
    fn wrapped_overflow_remains_horizontally_scrollable_and_invalid_values_are_atomic() {
        let document = Document::new("W".repeat(24));
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(80.0, 100.0);
        view.set_wrap(false);
        engine.relayout(&document, &mut view).unwrap();
        view.set_viewport_left(20.0).unwrap();

        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                view.set_viewport_left(invalid),
                Err(LayoutError::InvalidGeometry)
            );
            assert_eq!(view.viewport_left(), 20.0);
        }

        view.set_wrap(true);
        assert_eq!(view.viewport_left(), 0.0);
        assert_eq!(view.maximum_viewport_left(), None);
        engine.relayout(&document, &mut view).unwrap();
        assert!(view.maximum_viewport_left().unwrap() > 30.0);
        view.set_viewport_left(30.0).unwrap();
        assert_eq!(view.viewport_left(), 30.0);

        view.set_wrap(false);
        assert_eq!(view.viewport_left(), 30.0);
    }

    #[test]
    fn horizontal_scroll_state_is_independent_between_views() {
        let document = Document::new("Wi".repeat(20));
        let mut first_engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut second_engine =
            LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut first = ViewLayout::new(100.0, 100.0);
        let mut second = ViewLayout::new(100.0, 100.0);
        first.set_wrap(false);
        second.set_wrap(false);
        first_engine.relayout(&document, &mut first).unwrap();
        second_engine.relayout(&document, &mut second).unwrap();
        assert_eq!(
            first.snapshot().unwrap().rows,
            second.snapshot().unwrap().rows
        );

        first.set_viewport_left(40.0).unwrap();

        assert_eq!(first.viewport_left(), 40.0);
        assert_eq!(second.viewport_left(), 0.0);
        assert_eq!(
            first.snapshot().unwrap().rows,
            second.snapshot().unwrap().rows
        );
    }

    #[test]
    fn mixed_widths_and_sizes_control_row_metrics() {
        let document = Document::new("iiWW");
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(500.0, 200.0);
        let large = ResolvedTextStyle {
            size: 28.0,
            ..ResolvedTextStyle::default()
        };
        view.set_style_runs(vec![ShapeStyleRun {
            text_range: 2..4,
            style: large,
        }])
        .unwrap();

        engine.relayout(&document, &mut view).unwrap();
        let snapshot = view.snapshot().unwrap();
        let row = &snapshot.rows[0];
        assert_eq!(row.clusters.len(), 4);
        assert!(row.clusters[2].advance > row.clusters[0].advance * 3.5);
        assert!((row.ascent - 28.0 * 0.78).abs() < 0.001);
        assert!((row.descent - 28.0 * 0.22).abs() < 0.001);
        assert_eq!(row.baseline, row.y + row.ascent);
        assert!(
            row.clusters[2].typographic_bounds.height > row.clusters[0].typographic_bounds.height
        );
        assert!(row.clusters.iter().all(|cluster| {
            cluster
                .render_run
                .as_ref()
                .is_some_and(|run| run.metrics_generation == MetricsGeneration(1))
        }));
        let ink = row.ink_bounds().unwrap();
        assert!(ink.width >= row.width);
        assert!(ink.y <= row.baseline);
    }

    #[test]
    fn default_row_advance_is_stable_and_tracks_its_measurement_dependencies() {
        let document = Document::new("styled text");
        let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
        styles.whitespace_shaping_style.size = 17.0;
        styles.default_line_spacing = LineSpacing::Multiplier(1.5);
        styles.paragraphs[0].default_shaping_style.size = 34.0;
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(300.0, 100.0);
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles.clone(),
                &mut view,
            )
            .unwrap();
        let base_advance = 17.0 * 1.12 * 1.5;
        assert!((view.snapshot().unwrap().default_row_advance - base_advance).abs() < 0.001);
        assert!((view.snapshot().unwrap().rows[0].height() - 34.0 * 1.12).abs() < 0.001);
        let requests = engine.provider().request_calls();

        // Wrapping, viewport size and the visible paragraph's font do not
        // change the ordinary paragraph basis or repeat its measurement.
        view.resize(60.0, 40.0);
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles.clone(),
                &mut view,
            )
            .unwrap();
        assert_eq!(engine.provider().request_calls(), requests);
        assert!((view.snapshot().unwrap().default_row_advance - base_advance).abs() < 0.001);
        styles.paragraphs[0].default_shaping_style.size = 60.0;
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles.clone(),
                &mut view,
            )
            .unwrap();
        assert!((view.snapshot().unwrap().default_row_advance - base_advance).abs() < 0.001);
        assert_eq!(engine.provider().request_calls(), requests + 1);

        view.set_scale(2.0).unwrap();
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles.clone(),
                &mut view,
            )
            .unwrap();
        assert!((view.snapshot().unwrap().default_row_advance - base_advance * 2.0).abs() < 0.001);
        view.set_default_style(ResolvedTextStyle {
            size: 11.0,
            ..Default::default()
        })
        .unwrap();
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles.clone(),
                &mut view,
            )
            .unwrap();
        assert!(
            (view.snapshot().unwrap().default_row_advance - 11.0 * 2.0 * 1.12 * 1.5).abs() < 0.001
        );
        let requests = engine.provider().request_calls();
        styles.default_line_spacing = LineSpacing::Multiplier(2.0);
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles.clone(),
                &mut view,
            )
            .unwrap();
        assert!(
            (view.snapshot().unwrap().default_row_advance - 11.0 * 2.0 * 1.12 * 2.0).abs() < 0.001
        );
        assert_eq!(
            engine.provider().request_calls(),
            requests,
            "spacing reuses font metrics"
        );

        engine
            .provider_mut()
            .set_metrics_generation(MetricsGeneration(2));
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles.clone(),
                &mut view,
            )
            .unwrap();
        assert_eq!(
            view.snapshot().unwrap().metrics_generation,
            MetricsGeneration(2)
        );
        assert_eq!(engine.provider().request_calls(), requests + 1);
        engine
            .provider_mut()
            .set_measurement_environment_id(MeasurementEnvironmentId(2));
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles,
                &mut view,
            )
            .unwrap();
        assert_eq!(
            view.snapshot().unwrap().measurement_environment_id,
            MeasurementEnvironmentId(2)
        );
        assert_eq!(engine.provider().request_calls(), requests + 2);
    }

    #[test]
    fn zero_exact_spacing_preserves_rows_and_a_cached_navigation_unit() {
        for text in ["", "first\nsecond"] {
            let document = Document::new(text);
            let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
            styles.whitespace_shaping_style.size = 17.0;
            for paragraph in &mut styles.paragraphs {
                paragraph.line_spacing = LineSpacing::Exact(0.0);
            }
            let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
            let mut view = ViewLayout::new(300.0, 100.0);
            let mut requests = None;
            for (spacing, expected) in [
                (LineSpacing::Exact(0.0), 17.0 * 1.12),
                (LineSpacing::Exact(9.0), 9.0),
                (LineSpacing::AtLeast(0.0), 17.0 * 1.12),
                (LineSpacing::Exact(0.0), 17.0 * 1.12),
            ] {
                styles.default_line_spacing = spacing;
                engine
                    .relayout_styled_text(
                        document.id(),
                        document.revision(),
                        &document.owned_text(),
                        styles.clone(),
                        &mut view,
                    )
                    .unwrap();
                let snapshot = view.snapshot().unwrap();
                assert!((snapshot.default_row_advance - expected).abs() < 0.001);
                assert!(!snapshot.rows.is_empty());
                assert!(snapshot
                    .rows
                    .iter()
                    .all(|row| row.line_advance == row.natural_height()));
                assert!(
                    styles
                        .paragraphs
                        .iter()
                        .all(|paragraph| paragraph.line_spacing == LineSpacing::Exact(0.0)),
                    "the display fallback must not rewrite authored zero spacing"
                );
                assert!(snapshot.total_height.is_finite() && snapshot.total_height > 0.0);
                let calls = engine.provider().request_calls();
                assert_eq!(
                    *requests.get_or_insert(calls),
                    calls,
                    "spacing changes must reuse the measured default font"
                );
            }
        }
    }

    #[test]
    fn default_row_advance_is_carried_through_regional_snapshots() {
        let document = Document::new("styled text");
        let mut styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
        styles.whitespace_shaping_style.size = 17.0;
        styles.default_line_spacing = LineSpacing::Multiplier(1.5);
        styles.paragraphs[0].default_shaping_style.size = 34.0;
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let view = ViewLayout::new(300.0, 100.0);
        let line = 0..document.text_len();
        let configuration = view.capture_for_regional_layout_job(line.clone());
        let region = engine
            .layout_hard_line_region_cancellable(
                document.id(),
                document.revision(),
                &document.owned_text(),
                0,
                std::slice::from_ref(&line),
                0,
                1,
                document.text_len(),
                None,
                &styles,
                &configuration,
                &NeverCancelled,
            )
            .unwrap();
        let base_advance = 17.0 * 1.12 * 1.5;
        assert!((region.default_row_advance - base_advance).abs() < 0.001);
        let mut height_index = ViewHeightIndex::new_estimated(1, 20.0).unwrap();
        height_index
            .set_exact_height(0, region.lines[0].height())
            .unwrap();
        let snapshot = partial_snapshot_from_region(&region, &height_index, 1.).unwrap();
        assert!((snapshot.default_row_advance - base_advance).abs() < 0.001);
        let requests = engine.provider().request_calls();
        engine
            .layout_hard_line_region_cancellable(
                document.id(),
                document.revision(),
                &document.owned_text(),
                0,
                std::slice::from_ref(&line),
                0,
                1,
                document.text_len(),
                None,
                &styles,
                &configuration,
                &NeverCancelled,
            )
            .unwrap();
        assert_eq!(engine.provider().request_calls(), requests);
    }

    #[test]
    fn markdown_block_styles_feed_shaping_without_view_configuration() {
        let document = Document::from_bytes(
            b"# Heading\nparagraph".to_vec(),
            Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(500.0, 200.0);
        engine.relayout(&document, &mut view).unwrap();

        let snapshot = view.snapshot().unwrap();
        assert_eq!(
            snapshot.document_style_revision,
            Some(StyleSheetRevision(1))
        );
        assert!((snapshot.rows[0].ascent - 24.0 * 0.78).abs() < 0.001);
        assert!((snapshot.rows[1].ascent - 14.0 * 0.78).abs() < 0.001);
        assert_eq!(
            snapshot.rows[0].clusters[0].fallback_font.as_ref(),
            crate::document::DEFAULT_FONT_FAMILY
        );
    }

    #[test]
    fn document_layout_uses_semantic_mac_hard_lines_while_raw_text_defaults_to_u000a() {
        let document = Document::from_bytes_with_file_format(
            b"alpha\nliteral\romega\ninside".to_vec(),
            Encoding::Utf8,
            Format::PlainText,
            FileFormat::Mac,
        )
        .unwrap();
        assert_eq!(document.owned_text(), "alpha\nliteral\nomega\ninside");
        assert_eq!(document.line_count(), 2);

        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(1_000.0, 200.0);
        engine.relayout(&document, &mut view).unwrap();

        let snapshot = view.snapshot().unwrap();
        let first = document.line_start(0).unwrap()..document.line_end(0).unwrap();
        let second = document.line_start(1).unwrap()..document.line_end(1).unwrap();
        assert_eq!(snapshot.coverage.hard_lines(), 0..2);
        assert_eq!(snapshot.rows.len(), 2);
        assert_eq!(snapshot.rows[0].hard_line_range, first.clone());
        assert_eq!(snapshot.rows[1].hard_line_range, second.clone());
        assert!(snapshot.rows[0]
            .clusters
            .iter()
            .any(|cluster| cluster.text_range == (5..6)));
        let second_literal_lf = second.start + "omega".len();
        assert!(snapshot.rows[1]
            .clusters
            .iter()
            .any(|cluster| { cluster.text_range == (second_literal_lf..second_literal_lf + 1) }));

        let mut raw_view = ViewLayout::new(1_000.0, 200.0);
        let styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles,
                &mut raw_view,
            )
            .unwrap();
        assert_eq!(raw_view.snapshot().unwrap().rows.len(), 4);
    }

    #[test]
    fn explicit_view_shaping_overrides_can_be_cleared() {
        let document = Document::new("text");
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(500.0, 200.0);
        view.set_default_style(ResolvedTextStyle {
            font_families: vec!["View Override".to_owned()],
            size: 10.0,
            ..ResolvedTextStyle::default()
        })
        .unwrap();
        engine.relayout(&document, &mut view).unwrap();
        assert!((view.snapshot().unwrap().rows[0].ascent - 10.0 * 0.78).abs() < 0.001);
        assert_eq!(
            view.snapshot().unwrap().rows[0].clusters[0]
                .fallback_font
                .as_ref(),
            "View Override"
        );

        view.clear_default_style_override();
        engine.relayout(&document, &mut view).unwrap();
        assert!((view.snapshot().unwrap().rows[0].ascent - 14.0 * 0.78).abs() < 0.001);
        assert_eq!(
            view.snapshot().unwrap().rows[0].clusters[0]
                .fallback_font
                .as_ref(),
            crate::document::DEFAULT_FONT_FAMILY
        );
    }

    #[test]
    fn paragraph_indents_wrap_alignment_and_resize_reuse_shaping() {
        let document = Document::new("ab cd ef gh ij");
        let mut sheet = StyleSheet::default();
        let paragraph_style = insert_paragraph_style(
            &mut sheet,
            "NarrowFirstLine",
            BlockProperties {
                first_line_indent: Some(60.0),
                leading_indent: Some(10.0),
                trailing_indent: Some(10.0),
                alignment: Some(ParagraphAlignment::Center),
                ..BlockProperties::default()
            },
            CharacterProperties::default(),
        );
        let blocks = [Block::new(
            41,
            0..document.text_len(),
            BlockKind::Paragraph,
            paragraph_style,
            None,
        )];
        let styles = resolve_fixture_styles(&document.owned_text(), &blocks, &sheet);
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(120.0, 300.0);
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                styles.clone(),
                &mut view,
            )
            .unwrap();

        let rows = &view.snapshot().unwrap().rows;
        assert!(rows.len() >= 2);
        assert_eq!(rows[0].paragraph_id, Some(41));
        assert_eq!(rows[0].paragraph_content_x, 70.0);
        assert_eq!(rows[0].paragraph_content_width, 40.0);
        assert_eq!(rows[1].paragraph_content_x, 10.0);
        assert_eq!(rows[1].paragraph_content_width, 100.0);
        assert!(rows[0].clusters[0].x > rows[0].paragraph_content_x);
        let snapshot = view.snapshot().unwrap();
        for row in snapshot.rows.iter() {
            let y = row.y + row.height() / 2.;
            assert!(snapshot
                .row_selection_hit_test(LayoutPoint {
                    x: row.paragraph_content_x - 2.01,
                    y
                })
                .unwrap());
            assert!(!snapshot
                .row_selection_hit_test(LayoutPoint {
                    x: row.paragraph_content_x - 2.,
                    y
                })
                .unwrap());
            assert!(
                !snapshot
                    .row_selection_hit_test(LayoutPoint {
                        x: row.clusters[0].x - 1.,
                        y
                    })
                    .unwrap(),
                "alignment space belongs to ordinary text placement"
            );
        }
        let centered_x = rows[0].clusters[0].x;
        let shape_calls = engine.provider().request_calls();

        let mut end_aligned = styles.clone();
        end_aligned.paragraphs[0].alignment = ParagraphAlignment::End;
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                end_aligned.clone(),
                &mut view,
            )
            .unwrap();
        assert_eq!(engine.provider().request_calls(), shape_calls);
        assert!(view.snapshot().unwrap().rows[0].clusters[0].x > centered_x);

        view.resize(150.0, 300.0);
        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                &document.owned_text(),
                end_aligned,
                &mut view,
            )
            .unwrap();
        assert_eq!(engine.provider().request_calls(), shape_calls);
        assert_eq!(view.snapshot().unwrap().usable_width, 150.0);
        let snapshot = view.snapshot().unwrap();
        for row in snapshot.rows.iter() {
            let y = row.y + row.height() / 2.;
            assert!(snapshot
                .row_selection_hit_test(LayoutPoint {
                    x: row.paragraph_content_x - 3.,
                    y
                })
                .unwrap());
            assert!(!snapshot
                .row_selection_hit_test(LayoutPoint {
                    x: row.paragraph_content_x - 1.,
                    y
                })
                .unwrap());
        }
        assert_eq!(engine.provider().request_calls(), shape_calls);
    }

    #[test]
    fn mixed_paragraph_spacing_line_rules_and_empty_style_are_exact() {
        let text = "a\nb\n";
        let document = Document::new(text);
        let mut sheet = StyleSheet::default();
        let doubled = insert_paragraph_style(
            &mut sheet,
            "Doubled",
            BlockProperties {
                margin_top: Some(3.0),
                margin_bottom: Some(4.0),
                line_spacing: Some(LineSpacing::Multiplier(2.0)),
                ..BlockProperties::default()
            },
            CharacterProperties::default(),
        );
        let minimum = insert_paragraph_style(
            &mut sheet,
            "Minimum",
            BlockProperties {
                margin_top: Some(5.0),
                margin_bottom: Some(6.0),
                line_spacing: Some(LineSpacing::AtLeast(40.0)),
                ..BlockProperties::default()
            },
            CharacterProperties::default(),
        );
        let empty = insert_paragraph_style(
            &mut sheet,
            "EmptyExact",
            BlockProperties {
                margin_top: Some(7.0),
                margin_bottom: Some(8.0),
                line_spacing: Some(LineSpacing::Exact(9.0)),
                first_line_indent: Some(11.0),
                ..BlockProperties::default()
            },
            CharacterProperties {
                size: Some(20.0.into()),
                ..CharacterProperties::default()
            },
        );
        let blocks = [
            Block::new(1, 0..1, BlockKind::Paragraph, doubled, None),
            Block::new(2, 2..3, BlockKind::Paragraph, minimum, None),
            Block::new(3, 4..4, BlockKind::Paragraph, empty, None),
        ];
        let styles = resolve_fixture_styles(text, &blocks, &sheet);
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(200.0, 300.0);
        engine
            .relayout_styled_text(document.id(), document.revision(), text, styles, &mut view)
            .unwrap();

        let snapshot = view.snapshot().unwrap();
        let rows = &snapshot.rows;
        assert_eq!(rows.len(), 3);
        let natural_14 = 14.0 * 1.12;
        assert!((rows[0].y - 3.0).abs() < 0.001);
        assert!((rows[0].line_advance - natural_14 * 2.0).abs() < 0.001);
        assert!((rows[1].y - (3.0 + natural_14 * 2.0 + 5.0)).abs() < 0.001);
        assert_eq!(rows[1].line_advance, 40.0);
        assert!((rows[2].y - (rows[1].y + 40.0 + 7.0)).abs() < 0.001);
        assert_eq!(rows[2].line_advance, 9.0);
        assert!((rows[2].ascent - 20.0 * 0.78).abs() < 0.001);
        assert_eq!(rows[2].paragraph_content_x, 11.0);
        assert_eq!(rows[2].carets[0].x, 11.0);
        assert!(
            (snapshot.total_height - (rows[2].y + rows[2].natural_height() + 8.0)).abs() < 0.001
        );
        let second_line_y = f64::from(rows[1].y);
        let third_line_y = f64::from(rows[2].y);
        let total_height = f64::from(snapshot.total_height);
        let indexed_total = view.content_height();
        assert!(indexed_total.is_exact());
        assert_height_close(indexed_total.height(), total_height);
        let first_prefix = view.hard_line_prefix_height(1).unwrap();
        assert!(first_prefix.is_exact());
        assert_height_close(first_prefix.height(), second_line_y);
        let tail = view.hard_line_range_height(1..3).unwrap();
        assert!(tail.is_exact());
        assert_height_close(tail.height(), total_height - second_line_y);
        assert_eq!(
            view.hard_line_at_y(third_line_y)
                .unwrap()
                .unwrap()
                .hard_line(),
            2
        );
    }

    #[test]
    fn logical_start_and_end_alignment_follow_paragraph_direction() {
        let text = "ab\nab";
        let document = Document::new(text);
        let mut sheet = StyleSheet::default();
        let rtl_start = insert_paragraph_style(
            &mut sheet,
            "RtlStart",
            BlockProperties {
                alignment: Some(ParagraphAlignment::Start),
                base_direction: Some(WritingDirection::RightToLeft),
                ..BlockProperties::default()
            },
            CharacterProperties::default(),
        );
        let rtl_end = insert_paragraph_style(
            &mut sheet,
            "RtlEnd",
            BlockProperties {
                alignment: Some(ParagraphAlignment::End),
                base_direction: Some(WritingDirection::RightToLeft),
                ..BlockProperties::default()
            },
            CharacterProperties::default(),
        );
        let blocks = [
            Block::new(10, 0..2, BlockKind::Paragraph, rtl_start, None),
            Block::new(11, 3..5, BlockKind::Paragraph, rtl_end, None),
        ];
        let styles = resolve_fixture_styles(text, &blocks, &sheet);
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(100.0, 100.0);
        engine
            .relayout_styled_text(document.id(), document.revision(), text, styles, &mut view)
            .unwrap();
        let rows = &view.snapshot().unwrap().rows;
        assert!(rows.iter().flat_map(|row| &row.clusters).all(|cluster| {
            cluster.bidi_level == 2
        }), "natural Latin runs retain left-to-right order at embedding level 2 inside an RTL paragraph");
        assert!(rows[0].clusters[0].x > rows[1].clusters[0].x);
        assert_eq!(rows[1].clusters[0].x, 0.0);
    }

    #[test]
    fn paragraph_base_direction_participates_in_the_shaping_cache_key() {
        let text = "ab";
        let document = Document::new(text);
        let mut sheet = StyleSheet::default();
        let left_to_right = insert_paragraph_style(
            &mut sheet,
            "LeftToRight",
            BlockProperties {
                base_direction: Some(WritingDirection::LeftToRight),
                ..BlockProperties::default()
            },
            CharacterProperties::default(),
        );
        let right_to_left = insert_paragraph_style(
            &mut sheet,
            "RightToLeft",
            BlockProperties {
                base_direction: Some(WritingDirection::RightToLeft),
                ..BlockProperties::default()
            },
            CharacterProperties::default(),
        );
        let block = |style| Block::new(1, 0..2, BlockKind::Paragraph, style, None);
        let left_styles = resolve_fixture_styles(text, &[block(left_to_right)], &sheet);
        let right_styles = resolve_fixture_styles(text, &[block(right_to_left)], &sheet);
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(100.0, 100.0);

        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                text,
                left_styles,
                &mut view,
            )
            .unwrap();
        assert_eq!(engine.provider().request_calls(), 1);
        assert!(view.snapshot().unwrap().rows[0]
            .clusters
            .iter()
            .all(|cluster| cluster.bidi_level == 0));

        engine
            .relayout_styled_text(
                document.id(),
                document.revision(),
                text,
                right_styles,
                &mut view,
            )
            .unwrap();
        assert_eq!(engine.provider().request_calls(), 2);
        assert!(view.snapshot().unwrap().rows[0]
            .clusters
            .iter()
            .all(|cluster| cluster.bidi_level == 2));
    }

    #[test]
    fn wrapping_uses_word_boundaries_and_overflows_an_indivisible_word() {
        let (_document, _engine, view) = lay_out("one two", 55.0);
        let rows = &view.snapshot().unwrap().rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text_range, 0..4);

        let (document, _engine, view) = lay_out("indivisibleword next", 35.0);
        let rows = &view.snapshot().unwrap().rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text_range, 0.."indivisibleword ".len());
        assert_eq!(rows[1].text_range.end, document.text_len());
        assert!(rows[0].width > view.snapshot().unwrap().usable_width);
    }

    #[test]
    fn unicode_line_break_opportunities_follow_uax14() {
        let control = LayoutRunControl::synchronous(&NeverCancelled);

        let nbsp = unicode_line_break_opportunities("a\u{00a0}b c", 10, &control).unwrap();
        assert_eq!(nbsp, BTreeSet::from([15, 16]));

        let word_joiner = unicode_line_break_opportunities("a\u{2060}b c", 20, &control).unwrap();
        assert_eq!(word_joiner, BTreeSet::from([26, 27]));

        let zero_width_space =
            unicode_line_break_opportunities("ab\u{200b}cd", 30, &control).unwrap();
        assert_eq!(zero_width_space, BTreeSet::from([35, 37]));

        let cjk =
            unicode_line_break_opportunities("\u{4e2d}\u{6587}\u{6d4b}\u{8bd5}", 40, &control)
                .unwrap();
        assert_eq!(cjk, BTreeSet::from([43, 46, 49, 52]));

        let closing_punctuation =
            unicode_line_break_opportunities("\u{4e2d}\u{ff0c}\u{6587}", 50, &control).unwrap();
        assert_eq!(closing_punctuation, BTreeSet::from([56, 59]));

        let opening_punctuation =
            unicode_line_break_opportunities("\u{4e2d}\u{ff08}\u{6587}", 60, &control).unwrap();
        assert_eq!(opening_punctuation, BTreeSet::from([63, 69]));

        let ascii_punctuation =
            unicode_line_break_opportunities("word,word word-word", 70, &control).unwrap();
        assert!(!ascii_punctuation.contains(&75));
        assert!(ascii_punctuation.contains(&80));
        assert!(ascii_punctuation.contains(&85));
    }

    fn unicode_line_break_opportunities(
        line: &str,
        origin: usize,
        control: &LayoutRunControl<'_>,
    ) -> Result<BTreeSet<usize>, LayoutComputationError> {
        line_break_opportunities(line, origin, WrapBreakState::new(false), control)
    }

    #[test]
    fn long_unicode_line_break_scan_observes_cancellation_batches() {
        struct CancelAfterTwoChecks(std::cell::Cell<usize>);

        impl LayoutCancellationProbe for CancelAfterTwoChecks {
            fn is_cancelled(&self) -> bool {
                let checks = self.0.get();
                self.0.set(checks + 1);
                checks >= 2
            }
        }

        let cancellation = CancelAfterTwoChecks(std::cell::Cell::new(0));
        let control = LayoutRunControl::cancellable(&cancellation);
        let line = "\u{4e2d}".repeat(CANCELLATION_CLUSTER_BATCH * 4);

        assert_eq!(
            unicode_line_break_opportunities(&line, 0, &control),
            Err(LayoutComputationError::Cancelled)
        );
        assert_eq!(cancellation.0.get(), 3);
    }

    #[test]
    fn unicode_word_wrap_honors_glue_joiners_and_punctuation() {
        let (_document, _engine, nbsp_view) = lay_out("a\u{00a0}b c", 29.0);
        assert_eq!(nbsp_view.snapshot().unwrap().rows[0].text_range, 0..5);

        let (_document, _engine, word_joiner_view) = lay_out("a\u{2060}b c", 22.0);
        assert_eq!(
            word_joiner_view.snapshot().unwrap().rows[0].text_range,
            0..6
        );

        let (_document, _engine, zero_width_space_view) = lay_out("ab\u{200b}cd", 32.0);
        assert_eq!(
            zero_width_space_view.snapshot().unwrap().rows[0].text_range,
            0..5
        );

        let (_document, _engine, cjk_view) = lay_out("\u{4e2d}\u{6587}\u{6d4b}\u{8bd5}", 51.0);
        assert_eq!(cjk_view.snapshot().unwrap().rows[0].text_range, 0..6);

        let (_document, _engine, closing_view) = lay_out("\u{4e2d}\u{ff0c}\u{6587}", 40.0);
        assert_eq!(closing_view.snapshot().unwrap().rows[0].text_range, 0..6);

        let (_document, _engine, opening_view) = lay_out("\u{4e2d}\u{ff08}\u{6587}", 40.0);
        assert_eq!(opening_view.snapshot().unwrap().rows[0].text_range, 0..3);

        let (_document, _engine, comma_view) = lay_out("word,word", 75.0);
        assert_eq!(comma_view.snapshot().unwrap().rows[0].text_range, 0..9);
    }

    #[test]
    fn overflowing_word_never_splits_a_shaper_ligature() {
        let (_document, _engine, view) = lay_out("fix", 1.0);
        let first_row = &view.snapshot().unwrap().rows[0];

        assert_eq!(first_row.text_range, 0..3);
        assert_eq!(first_row.clusters.len(), 2);
    }

    #[test]
    fn unicode_rewrap_reuses_shaping_and_matches_fresh_layout() {
        let text = "prefix \u{4e2d}\u{ff08}\u{6587} ab\u{200b}cd a\u{00a0}b suffix";
        let (document, mut engine, mut view) = lay_out(text, 500.0);
        let shape_calls = engine.provider().request_calls();

        view.resize(75.0, 400.0);
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), shape_calls);
        let resized_ranges: Vec<_> = view
            .snapshot()
            .unwrap()
            .rows
            .iter()
            .map(|row| row.text_range.clone())
            .collect();

        let (_fresh_document, _fresh_engine, fresh_view) = lay_out(text, 75.0);
        let fresh_ranges: Vec<_> = fresh_view
            .snapshot()
            .unwrap()
            .rows
            .iter()
            .map(|row| row.text_range.clone())
            .collect();
        assert_eq!(resized_ranges, fresh_ranges);
    }

    #[test]
    fn resize_rewraps_without_reshaping() {
        let (document, mut engine, mut view) = lay_out("alpha beta gamma delta", 300.0);
        let calls = engine.provider().request_calls();
        let original_rows = view.snapshot().unwrap().rows.len();
        assert_eq!(original_rows, 1);
        assert!(view.content_height().is_exact());
        let hard_line_count = view.height_index_statistics().hard_line_count();

        view.resize(55.0, 200.0);
        assert_eq!(
            view.height_index_statistics().hard_line_count(),
            hard_line_count
        );
        assert!(!view.content_height().is_exact());
        engine.relayout(&document, &mut view).unwrap();
        assert!(view.snapshot().unwrap().rows.len() > original_rows);
        assert_eq!(engine.provider().request_calls(), calls);
        assert!(view.content_height().is_exact());
        let exact_height = view.content_height();

        view.resize(55.0, 800.0);
        assert_eq!(view.content_height(), exact_height);
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), calls);
    }

    #[test]
    fn height_only_resize_keeps_full_snapshot_measurements_during_regional_install() {
        let (document, mut engine, mut view) = lay_out("one\ntwo\nthree", 200.0);
        let measured_height = view.content_height();
        assert!(measured_height.is_exact());

        view.resize(200.0, 20.0);
        let region = lay_out_regional_line(&mut engine, &document, &view, 0);
        let prepared = view.prepare_layout_job_region(region).unwrap();
        assert_eq!(prepared.height_index.total_extent(), measured_height);
        assert!(prepared.height_index.prefix_height(3).unwrap().is_exact());
    }

    #[test]
    fn style_and_metrics_changes_invalidate_certainty_without_losing_line_count() {
        let (document, mut engine, mut view) = lay_out("one\ntwo\nthree", 200.0);
        assert!(view.content_height().is_exact());
        assert_eq!(view.height_index_statistics().hard_line_count(), 3);

        view.set_default_style(ResolvedTextStyle {
            size: 20.0,
            ..ResolvedTextStyle::default()
        })
        .unwrap();
        assert_eq!(view.height_index_statistics().hard_line_count(), 3);
        assert!(!view.content_height().is_exact());
        engine.relayout(&document, &mut view).unwrap();
        assert!(view.content_height().is_exact());

        view.invalidate_text_metrics();
        assert_eq!(view.height_index_statistics().hard_line_count(), 3);
        assert!(!view.content_height().is_exact());
        engine
            .provider_mut()
            .set_metrics_generation(MetricsGeneration(2));
        engine.relayout(&document, &mut view).unwrap();
        assert!(view.content_height().is_exact());
    }

    #[test]
    fn hard_line_count_changes_reconcile_by_splice_before_exact_publication() {
        let (mut document, mut engine, mut view) = lay_out("one\ntwo\nthree", 200.0);
        assert_eq!(view.height_index_statistics().hard_line_count(), 3);

        document.insert(4, "inserted\nlines\n").unwrap();
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(view.height_index_statistics().hard_line_count(), 5);
        assert!(view.content_height().is_exact());
        assert_height_close(
            view.content_height().height(),
            f64::from(view.snapshot().unwrap().total_height),
        );

        document.delete(3..19).unwrap();
        engine.relayout(&document, &mut view).unwrap();
        let expected_count = document
            .owned_text()
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
            + 1;
        assert_eq!(
            view.height_index_statistics().hard_line_count(),
            expected_count
        );
        assert!(view.content_height().is_exact());
    }

    #[test]
    fn unchanged_hard_line_reuses_shape_after_document_edit() {
        let (mut document, mut engine, mut view) = lay_out("alpha\nbeta", 400.0);
        assert_eq!(engine.provider().request_calls(), 2);
        document.insert(document.text_len(), "!").unwrap();
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), 3);
        assert_eq!(view.snapshot().unwrap().rows.len(), 2);
    }

    #[test]
    fn grapheme_clusters_never_split_during_narrow_wrap() {
        let family = "👩‍👩‍👧‍👦";
        let text = format!("a{family}b");
        let (_document, _engine, view) = lay_out(&text, 1.0);
        let snapshot = view.snapshot().unwrap();
        assert_eq!(snapshot.rows.len(), 3);
        assert_eq!(snapshot.rows[1].text_range, 1..1 + family.len());
        assert_eq!(snapshot.rows[1].clusters.len(), 1);
    }

    #[test]
    fn character_hit_testing_contains_both_halves_of_proportional_unicode_and_rtl_cells() {
        let (_document, engine, view) = lay_out("Wi e\u{301} 👩‍💻 אב\n\nlast", 500.0);
        let snapshot = view.snapshot().unwrap();
        let shapes = engine.provider().request_calls();
        for row in snapshot.rows.iter() {
            for cluster in &row.clusters {
                for fraction in [0.1, 0.9] {
                    let point = LayoutPoint {
                        x: cluster.x + cluster.advance * fraction,
                        y: row.y + 1.0,
                    };
                    let hit = snapshot.hit_test_character(point).unwrap();
                    assert_eq!(
                        hit.text_offset, cluster.text_range.start,
                        "{cluster:?}, fraction {fraction}"
                    );
                    assert_eq!(hit.affinity, BoundaryAffinity::Downstream);
                }
            }
        }
        let empty = &snapshot.rows[1];
        let point = LayoutPoint {
            x: 200.0,
            y: empty.y + 1.0,
        };
        assert_eq!(snapshot.hit_test_character(point), snapshot.hit_test(point));
        assert_eq!(
            engine.provider().request_calls(),
            shapes,
            "hit testing reuses the exact snapshot"
        );
        assert_eq!(
            snapshot.hit_test_character(LayoutPoint {
                x: f32::NAN,
                y: 1.0
            }),
            Err(LayoutError::InvalidGeometry)
        );
    }

    #[test]
    fn character_hit_testing_keeps_ligature_targets_on_their_containing_cluster() {
        let (_document, _engine, view) = lay_out("office", 500.0);
        let snapshot = view.snapshot().unwrap();
        let cluster = snapshot.rows[0]
            .clusters
            .iter()
            .find(|cluster| cluster.text_range == (1..4))
            .unwrap();
        let point = LayoutPoint {
            x: cluster.x + cluster.advance * 0.9,
            y: snapshot.rows[0].y + 1.0,
        };
        assert_eq!(snapshot.hit_test_character(point).unwrap().text_offset, 1);
        assert_eq!(
            snapshot.hit_test(point).unwrap().text_offset,
            4,
            "insertion still uses the closest boundary"
        );

        // A provider that exposes internal ligature stops makes those logical
        // graphemes individually targetable, without evenly splitting glyphs.
        let mut split = snapshot.clone();
        let row = &mut Arc::make_mut(&mut split.rows)[0];
        for (offset, fraction) in [(2, 0.25), (3, 0.6)] {
            row.carets.push(PositionedCaret {
                point: CaretStop {
                    text_offset: offset,
                    affinity: BoundaryAffinity::Downstream,
                },
                x: cluster.x + cluster.advance * fraction,
                row_index: 0,
            });
        }
        for (fraction, expected) in [(0.1, 1), (0.5, 2), (0.9, 3)] {
            assert_eq!(
                split
                    .hit_test_character(LayoutPoint {
                        x: cluster.x + cluster.advance * fraction,
                        ..point
                    })
                    .unwrap()
                    .text_offset,
                expected
            );
        }
    }

    #[test]
    fn caret_hit_testing_round_trips_and_ligature_has_fallback_geometry() {
        let (_document, _engine, view) = lay_out("office אב", 500.0);
        let snapshot = view.snapshot().unwrap();
        let start = snapshot
            .caret_point(0, BoundaryAffinity::Downstream)
            .unwrap();
        let geometry = snapshot.caret_geometry(start).unwrap();
        let hit = snapshot
            .hit_test(LayoutPoint {
                x: geometry.rect.x,
                y: geometry.rect.y + 1.0,
            })
            .unwrap();
        assert_eq!(hit.text_offset, 0);
        assert_eq!(
            snapshot.caret_geometry(hit).unwrap().rect.x,
            geometry.rect.x
        );

        let rtl_run_start = "office ".len();
        let rtl = snapshot
            .caret_point(rtl_run_start, BoundaryAffinity::Downstream)
            .unwrap();
        let rtl_geometry = snapshot.caret_geometry(rtl).unwrap();
        let rtl_hit = snapshot
            .hit_test(LayoutPoint {
                x: rtl_geometry.rect.x,
                y: rtl_geometry.rect.y + 1.0,
            })
            .unwrap();
        assert_eq!(rtl_hit, rtl);

        // Mock shaping presents "ffi" as one visual cluster. Offset two is a
        // valid logical grapheme boundary but not a visual caret stop.
        assert_eq!(
            snapshot.caret_point(2, BoundaryAffinity::Downstream),
            Err(LayoutError::NotACaretStop { text_offset: 2 })
        );
        let fallback = snapshot
            .logical_endpoint_geometry(2, BoundaryAffinity::Downstream)
            .unwrap();
        assert!(fallback.is_cluster_fallback);
        assert!(fallback.rect.width > 0.0);
    }

    #[test]
    fn provider_bidi_levels_produce_visual_order() {
        let (_document, _engine, view) = lay_out("aאבb", 500.0);
        let clusters = &view.snapshot().unwrap().rows[0].clusters;
        assert_eq!(clusters.len(), 4);
        assert_eq!(clusters[0].text_range, 0..1);
        assert_eq!(clusters[1].text_range, 3..5);
        assert_eq!(clusters[2].text_range, 1..3);
        assert_eq!(clusters[3].text_range, 5..6);
    }

    #[test]
    fn selection_geometry_preserves_bidi_gaps_in_visual_order() {
        let (document, _engine, view) = lay_out("aאבb", 500.0);
        let range = TextRange::new(
            document.text_point(0).unwrap(),
            document.text_point(3).unwrap(),
        )
        .unwrap();
        let rectangles = view
            .snapshot()
            .unwrap()
            .selection_rectangles(range, BoundaryAffinity::Downstream)
            .unwrap();

        assert_eq!(rectangles.len(), 2);
        assert_eq!(rectangles[0].row_index, 0);
        assert_eq!(rectangles[1].row_index, 0);
        assert!(rectangles[0].rect.x + rectangles[0].rect.width < rectangles[1].rect.x);
    }

    #[test]
    fn selection_geometry_spans_wrapped_rows_and_respects_mixed_metrics() {
        let (document, _engine, view) = lay_out("ab cd ef gh", 20.0);
        assert!(view.snapshot().unwrap().rows.len() > 1);
        let range = TextRange::new(
            document.text_point(1).unwrap(),
            document.text_point(7).unwrap(),
        )
        .unwrap();
        let rectangles = view
            .snapshot()
            .unwrap()
            .selection_rectangles(range, BoundaryAffinity::Downstream)
            .unwrap();
        assert!(rectangles.len() > 1);
        assert!(rectangles.windows(2).all(|pair| {
            pair[0].row_index < pair[1].row_index
                || (pair[0].row_index == pair[1].row_index && pair[0].rect.x <= pair[1].rect.x)
        }));
        assert!(rectangles
            .iter()
            .all(|rectangle| rectangle.rect.width > 0.0));

        let document = Document::new("iiWW");
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(500.0, 200.0);
        view.set_style_runs(vec![ShapeStyleRun {
            text_range: 2..4,
            style: ResolvedTextStyle {
                size: 28.0,
                ..ResolvedTextStyle::default()
            },
        }])
        .unwrap();
        engine.relayout(&document, &mut view).unwrap();
        let range = TextRange::new(
            document.text_point(0).unwrap(),
            document.text_point(document.text_len()).unwrap(),
        )
        .unwrap();
        let rectangles = view
            .snapshot()
            .unwrap()
            .selection_rectangles(range, BoundaryAffinity::Downstream)
            .unwrap();
        assert_eq!(rectangles.len(), 2);
        assert!(rectangles[0].rect.height < rectangles[1].rect.height);
        assert!(rectangles[0].rect.y > rectangles[1].rect.y);
    }

    #[test]
    fn empty_selection_uses_caret_or_indivisible_cluster_geometry() {
        let (document, _engine, view) = lay_out("office", 500.0);
        let snapshot = view.snapshot().unwrap();

        let ordinary = document.text_point(0).unwrap();
        let ordinary = TextRange::new(ordinary, ordinary).unwrap();
        let caret = snapshot
            .selection_rectangles(ordinary, BoundaryAffinity::Downstream)
            .unwrap();
        assert_eq!(caret.len(), 1);
        assert_eq!(caret[0].rect.width, 0.0);

        let inside_ligature = document.text_point(2).unwrap();
        let inside_ligature = TextRange::new(inside_ligature, inside_ligature).unwrap();
        let fallback = snapshot
            .selection_rectangles(inside_ligature, BoundaryAffinity::Downstream)
            .unwrap();
        assert_eq!(fallback.len(), 1);
        assert!(fallback[0].rect.width > 0.0);
    }

    #[test]
    fn selected_hard_line_boundary_has_explicit_geometry() {
        let (document, _engine, view) = lay_out("a\nb", 500.0);
        let hard_break = TextRange::new(
            document.text_point(1).unwrap(),
            document.text_point(2).unwrap(),
        )
        .unwrap();
        let rectangles = view
            .snapshot()
            .unwrap()
            .selection_rectangles(hard_break, BoundaryAffinity::Downstream)
            .unwrap();

        assert_eq!(rectangles.len(), 1);
        assert_eq!(rectangles[0].row_index, 0);
        assert_eq!(rectangles[0].rect.width, 0.0);
        assert!(rectangles[0].rect.height > 0.0);
    }

    #[test]
    fn selection_geometry_strictly_checks_document_revision_and_graphemes() {
        let (mut document, _engine, view) = lay_out("a\u{301}b", 500.0);
        let snapshot = view.snapshot().unwrap().clone();
        let other = Document::new("a\u{301}b");
        let other_range = TextRange::new(
            other.text_point(0).unwrap(),
            other.text_point(other.text_len()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            snapshot.selection_rectangles(other_range, BoundaryAffinity::Downstream),
            Err(LayoutError::WrongDocument)
        );

        let boundary = document.text_point("a\u{301}".len()).unwrap();
        let range = TextRange::new(boundary, boundary).unwrap();
        document.insert(document.text_len(), "c").unwrap();
        let stale_range = TextRange::new(
            document.text_point(0).unwrap(),
            document.text_point(document.text_len()).unwrap(),
        )
        .unwrap();
        assert_eq!(
            snapshot.selection_rectangles(stale_range, BoundaryAffinity::Downstream),
            Err(LayoutError::WrongDocumentRevision)
        );

        let mut missing_boundary = snapshot.clone();
        missing_boundary
            .grapheme_boundaries
            .retain(|offset| *offset != boundary.offset());
        assert_eq!(
            missing_boundary.selection_rectangles(range, BoundaryAffinity::Downstream),
            Err(LayoutError::InvalidGraphemeBoundary {
                text_offset: boundary.offset(),
            })
        );
        assert!(document.text_point(1).is_err());
    }

    #[test]
    fn empty_and_trailing_hard_lines_have_real_geometry() {
        let (_document, _engine, view) = lay_out("\n\n", 100.0);
        let snapshot = view.snapshot().unwrap();
        assert_eq!(snapshot.rows.len(), 3);
        assert_eq!(snapshot.rows[0].text_range, 0..0);
        assert_eq!(snapshot.rows[1].text_range, 1..1);
        assert_eq!(snapshot.rows[2].text_range, 2..2);
        assert!(snapshot.rows.iter().all(|row| row.height() > 0.0));
        assert!(snapshot.rows.iter().all(|row| row.carets.len() == 2));
        assert!(snapshot.total_height > 0.0);
        for row in snapshot.rows.iter() {
            let caret = snapshot.stamp(row.carets[0].point);
            let geometry = snapshot.caret_geometry(caret).unwrap();
            let hit = snapshot
                .hit_test(LayoutPoint {
                    x: geometry.rect.x,
                    y: geometry.rect.y + geometry.rect.height * 0.5,
                })
                .unwrap();
            assert_eq!(hit.text_offset, caret.text_offset);
            assert_eq!(
                snapshot.caret_geometry(hit).unwrap().rect.x,
                geometry.rect.x
            );
        }
    }

    #[test]
    fn extremely_long_line_is_shaped_in_bounded_fragments() {
        let document = Document::new("x".repeat(10_000));
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(100.0, 200.0);
        view.set_wrap(false);
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().batch_calls(), 1);
        assert_eq!(engine.provider().request_calls(), 3);
        assert_eq!(view.snapshot().unwrap().rows.len(), 1);
        assert_eq!(view.snapshot().unwrap().rows[0].clusters.len(), 10_000);

        view.resize(50.0, 200.0);
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), 3);
    }

    #[test]
    fn ligature_crossing_a_nominal_fragment_boundary_matches_regional_and_cache_hits() {
        struct Cancelled;

        impl LayoutCancellationProbe for Cancelled {
            fn is_cancelled(&self) -> bool {
                true
            }
        }

        let mut text = "x".repeat(MAX_SHAPE_FRAGMENT_BYTES - 1);
        text.push_str("fitail");
        let document = Document::new(text);
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(100_000.0, 200.0);
        view.set_wrap(false);
        engine.relayout(&document, &mut view).unwrap();

        assert_eq!(engine.provider().request_calls(), 2);
        let full_row = view.snapshot().unwrap().rows[0].clone();
        let ligature_range = MAX_SHAPE_FRAGMENT_BYTES - 1..MAX_SHAPE_FRAGMENT_BYTES + 1;
        assert_eq!(
            full_row
                .clusters
                .iter()
                .filter(|cluster| cluster.text_range == ligature_range)
                .count(),
            1,
            "one whole ligature, owned by the preceding fragment, crosses the nominal boundary"
        );

        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), 2);
        assert_eq!(view.snapshot().unwrap().rows[0].clusters, full_row.clusters);

        let styles = DocumentLayoutStyles::resolve(document.projection()).unwrap();
        let hard_line_range = 0..document.text_len();
        let mut regional_engine =
            LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let regional = regional_engine
            .layout_hard_line_region_cancellable(
                document.id(),
                document.revision(),
                &document.owned_text(),
                0,
                std::slice::from_ref(&hard_line_range),
                0,
                1,
                document.text_len(),
                None,
                &styles,
                &view.capture_for_layout_job(),
                &NeverCancelled,
            )
            .unwrap();
        assert_eq!(regional_engine.provider().request_calls(), 2);
        let regional_row = &regional.lines()[0].rows()[0];
        assert_eq!(regional_row.text_range, full_row.text_range);
        assert_eq!(regional_row.width, full_row.width);
        assert_eq!(regional_row.clusters, full_row.clusters);

        let cached_regional = regional_engine
            .layout_hard_line_region_cancellable(
                document.id(),
                document.revision(),
                &document.owned_text(),
                0,
                std::slice::from_ref(&hard_line_range),
                0,
                1,
                document.text_len(),
                None,
                &styles,
                &view.capture_for_layout_job(),
                &NeverCancelled,
            )
            .unwrap();
        assert_eq!(regional_engine.provider().request_calls(), 2);
        let cached_regional_row = &cached_regional.lines()[0].rows()[0];
        assert_eq!(cached_regional_row.text_range, regional_row.text_range);
        assert_eq!(cached_regional_row.width, regional_row.width);
        assert_eq!(cached_regional_row.clusters, regional_row.clusters);

        assert_eq!(
            regional_engine.layout_hard_line_region_cancellable(
                document.id(),
                document.revision(),
                &document.owned_text(),
                0,
                std::slice::from_ref(&hard_line_range),
                0,
                1,
                document.text_len(),
                None,
                &styles,
                &view.capture_for_layout_job(),
                &Cancelled,
            ),
            Err(LayoutComputationError::Cancelled)
        );
        assert_eq!(regional_engine.provider().request_calls(), 2);
    }

    #[test]
    fn shaping_context_bounds_never_cut_an_extended_grapheme() {
        let long_grapheme = format!("a{}", "\u{301}".repeat(SHAPING_CONTEXT_BYTES));
        assert!(long_grapheme.len() > SHAPING_CONTEXT_BYTES);
        let text = format!("{long_grapheme}x{long_grapheme}");
        let middle = long_grapheme.len();
        let line = 0..text.len();

        let before = context_before_range(&text, middle, &line);
        let after = context_after_range(&text, middle + 1, &line);
        assert_eq!(&text[before.clone()], long_grapheme);
        assert_eq!(&text[after.clone()], long_grapheme);

        let boundaries: BTreeSet<_> = text
            .grapheme_indices(true)
            .map(|(offset, _)| offset)
            .chain(std::iter::once(text.len()))
            .collect();
        assert!(boundaries.contains(&before.start));
        assert!(boundaries.contains(&before.end));
        assert!(boundaries.contains(&after.start));
        assert!(boundaries.contains(&after.end));

        let ascii = "x".repeat(SHAPING_CONTEXT_BYTES * 3);
        let ascii_line = 0..ascii.len();
        assert_eq!(
            context_before_range(&ascii, SHAPING_CONTEXT_BYTES * 2, &ascii_line).len(),
            SHAPING_CONTEXT_BYTES
        );
        assert_eq!(
            context_after_range(&ascii, SHAPING_CONTEXT_BYTES, &ascii_line).len(),
            SHAPING_CONTEXT_BYTES
        );

        let mut boundary_text = "x".repeat(MAX_SHAPE_FRAGMENT_BYTES - 1);
        boundary_text.push_str("a\u{301}tail");
        let never_cancelled = NeverCancelled;
        let control = LayoutRunControl::cancellable(&never_cancelled);
        let fragments =
            fragment_range_at_graphemes(&boundary_text, 0..boundary_text.len(), &control).unwrap();
        assert_eq!(fragments[0], 0..MAX_SHAPE_FRAGMENT_BYTES - 1);
        assert_eq!(fragments[1].start, MAX_SHAPE_FRAGMENT_BYTES - 1);
        assert_eq!(
            &boundary_text[fragments[1].start..fragments[1].start + 3],
            "a\u{301}"
        );

        let document = Document::new(boundary_text);
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(100_000.0, 100.0);
        view.set_wrap(false);
        engine.relayout(&document, &mut view).unwrap();
        assert!(view.snapshot().unwrap().rows[0]
            .clusters
            .iter()
            .any(|cluster| {
                cluster.text_range == (MAX_SHAPE_FRAGMENT_BYTES - 1..MAX_SHAPE_FRAGMENT_BYTES + 2)
            }));
    }

    #[test]
    fn grapheme_fragmentation_observes_cancellation_at_a_fixed_byte_cadence() {
        struct CancelAfterCheckpoints {
            checks: Cell<usize>,
            cancel_at: usize,
        }

        impl LayoutCancellationProbe for CancelAfterCheckpoints {
            fn is_cancelled(&self) -> bool {
                let next = self.checks.get() + 1;
                self.checks.set(next);
                next >= self.cancel_at
            }
        }

        let text = "x".repeat(MAX_SHAPE_FRAGMENT_BYTES * 100);
        let cancellation = CancelAfterCheckpoints {
            checks: Cell::new(0),
            cancel_at: 4,
        };
        let control = LayoutRunControl::cancellable(&cancellation);

        assert_eq!(
            fragment_range_at_graphemes(&text, 0..text.len(), &control),
            Err(LayoutComputationError::Cancelled)
        );
        assert_eq!(cancellation.checks.get(), 4);
    }

    #[test]
    fn text_prepasses_observe_cancellation_at_bounded_scan_and_cluster_cadences() {
        struct CancelAfterCheckpoints {
            checks: Cell<usize>,
            cancel_at: usize,
        }

        impl LayoutCancellationProbe for CancelAfterCheckpoints {
            fn is_cancelled(&self) -> bool {
                let next = self.checks.get() + 1;
                self.checks.set(next);
                next >= self.cancel_at
            }
        }

        let text = "x".repeat(CANCELLATION_TEXT_SCAN_BYTES * 4);
        let line_cancellation = CancelAfterCheckpoints {
            checks: Cell::new(0),
            cancel_at: 2,
        };
        let line_control = LayoutRunControl::cancellable(&line_cancellation);
        assert_eq!(
            hard_line_ranges_cancellable(&text, 0, &line_control),
            Err(LayoutComputationError::Cancelled)
        );
        assert_eq!(line_cancellation.checks.get(), 2);

        let boundary_cancellation = CancelAfterCheckpoints {
            checks: Cell::new(0),
            cancel_at: 2,
        };
        let boundary_control = LayoutRunControl::cancellable(&boundary_cancellation);
        assert_eq!(
            logical_grapheme_boundaries(&text, 0, &boundary_control),
            Err(LayoutComputationError::Cancelled)
        );
        assert_eq!(boundary_cancellation.checks.get(), 2);
    }

    #[test]
    fn implicit_kerning_keeps_large_document_metrics_and_cache_identity() {
        let document = Document::new("AV tail\n".repeat(2_000));
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(400.0, 100.0);
        view.set_default_style(ResolvedTextStyle::default())
            .unwrap();
        view.set_style_runs(vec![ShapeStyleRun {
            text_range: 1..2,
            style: ResolvedTextStyle::default(),
        }])
        .unwrap();
        let initial = lay_out_regional_line(&mut engine, &document, &view, 0);
        let advance = initial.lines[0].rows[0].clusters[0].advance;
        assert_eq!(engine.provider().request_calls(), 1);
        for value in [0, 1, 9] {
            let style = ResolvedTextStyle {
                features: vec![OpenTypeFeature {
                    tag: *b"kern",
                    value,
                }],
                ..ResolvedTextStyle::default()
            };
            view.set_default_style(style.clone()).unwrap();
            view.set_style_runs(vec![ShapeStyleRun {
                text_range: 1..2,
                style,
            }])
            .unwrap();
            let snapshot = lay_out_regional_line(&mut engine, &document, &view, 0);
            assert_eq!(
                snapshot.lines[0].rows[0].clusters,
                initial.lines[0].rows[0].clusters
            );
            assert_eq!(engine.provider().request_calls(), 1);
        }
        view.set_style_runs(Vec::new()).unwrap();
        view.set_default_style(ResolvedTextStyle {
            letter_spacing: 2.0,
            ..ResolvedTextStyle::default()
        })
        .unwrap();
        let tracked = lay_out_regional_line(&mut engine, &document, &view, 0);
        assert_eq!(tracked.lines[0].rows[0].clusters[0].advance, advance + 2.0);
        assert_eq!(engine.provider().request_calls(), 2);
        engine
            .provider_mut()
            .set_metrics_generation(MetricsGeneration(2));
        lay_out_regional_line(&mut engine, &document, &view, 0);
        assert_eq!(engine.provider().request_calls(), 3);
    }

    #[test]
    fn variable_axis_changes_reshape_only_the_affected_large_document_line() {
        let document = Document::new("unchanged text\n".repeat(2000));
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(600.0, 180.0);
        view.set_wrap(false);
        engine.relayout(&document, &mut view).unwrap();
        let prior = engine.provider().request_calls();
        view.set_style_runs(vec![ShapeStyleRun {
            text_range: 0..14,
            style: ResolvedTextStyle {
                font_axes: std::collections::BTreeMap::from([("wdth".into(), 75.0)]),
                ..Default::default()
            },
        }])
        .unwrap();
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), prior + 1);
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), prior + 1);
    }

    #[test]
    fn context_style_changes_invalidate_both_sides_of_a_fragment_boundary() {
        let mut text = "x".repeat(MAX_SHAPE_FRAGMENT_BYTES - 1);
        text.push_str("AVtail");
        let document = Document::new(text);
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(100_000.0, 200.0);
        view.set_wrap(false);
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), 2);
        let a_range = MAX_SHAPE_FRAGMENT_BYTES - 1..MAX_SHAPE_FRAGMENT_BYTES;
        let kerned = view.snapshot().unwrap().rows[0]
            .clusters
            .iter()
            .find(|cluster| cluster.text_range == a_range)
            .unwrap()
            .advance;

        let different_weight = ResolvedTextStyle {
            weight: 500.0,
            ..ResolvedTextStyle::default()
        };
        view.set_style_runs(vec![ShapeStyleRun {
            text_range: MAX_SHAPE_FRAGMENT_BYTES..MAX_SHAPE_FRAGMENT_BYTES + 1,
            style: different_weight.clone(),
        }])
        .unwrap();
        engine.relayout(&document, &mut view).unwrap();

        // The second fragment's interior style changed, and the first
        // fragment's context dependency changed. Reusing either entry would
        // retain stale kerning at the boundary.
        assert_eq!(engine.provider().request_calls(), 4);
        let unkerned = view.snapshot().unwrap().rows[0]
            .clusters
            .iter()
            .find(|cluster| cluster.text_range == a_range)
            .unwrap()
            .advance;
        assert!(unkerned > kerned);

        view.set_style_runs(vec![
            ShapeStyleRun {
                text_range: a_range,
                style: ResolvedTextStyle {
                    weight: 600.0,
                    ..ResolvedTextStyle::default()
                },
            },
            ShapeStyleRun {
                text_range: MAX_SHAPE_FRAGMENT_BYTES..MAX_SHAPE_FRAGMENT_BYTES + 1,
                style: different_weight,
            },
        ])
        .unwrap();
        engine.relayout(&document, &mut view).unwrap();

        // Changing only the preceding context of the second fragment must
        // invalidate that fragment as well as the first fragment's interior.
        assert_eq!(engine.provider().request_calls(), 6);
    }

    #[test]
    fn stale_metrics_result_is_rejected_without_replacing_snapshot() {
        let (document, mut engine, mut view) = lay_out("text", 100.0);
        let installed = view.snapshot().unwrap().revision;
        let installed_height = view.content_height();
        engine
            .provider_mut()
            .set_metrics_generation(MetricsGeneration(2));
        engine
            .provider_mut()
            .set_response_generation_override(Some(MetricsGeneration(1)));
        engine.layout(&document, &mut view);
        assert_eq!(
            view.last_error(),
            Some(&LayoutError::StaleMeasurementResponse)
        );
        assert_eq!(view.snapshot().unwrap().revision, installed);
        assert_eq!(view.content_height(), installed_height);
    }

    #[test]
    fn caret_points_reject_other_documents_and_stale_layouts() {
        let (document, mut engine, mut view) = lay_out("first", 100.0);
        let first_snapshot = view.snapshot().unwrap().clone();
        let old_point = first_snapshot
            .caret_point(0, BoundaryAffinity::Downstream)
            .unwrap();

        view.resize(90.0, 200.0);
        engine.relayout(&document, &mut view).unwrap();
        assert!(matches!(
            view.snapshot().unwrap().caret_geometry(old_point),
            Err(LayoutError::StaleLayout { .. })
        ));

        let other = Document::new("other");
        let mut other_engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut other_view = ViewLayout::new(100.0, 100.0);
        other_engine.relayout(&other, &mut other_view).unwrap();
        assert_eq!(
            other_view.snapshot().unwrap().caret_geometry(old_point),
            Err(LayoutError::WrongDocument)
        );
    }

    #[test]
    fn shaped_payload_budgets_bound_repeated_large_document_regions() {
        let mut engine = LayoutEngine::new(crate::layout::MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(600.0, 100.0);
        let budget = 2 * 1024 * 1024;
        engine.set_shape_cache_byte_budgets(budget, 1024);
        // Visit one MiB of distinct text through 256 small windows. This
        // exercises the real shaper's per-grapheme arrays, unlike a provider
        // that summarizes an entire fragment as one cluster.
        for region in 0..256 {
            let mut text = format!("region {region:04} ");
            text.push_str(&"AV fi word ".repeat(410));
            engine.relayout(&Document::new(text), &mut view).unwrap();
            let statistics = engine.shaping_cache_statistics();
            assert!(statistics.estimated_bytes <= budget);
            assert!(statistics.fragment_count > 0);
            assert!(view.last_error().is_none());
        }
        assert!(engine.shaping_cache_statistics().eviction_count > 0);
        let rows = view.snapshot().unwrap().rows.clone();
        engine.set_shape_cache_byte_budgets(0, 0);
        assert_eq!(engine.shaping_cache_statistics().estimated_bytes, 0);
        assert_eq!(engine.shaping_cache_statistics().fragment_count, 0);
        assert_eq!(
            view.snapshot().unwrap().rows,
            rows,
            "eviction changed the installed geometry"
        );
    }

    #[test]
    fn command_snapshot_clones_and_revision_changes_share_large_geometry() {
        let (_, _, view) = lay_out(&"office and proportional text ".repeat(10_000), 600.0);
        let original = view.snapshot().unwrap();
        let mut copy = original.clone();
        assert!(Arc::ptr_eq(&copy.rows, &original.rows));
        let old_revision = original.revision;
        let revision = LayoutRevision::allocate().unwrap();
        copy.rebind_revision(revision);
        // Caret stops carry no identity; each snapshot stamps its own.
        assert!(Arc::ptr_eq(&copy.rows, &original.rows));
        let stop = original.rows[0].carets[0].point;
        assert_eq!(original.stamp(stop).layout_revision, old_revision);
        assert_eq!(copy.stamp(stop).layout_revision, revision);
        assert!(copy.caret_geometry(copy.stamp(stop)).is_ok());
        assert!(copy.caret_geometry(original.stamp(stop)).is_err());
    }

    #[test]
    fn metrics_generation_invalidates_width_independent_shape_cache() {
        let (document, mut engine, mut view) = lay_out("abc", 100.0);
        assert_eq!(engine.provider().request_calls(), 1);
        engine
            .provider_mut()
            .set_metrics_generation(MetricsGeneration(2));
        engine.relayout(&document, &mut view).unwrap();
        assert_eq!(engine.provider().request_calls(), 2);
        assert_eq!(
            view.snapshot().unwrap().metrics_generation,
            MetricsGeneration(2)
        );
        assert!(view.snapshot().unwrap().rows[0]
            .clusters
            .iter()
            .all(|cluster| {
                cluster
                    .render_run
                    .as_ref()
                    .is_some_and(|run| run.metrics_generation == MetricsGeneration(2))
            }));
    }

    #[test]
    fn measurement_environment_invalidates_width_independent_shape_cache() {
        let (document, mut engine, mut view) = lay_out("abc", 100.0);
        assert_eq!(engine.provider().request_calls(), 1);
        engine
            .provider_mut()
            .set_measurement_environment_id(MeasurementEnvironmentId(2));

        engine.relayout(&document, &mut view).unwrap();

        assert_eq!(engine.provider().request_calls(), 2);
        assert_eq!(
            view.snapshot().unwrap().measurement_environment_id,
            MeasurementEnvironmentId(2)
        );
        assert_eq!(
            view.snapshot().unwrap().metrics_generation,
            MetricsGeneration(1)
        );
    }

    #[test]
    fn render_owner_policy_invalidates_shape_cache_without_a_metrics_change() {
        let (document, mut engine, mut view) = lay_out("abc", 100.0);
        assert_eq!(engine.provider().request_calls(), 1);
        let policy = RenderRunPolicy {
            owner: RenderRunOwner(77),
            threading: RenderRunThreading::DedicatedSerialExecutor,
        };
        engine.provider_mut().set_render_run_policy(policy);

        engine.relayout(&document, &mut view).unwrap();

        assert_eq!(engine.provider().request_calls(), 2);
        assert!(view.snapshot().unwrap().rows[0]
            .clusters
            .iter()
            .all(|cluster| cluster.render_run.as_ref().is_some_and(|handle| {
                handle.owner == policy.owner && handle.threading == policy.threading
            })));
    }

    #[test]
    fn malformed_bounds_caret_and_render_lifetimes_are_rejected() {
        let text = "ab";
        let style = ResolvedTextStyle::default();
        let request = ShapeRequest {
            document_id: DocumentId(9),
            document_revision: Revision(4),
            measurement_environment_id: MeasurementEnvironmentId::default(),
            text_range: 10..12,
            text,
            context_before: "",
            context_after: "",
            style_runs: &[],
            inline_images: &[],
            default_style: &style,
            paragraph_base_direction: TextDirection::Auto,
            scale: 1.0,
            metrics_generation: MetricsGeneration(3),
            purpose: ShapePurpose::MetricsAndRenderData,
            render_run_policy: Some(RenderRunPolicy {
                owner: RenderRunOwner(0x4d4f_434b),
                threading: RenderRunThreading::AnyThread,
            }),
        };
        let mut provider = crate::layout::MockTextMeasurementProvider::new();
        provider.set_metrics_generation(MetricsGeneration(3));
        let valid = provider
            .shape_batch(std::slice::from_ref(&request))
            .unwrap()
            .remove(0);
        validate_response(&valid, &request, text).unwrap();

        let mut wrong_environment = valid.clone();
        wrong_environment.measurement_environment_id = MeasurementEnvironmentId(44);
        assert_eq!(
            validate_response(&wrong_environment, &request, text),
            Err(LayoutError::StaleMeasurementResponse)
        );

        let mut escaped_response = valid.clone();
        escaped_response.text_range = 9..12;
        assert_eq!(
            validate_response(&escaped_response, &request, text),
            Err(LayoutError::StaleMeasurementResponse)
        );

        let mut escaped_cluster = valid.clone();
        escaped_cluster.clusters[0].text_range.start = 9;
        assert!(matches!(
            validate_response(&escaped_cluster, &request, text),
            Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
        ));

        let mut inconsistent_visual_order = valid.clone();
        inconsistent_visual_order.visual_order.swap(0, 1);
        assert!(matches!(
            validate_response(&inconsistent_visual_order, &request, text),
            Err(LayoutError::MalformedMeasurement(
                "visual order conflicts with bidi levels"
            ))
        ));

        let mut invalid_bidi_level = valid.clone();
        invalid_bidi_level.clusters[0].bidi_level = 126;
        assert!(matches!(
            validate_response(&invalid_bidi_level, &request, text),
            Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
        ));

        let mut invalid_bounds = valid.clone();
        invalid_bounds.clusters[0].ink_bounds.width = f32::NAN;
        assert!(matches!(
            validate_response(&invalid_bounds, &request, text),
            Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
        ));

        let mut duplicate_caret = valid.clone();
        let duplicate = duplicate_caret.clusters[0].caret_stops[0].clone();
        duplicate_caret.clusters[0].caret_stops.push(duplicate);
        assert!(matches!(
            validate_response(&duplicate_caret, &request, text),
            Err(LayoutError::MalformedMeasurement("invalid caret stop"))
        ));

        let mut missing_render_data = valid.clone();
        missing_render_data.clusters[0].render_run = None;
        assert!(matches!(
            validate_response(&missing_render_data, &request, text),
            Err(LayoutError::MalformedMeasurement(
                "render response omitted render data"
            ))
        ));

        let mut wrong_owner = valid.clone();
        wrong_owner.clusters[0].render_run.as_mut().unwrap().owner = RenderRunOwner(99);
        assert!(matches!(
            validate_response(&wrong_owner, &request, text),
            Err(LayoutError::MalformedMeasurement(
                "render handle violates requested owner policy"
            ))
        ));

        let mut missing_policy_request = request.clone();
        missing_policy_request.render_run_policy = None;
        assert!(matches!(
            validate_response(&valid, &missing_policy_request, text),
            Err(LayoutError::MalformedMeasurement(
                "render request omitted render-run policy"
            ))
        ));

        let mut stale_render_data = valid;
        stale_render_data.clusters[0]
            .render_run
            .as_mut()
            .unwrap()
            .metrics_generation = MetricsGeneration(2);
        assert_eq!(
            validate_response(&stale_render_data, &request, text),
            Err(LayoutError::StaleMeasurementResponse)
        );
    }

    #[test]
    fn crossing_cluster_validation_enforces_ownership_context_and_partition_bounds() {
        let style = ResolvedTextStyle::default();
        let request = ShapeRequest {
            document_id: DocumentId(9),
            document_revision: Revision(4),
            measurement_environment_id: MeasurementEnvironmentId::default(),
            text_range: 10..11,
            text: "f",
            context_before: "",
            context_after: "i",
            style_runs: &[],
            inline_images: &[],
            default_style: &style,
            paragraph_base_direction: TextDirection::Auto,
            scale: 1.0,
            metrics_generation: MetricsGeneration(1),
            purpose: ShapePurpose::MetricsAndRenderData,
            render_run_policy: Some(RenderRunPolicy {
                owner: RenderRunOwner(0x4d4f_434b),
                threading: RenderRunThreading::AnyThread,
            }),
        };
        let mut provider = crate::layout::MockTextMeasurementProvider::new();
        provider.set_default_font_is_monospaced(true);
        let valid = provider
            .shape_batch(std::slice::from_ref(&request))
            .unwrap()
            .remove(0);
        assert_eq!(valid.clusters.len(), 1);
        assert_eq!(valid.clusters[0].text_range, 10..12);
        validate_response(&valid, &request, request.text).unwrap();

        let cached = RelativeFragment::from_absolute(&valid, request.text_range.start);
        let rebased = cached.to_absolute(
            DocumentId(10),
            Revision(5),
            MeasurementEnvironmentId(6),
            MetricsGeneration(1),
            30,
        );
        assert!(rebased.default_font_is_monospaced);
        assert_eq!(rebased.text_range, 30..31);
        assert_eq!(rebased.clusters[0].text_range, 30..32);

        // ABI-v1 providers shaped only the nominal text. Their exact-interior
        // fragments remain accepted and form a contiguous (if less capable)
        // partition when used through the compatibility path.
        let legacy_head_request = ShapeRequest {
            context_after: "",
            ..request.clone()
        };
        let legacy_head = provider
            .shape_batch(&[legacy_head_request])
            .unwrap()
            .remove(0);
        validate_response(&legacy_head, &request, request.text).unwrap();

        let legacy_tail_shape_request = ShapeRequest {
            text_range: 11..12,
            text: "i",
            context_after: "",
            ..request.clone()
        };
        let legacy_tail = provider
            .shape_batch(std::slice::from_ref(&legacy_tail_shape_request))
            .unwrap()
            .remove(0);
        let legacy_tail_contract_request = ShapeRequest {
            context_before: "f",
            ..legacy_tail_shape_request
        };
        validate_response(
            &legacy_tail,
            &legacy_tail_contract_request,
            legacy_tail_contract_request.text,
        )
        .unwrap();
        flatten_line_fragments_for_slice(
            &(10..12),
            &[legacy_head, legacy_tail],
            false,
            &LayoutRunControl::synchronous(&NeverCancelled),
        )
        .unwrap();

        let mut starts_in_prior_context = valid.clone();
        starts_in_prior_context.clusters[0].text_range.start = 9;
        assert!(matches!(
            validate_response(&starts_in_prior_context, &request, request.text),
            Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
        ));

        let mut exceeds_context = valid.clone();
        exceeds_context.clusters[0].text_range.end = 13;
        assert!(matches!(
            validate_response(&exceeds_context, &request, request.text),
            Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
        ));

        let underflowing_context = ShapeRequest {
            text_range: 0..1,
            text: "f",
            context_before: "x",
            ..request.clone()
        };
        assert!(matches!(
            validate_response(&valid, &underflowing_context, underflowing_context.text),
            Err(LayoutError::MalformedMeasurement(
                "shaping context coordinates underflow"
            ))
        ));

        let overflowing_context = ShapeRequest {
            text_range: usize::MAX - 1..usize::MAX,
            text: "f",
            context_before: "",
            context_after: "i",
            ..request.clone()
        };
        assert!(matches!(
            validate_response(&valid, &overflowing_context, overflowing_context.text),
            Err(LayoutError::MalformedMeasurement(
                "shaping context coordinates overflow"
            ))
        ));

        let next_request = ShapeRequest {
            text_range: 11..12,
            text: "i",
            context_after: "",
            ..request.clone()
        };
        let duplicate_next = provider.shape_batch(&[next_request]).unwrap().remove(0);
        assert!(matches!(
            flatten_line_fragments_for_slice(
                &(10..12),
                &[valid.clone(), duplicate_next],
                false,
                &LayoutRunControl::synchronous(&NeverCancelled),
            ),
            Err(LayoutComputationError::Layout(
                LayoutError::MalformedMeasurement("line fragments do not cover line")
            ))
        ));

        let request = ShapeRequest {
            text_range: 10..13,
            text: "abc",
            context_after: "",
            ..request
        };
        let valid = provider
            .shape_batch(std::slice::from_ref(&request))
            .unwrap()
            .remove(0);
        let mut gap = valid.clone();
        gap.clusters.remove(1);
        gap.visual_order = vec![0, 1];
        assert!(matches!(
            validate_response(&gap, &request, request.text),
            Err(LayoutError::MalformedMeasurement("invalid shaping cluster"))
        ));

        let mut prefix_gap = valid;
        prefix_gap.clusters.remove(0);
        prefix_gap.visual_order = vec![0, 1];
        assert!(matches!(
            validate_response(&prefix_gap, &request, request.text),
            Err(LayoutError::MalformedMeasurement(
                "owned clusters do not cover the interior prefix"
            ))
        ));
    }
}
