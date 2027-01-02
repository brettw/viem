//! Revision-checked background layout job boundary.
//!
//! Preparation runs on the buffer coordinator and captures owned immutable
//! inputs. Computation receives no `Document` or live `ViewLayout`, so provider
//! calls cannot observe or mutate editor state. Installation is one checked
//! mutation of the target view. Both hard-line and viewport requests capture,
//! shape, and wrap only their requested hard-line regions.

use super::engine::{
    HardLineLayoutSlice, LayoutCancellationProbe, LayoutComputationError, LayoutEngine,
    LayoutError, LayoutJobViewConfiguration, LayoutRevision, LongLineLayoutCheckpoint,
    RegionalLayoutSnapshot, ViewLayout, SHAPING_CONTEXT_BYTES,
};
#[cfg(test)]
use super::engine::{
    CANCELLATION_CLUSTER_BATCH, MAX_CANCELLABLE_SHAPE_BATCH_FRAGMENTS, MAX_SHAPE_FRAGMENT_BYTES,
};
use super::measurement::{
    MeasurementEnvironmentId, MetricsGeneration, ProviderThreading, TextMeasurementProvider,
};
use super::style::{DocumentLayoutStyles, DocumentStyleError};
use crate::document::{Document, DocumentId, FormattedTextError, FormattedTextTree, Revision};
use std::ops::Range;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// Maximum owned UTF-8 text in one resumable long-hard-line computation. A
/// capture may additionally retain bounded context on both sides. One
/// indivisible word or grapheme may exceed this limit and is kept whole.
pub const MAX_LONG_LINE_LAYOUT_SLICE_BYTES: usize = 64 * 1024;
const LONG_LINE_CAPTURE_CONTEXT_BYTES: usize = SHAPING_CONTEXT_BYTES * 4;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct LayoutJobId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LayoutJobPriority {
    ChangedVisibleRows,
    NewlyExposedRows,
    ViewportOverscan,
    Background,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HardLineLayoutRegion {
    range: Range<usize>,
}

impl HardLineLayoutRegion {
    pub fn new(range: Range<usize>) -> Result<Self, LayoutJobError> {
        if range.start >= range.end {
            return Err(LayoutJobError::InvalidRegion(
                "hard-line range must be non-empty and ordered",
            ));
        }
        Ok(Self { range })
    }

    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ViewportLayoutRegion {
    hard_lines: Range<usize>,
    viewport_top: f32,
    viewport_height: f32,
    long_line_checkpoint: Option<LongLineLayoutCheckpoint>,
    horizontal_focus_offset: Option<usize>,
    horizontal_anchor_offset: Option<usize>,
    horizontal_desired_x: Option<f32>,
    allow_automatic_horizontal_focus: bool,
    complete_horizontal_geometry: bool,
}

impl ViewportLayoutRegion {
    pub fn new(
        hard_lines: Range<usize>,
        viewport_top: f32,
        viewport_height: f32,
    ) -> Result<Self, LayoutJobError> {
        if hard_lines.start >= hard_lines.end {
            return Err(LayoutJobError::InvalidRegion(
                "viewport hard-line range must be non-empty and ordered",
            ));
        }
        if !viewport_top.is_finite()
            || viewport_top < 0.0
            || !viewport_height.is_finite()
            || viewport_height <= 0.0
        {
            return Err(LayoutJobError::InvalidRegion(
                "viewport geometry must be finite and non-negative",
            ));
        }
        Ok(Self {
            hard_lines,
            viewport_top,
            viewport_height,
            long_line_checkpoint: None,
            horizontal_focus_offset: None,
            horizontal_anchor_offset: None,
            horizontal_desired_x: None,
            allow_automatic_horizontal_focus: true,
            complete_horizontal_geometry: false,
        })
    }

    /// Continue a previously returned long-line prefix at its exact visual-row
    /// boundary. Dependency identities are validated again during job capture.
    pub fn resume_long_line(
        checkpoint: LongLineLayoutCheckpoint,
        viewport_top: f32,
        viewport_height: f32,
    ) -> Result<Self, LayoutJobError> {
        let hard_line = checkpoint.hard_line_index();
        let end = hard_line
            .checked_add(1)
            .ok_or(LayoutJobError::InvalidRegion("hard-line index overflow"))?;
        let mut region = Self::new(hard_line..end, viewport_top, viewport_height)?;
        region.long_line_checkpoint = Some(checkpoint);
        Ok(region)
    }

    pub fn hard_lines(&self) -> Range<usize> {
        self.hard_lines.clone()
    }

    pub fn viewport_top(&self) -> f32 {
        self.viewport_top
    }

    pub fn viewport_height(&self) -> f32 {
        self.viewport_height
    }

    pub fn long_line_checkpoint(&self) -> Option<&LongLineLayoutCheckpoint> {
        self.long_line_checkpoint.as_ref()
    }

    pub fn with_horizontal_focus(mut self, offset: usize, desired_x: Option<f32>) -> Self {
        self.horizontal_focus_offset = Some(offset);
        self.horizontal_desired_x = desired_x.filter(|value| value.is_finite());
        self
    }

    pub(crate) fn with_horizontal_anchor(mut self, offset: usize) -> Self {
        self.horizontal_anchor_offset = Some(offset);
        self
    }

    pub(crate) fn needs_automatic_horizontal_focus(&self) -> bool {
        self.allow_automatic_horizontal_focus && self.horizontal_focus_offset.is_none()
    }

    /// A viewport-preserving resize must not replace a manually scrolled band
    /// with geometry around an offscreen caret.
    pub(crate) fn without_automatic_horizontal_focus(mut self) -> Self {
        self.allow_automatic_horizontal_focus = false;
        self
    }

    /// Rectangular edits currently inspect every intervening shaping cluster.
    /// Request their complete row geometry before resolving a source change.
    pub fn with_complete_horizontal_geometry(mut self) -> Self {
        self.complete_horizontal_geometry = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayoutJobRegion {
    HardLines(HardLineLayoutRegion),
    Viewport(ViewportLayoutRegion),
}

impl LayoutJobRegion {
    /// The same request for a contiguous part of its lines.
    fn with_hard_lines(&self, lines: Range<usize>) -> Result<Self, LayoutJobError> {
        Ok(match self {
            Self::HardLines(_) => Self::HardLines(HardLineLayoutRegion::new(lines)?),
            Self::Viewport(viewport) => {
                if lines.is_empty() {
                    return Err(LayoutJobError::InvalidRegion(
                        "viewport hard-line range must be non-empty and ordered",
                    ));
                }
                Self::Viewport(ViewportLayoutRegion {
                    hard_lines: lines,
                    ..viewport.clone()
                })
            }
        })
    }

    fn hard_lines(&self) -> Range<usize> {
        match self {
            Self::HardLines(region) => region.range(),
            Self::Viewport(region) => region.hard_lines(),
        }
    }
}

const CANCELLATION_FRESH: u8 = 0;
const CANCELLATION_REGISTERED: u8 = 1;
const CANCELLATION_CANCELLED: u8 = 2;

/// Cooperative state shared by the coordinator, scheduler, and one worker.
/// Registration races cancellation through one atomic modification order:
/// cancellation that wins first prevents the request from becoming current;
/// cancellation after registration applies to that accepted request. Release/
/// acquire ordering makes both transitions visible without a mutex.
#[derive(Clone, Debug, Default)]
pub struct LayoutCancellationToken(Arc<AtomicU8>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CancellationRegistrationError {
    Cancelled,
    AlreadyRegistered,
}

impl LayoutCancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(CANCELLATION_CANCELLED, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire) == CANCELLATION_CANCELLED
    }

    pub(crate) fn shares_state_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn try_register(&self) -> Result<(), CancellationRegistrationError> {
        match self.0.compare_exchange(
            CANCELLATION_FRESH,
            CANCELLATION_REGISTERED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => Ok(()),
            Err(CANCELLATION_CANCELLED) => Err(CancellationRegistrationError::Cancelled),
            Err(CANCELLATION_REGISTERED) => Err(CancellationRegistrationError::AlreadyRegistered),
            Err(_) => unreachable!("layout cancellation state is valid"),
        }
    }
}

impl LayoutCancellationProbe for LayoutCancellationToken {
    fn is_cancelled(&self) -> bool {
        Self::is_cancelled(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutProviderRequirements {
    pub measurement_environment_id: MeasurementEnvironmentId,
    pub metrics_generation: MetricsGeneration,
    pub threading: ProviderThreading,
}

/// Inspect provider scheduling requirements without borrowing document or view
/// state. Callers can do this before entering a coordinator turn.
pub fn inspect_layout_provider<P: TextMeasurementProvider>(
    engine: &LayoutEngine<P>,
) -> LayoutProviderRequirements {
    LayoutProviderRequirements {
        measurement_environment_id: engine.provider().measurement_environment_id(),
        metrics_generation: engine.provider().metrics_generation(),
        threading: engine.provider().threading(),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutExecutionContext {
    WorkerPool,
    DedicatedSerialExecutor,
    FrontendMainThread,
}

impl LayoutExecutionContext {
    fn permits(self, threading: ProviderThreading) -> bool {
        match threading {
            ProviderThreading::AnyWorker => true,
            ProviderThreading::DedicatedSerialExecutor => self == Self::DedicatedSerialExecutor,
            ProviderThreading::FrontendMainThread => self == Self::FrontendMainThread,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutComputationScope {
    /// Only the requested hard lines were shaped and wrapped.
    RegionalHardLines,
    /// Only the requested viewport hard lines were shaped and wrapped; install
    /// assembles them into a partial visible snapshot with explicit coverage.
    PartialViewport,
}

#[derive(Clone, Debug)]
enum CapturedLayoutInput {
    UnwrappedViewport {
        text: FormattedTextTree,
        line_ranges: Vec<Range<usize>>,
        following_line_range: Option<Range<usize>>,
        document_hard_line_count: usize,
        styles: Arc<DocumentLayoutStyles>,
    },
    StreamingOverflowSlice {
        tree: FormattedTextTree,
        line_slice: HardLineLayoutSlice,
        document_hard_line_count: usize,
        following_line_range: Option<Range<usize>>,
        styles: Arc<DocumentLayoutStyles>,
    },
    Regional {
        text: Arc<str>,
        text_origin: usize,
        line_ranges: Vec<Range<usize>>,
        following_line_range: Option<Range<usize>>,
        document_hard_line_count: usize,
        styles: Arc<DocumentLayoutStyles>,
    },
    LongHardLineSlice {
        text: Arc<str>,
        text_origin: usize,
        line_slice: HardLineLayoutSlice,
        document_hard_line_count: usize,
        following_line_range: Option<Range<usize>>,
        styles: Arc<DocumentLayoutStyles>,
    },
    /// Visible segments between diff mode's hidden collapsed-context runs.
    Segmented { parts: Vec<CapturedSegment> },
}

#[derive(Clone, Debug)]
enum CapturedSegment {
    Visible {
        region: LayoutJobRegion,
        input: Box<CapturedLayoutInput>,
        captured_view: Box<LayoutJobViewConfiguration>,
    },
    /// Hidden hard lines and their text, which nothing captures.
    Hidden {
        lines: Range<usize>,
        text: Range<usize>,
    },
}

impl CapturedLayoutInput {
    fn captured_text_len(&self) -> usize {
        match self {
            Self::UnwrappedViewport { .. } | Self::StreamingOverflowSlice { .. } => 0,
            Self::Regional { text, .. } | Self::LongHardLineSlice { text, .. } => text.len(),
            Self::Segmented { parts } => parts
                .iter()
                .map(|part| match part {
                    CapturedSegment::Visible { input, .. } => input.captured_text_len(),
                    CapturedSegment::Hidden { .. } => 0,
                })
                .sum(),
        }
    }

    fn capture_statistics(
        &self,
        captured_view: &LayoutJobViewConfiguration,
    ) -> LayoutJobCaptureStatistics {
        let styles = |styles: &DocumentLayoutStyles, text: usize| LayoutJobCaptureStatistics {
            regional_text_bytes: text,
            document_shaping_style_runs: styles.shaping_runs.len(),
            document_paint_style_runs: styles.paint_runs.len(),
            document_paragraph_styles: styles.paragraphs.len(),
            view_override_style_runs: captured_view.retained_override_style_run_count(),
            retained_regional_cache_lines: captured_view.cached_lines.len(),
            retained_positioned_rows: captured_view
                .cached_lines
                .values()
                .map(|line| line.rows().len())
                .sum(),
        };
        match self {
            Self::UnwrappedViewport { styles: style, .. }
            | Self::StreamingOverflowSlice { styles: style, .. } => styles(style, 0),
            Self::Regional {
                text,
                styles: style,
                ..
            }
            | Self::LongHardLineSlice {
                text,
                styles: style,
                ..
            } => styles(style, text.len()),
            Self::Segmented { parts } => {
                parts
                    .iter()
                    .fold(LayoutJobCaptureStatistics::default(), |total, part| {
                        let CapturedSegment::Visible {
                            input,
                            captured_view,
                            ..
                        } = part
                        else {
                            return total;
                        };
                        let part = input.capture_statistics(captured_view);
                        LayoutJobCaptureStatistics {
                            regional_text_bytes: total.regional_text_bytes
                                + part.regional_text_bytes,
                            document_shaping_style_runs: total.document_shaping_style_runs
                                + part.document_shaping_style_runs,
                            document_paint_style_runs: total.document_paint_style_runs
                                + part.document_paint_style_runs,
                            document_paragraph_styles: total.document_paragraph_styles
                                + part.document_paragraph_styles,
                            view_override_style_runs: total.view_override_style_runs
                                + part.view_override_style_runs,
                            retained_positioned_rows: total.retained_positioned_rows
                                + part.retained_positioned_rows,
                            retained_regional_cache_lines: total.retained_regional_cache_lines
                                + part.retained_regional_cache_lines,
                        }
                    })
            }
        }
    }

    /// A cache fill materializes every table column in each visible part.
    fn complete_table_columns(&mut self) {
        if let Self::Segmented { parts } = self {
            for part in parts {
                if let CapturedSegment::Visible { captured_view, .. } = part {
                    captured_view.complete_table_columns = true;
                }
            }
        }
    }
}

/// Owned input package safe to move to a provider-compatible executor.
#[derive(Clone, Debug)]
pub struct LayoutJobRequest {
    job_id: LayoutJobId,
    priority: LayoutJobPriority,
    document_id: DocumentId,
    document_revision: Revision,
    configuration_generation: super::engine::ViewConfigurationGeneration,
    geometry_generation: u64,
    provider_requirements: LayoutProviderRequirements,
    region: LayoutJobRegion,
    cancellation: LayoutCancellationToken,
    projection_text_len: usize,
    input: CapturedLayoutInput,
    captured_view: LayoutJobViewConfiguration,
    table_measurements: Option<super::engine::tables::TableMeasurementCache>,
    indent_projection: Option<Arc<crate::document::FormattedDocument>>,
    indent_index: Option<super::engine::indent_alignment::IndentSnapshot>,
}

/// Structural accounting for one worker request. Counts are exposed instead of
/// allocator-specific byte telemetry so tests can assert that capture remains
/// regional. A request may share immutable cache hits in its requested region;
/// it never retains the live view, the cache index, or the height index.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LayoutJobCaptureStatistics {
    regional_text_bytes: usize,
    document_shaping_style_runs: usize,
    document_paint_style_runs: usize,
    document_paragraph_styles: usize,
    view_override_style_runs: usize,
    retained_positioned_rows: usize,
    retained_regional_cache_lines: usize,
}

impl LayoutJobCaptureStatistics {
    pub fn regional_text_bytes(self) -> usize {
        self.regional_text_bytes
    }

    pub fn document_shaping_style_runs(self) -> usize {
        self.document_shaping_style_runs
    }

    pub fn document_paint_style_runs(self) -> usize {
        self.document_paint_style_runs
    }

    pub fn document_paragraph_styles(self) -> usize {
        self.document_paragraph_styles
    }

    pub fn view_override_style_runs(self) -> usize {
        self.view_override_style_runs
    }

    pub fn retained_positioned_rows(self) -> usize {
        self.retained_positioned_rows
    }

    pub fn retained_height_index_nodes(self) -> usize {
        0
    }

    pub fn retained_regional_cache_lines(self) -> usize {
        self.retained_regional_cache_lines
    }
}

impl LayoutJobRequest {
    /// Multi-line requests cannot pick a continuation until the worker
    /// knows the actual height of the preceding lines. Capture candidates
    /// with the same validation as an explicit single-line continuation.
    pub(crate) fn capture_wrap_checkpoints(
        &mut self,
        document: &Document,
        view: &ViewLayout,
        cache: &super::LongLineCheckpointCache,
    ) {
        if !view.wrap() {
            return;
        }
        let CapturedLayoutInput::UnwrappedViewport { line_ranges, .. } = &self.input else {
            return;
        };
        let first = self.region.hard_lines().start;
        for (i, line) in line_ranges.iter().enumerate() {
            if line.len() <= MAX_LONG_LINE_LAYOUT_SLICE_BYTES {
                continue;
            }
            for mut checkpoint in cache.within(line.clone()).cloned() {
                if checkpoint.hard_line_index == first + i
                    && validate_long_line_checkpoint(
                        document,
                        view,
                        self.provider_requirements,
                        line,
                        &mut checkpoint,
                    )
                    .is_ok()
                {
                    self.captured_view.wrap_checkpoints.push(checkpoint);
                }
            }
        }
    }

    pub(crate) fn capture_table_measurements<P: TextMeasurementProvider>(
        &mut self,
        engine: &LayoutEngine<P>,
    ) {
        self.table_measurements = Some(engine.table_measurements());
    }
    pub fn job_id(&self) -> LayoutJobId {
        self.job_id
    }

    pub fn priority(&self) -> LayoutJobPriority {
        self.priority
    }

    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub fn document_revision(&self) -> Revision {
        self.document_revision
    }

    pub fn configuration_generation(&self) -> super::engine::ViewConfigurationGeneration {
        self.configuration_generation
    }

    /// The view geometry generation this result was computed for.
    pub(crate) fn geometry_generation(&self) -> u64 {
        self.geometry_generation
    }

    pub fn metrics_generation(&self) -> MetricsGeneration {
        self.provider_requirements.metrics_generation
    }

    pub fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
        self.provider_requirements.measurement_environment_id
    }

    pub fn region(&self) -> &LayoutJobRegion {
        &self.region
    }

    pub fn cancellation_token(&self) -> LayoutCancellationToken {
        self.cancellation.clone()
    }

    pub fn projection_text_len(&self) -> usize {
        self.projection_text_len
    }

    /// Bytes copied into this request's owned text buffer. Streaming requests
    /// share the immutable formatted tree instead and therefore report zero.
    pub fn captured_text_len(&self) -> usize {
        self.input.captured_text_len()
    }

    pub fn capture_statistics(&self) -> LayoutJobCaptureStatistics {
        self.input.capture_statistics(&self.captured_view)
    }
}

fn retain_regional_styles(
    mut styles: DocumentLayoutStyles,
    line_ranges: &[Range<usize>],
    following_line_range: Option<&Range<usize>>,
) -> DocumentLayoutStyles {
    let text_start = line_ranges.first().map_or(0, |line| line.start);
    let text_end = line_ranges.last().map_or(text_start, |line| line.end);
    styles
        .shaping_runs
        .retain(|run| run.text_range.start < text_end && text_start < run.text_range.end);
    styles
        .inline_images
        .retain(|image| image.text_range.start < text_end && text_start < image.text_range.end);
    styles
        .paint_runs
        .retain(|run| run.text_range.start < text_end && text_start < run.text_range.end);
    // Table membership is a lookup per line, not per paragraph and line.
    let table_lines: Vec<bool> = line_ranges
        .iter()
        .chain(following_line_range)
        .map(|line| {
            styles
                .table_context
                .as_ref()
                .is_some_and(|context| context.contains_line(line))
        })
        .collect();
    styles.paragraphs.retain(|paragraph| {
        line_ranges
            .iter()
            .chain(following_line_range)
            .zip(&table_lines)
            .any(|(line, &table_line)| {
                paragraph.contains_hard_line(line)
                    // A table presentation row contains several paragraph
                    // leaves. Keep their owner paths as well as cell metrics.
                    || table_line
                        && paragraph.text_range.start <= line.end
                        && line.start <= paragraph.text_range.end
            })
    });
    styles
}

fn following_style_end(
    document: &Document,
    following: Option<&Range<usize>>,
    default_end: usize,
) -> Result<usize, FormattedTextError> {
    let Some(following) = following else {
        return Ok(default_end);
    };
    Ok(document
        .projection()
        .text_tree()
        .next_grapheme_boundary(following.start)?
        .unwrap_or(following.start)
        .min(following.end))
}

fn document_line_range(
    document: &Document,
    hard_line: usize,
) -> Result<Range<usize>, LayoutJobError> {
    document
        .projection()
        .presentation_line_range(hard_line)
        .ok_or(LayoutJobError::InvalidDocumentLineIndex { hard_line })
}

fn validate_long_line_checkpoint(
    document: &Document,
    view: &ViewLayout,
    provider: LayoutProviderRequirements,
    hard_line: &Range<usize>,
    checkpoint: &mut LongLineLayoutCheckpoint,
) -> Result<(), LayoutJobError> {
    let valid = checkpoint.document_id() == document.id()
        && checkpoint.document_revision() == document.revision()
        && checkpoint.refresh_configuration(view)
        && checkpoint.measurement_environment_id() == provider.measurement_environment_id
        && checkpoint.metrics_generation() == provider.metrics_generation
        && checkpoint.hard_line_range() == *hard_line
        && hard_line.start <= checkpoint.next_text_offset()
        && checkpoint.next_text_offset() < hard_line.end;
    if valid {
        Ok(())
    } else {
        Err(LayoutJobError::InvalidLongLineCheckpoint(
            "checkpoint identities or hard-line extent are stale",
        ))
    }
}

fn bounded_long_line_work_end(
    document: &Document,
    start: usize,
    hard_line_end: usize,
    mut break_state: super::line_breaks::WrapBreakState,
    cancellation: &LayoutCancellationToken,
) -> Result<usize, LayoutJobError> {
    let bounded_end = grapheme_bounded_long_line_work_end(document, start, hard_line_end)?;
    if bounded_end == hard_line_end {
        return Ok(bounded_end);
    }
    let first_break = super::line_breaks::first_line_break(
        document.projection().text_tree(),
        start..hard_line_end,
        &mut break_state,
        cancellation,
    )?;
    // Ordinary text keeps a bounded work slice. An oversized first word must
    // reach its actual break so the worker can publish a complete overflow row.
    Ok(bounded_end.max(first_break))
}

fn grapheme_bounded_long_line_work_end(
    document: &Document,
    start: usize,
    hard_line_end: usize,
) -> Result<usize, LayoutJobError> {
    let remaining = hard_line_end.saturating_sub(start);
    if remaining <= MAX_LONG_LINE_LAYOUT_SLICE_BYTES {
        return Ok(hard_line_end);
    }
    let target = start + MAX_LONG_LINE_LAYOUT_SLICE_BYTES;
    let mut probe_end = target.saturating_add(4).min(hard_line_end);
    let tree = document.projection().text_tree();
    while probe_end > target && !tree.is_char_boundary(probe_end)? {
        probe_end -= 1;
    }
    let probe = tree.slice(start..probe_end)?;
    for (offset, _) in probe.grapheme_indices(true).rev() {
        let candidate = start + offset;
        if candidate > start && candidate <= target && document.text_point(candidate).is_ok() {
            return Ok(candidate);
        }
    }
    // A single legal grapheme may be larger than the configured byte budget.
    // It is indivisible, so retaining it whole is the only correct progress.
    document
        .next_grapheme_boundary(start)
        .filter(|next| *next <= hard_line_end)
        .ok_or(LayoutJobError::InvalidLongLineCheckpoint(
            "no legal grapheme boundary advances the long-line slice",
        ))
}

fn bounded_context_start(document: &Document, work_start: usize, hard_line_start: usize) -> usize {
    let mut start = work_start;
    while work_start.saturating_sub(start) < LONG_LINE_CAPTURE_CONTEXT_BYTES {
        let Some(previous) = document.previous_grapheme_boundary(start) else {
            break;
        };
        if previous < hard_line_start {
            break;
        }
        start = previous;
        if start == hard_line_start {
            break;
        }
    }
    start
}

fn bounded_context_end(document: &Document, work_end: usize, hard_line_end: usize) -> usize {
    let mut end = work_end;
    while end.saturating_sub(work_end) < LONG_LINE_CAPTURE_CONTEXT_BYTES {
        let Some(next) = document.next_grapheme_boundary(end) else {
            break;
        };
        if next > hard_line_end {
            break;
        }
        end = next;
        if end == hard_line_end {
            break;
        }
    }
    end
}

/// Find the end of an ASCII space/tab prefix without copying its text. Large
/// immutable leaves still check cancellation after at most 4096 consumed bytes.
pub(crate) fn ascii_indentation_end(
    tree: &FormattedTextTree,
    range: Range<usize>,
    cancellation: &dyn LayoutCancellationProbe,
) -> Result<usize, LayoutJobError> {
    if range.start > range.end || range.end > tree.byte_len() {
        return Err(LayoutJobError::InvalidRegion(
            "indentation scan requires an ordered text range",
        ));
    }
    let mut at = range.start;
    while at < range.end {
        let chunk = tree.byte_chunk_at(at);
        let chunk = &chunk[..chunk.len().min(range.end - at)];
        for batch in chunk.chunks(4096) {
            if cancellation.is_cancelled() {
                return Err(LayoutJobError::Cancelled);
            }
            if let Some(offset) = batch.iter().position(|byte| !matches!(byte, b' ' | b'\t')) {
                return Ok(at + offset);
            }
            at += batch.len();
        }
    }
    if cancellation.is_cancelled() {
        return Err(LayoutJobError::Cancelled);
    }
    Ok(at)
}

/// Capture a revision-bound request and make it the only current layout job
/// for this view. Replacing an older request is O(1); its scheduler-owned token
/// should also be cancelled so retained inputs are released promptly.
#[allow(clippy::too_many_arguments)]
pub fn prepare_layout_job(
    document: &Document,
    view: &mut ViewLayout,
    provider_requirements: LayoutProviderRequirements,
    job_id: LayoutJobId,
    priority: LayoutJobPriority,
    region: LayoutJobRegion,
    cancellation: LayoutCancellationToken,
) -> Result<LayoutJobRequest, LayoutJobError> {
    prepare_layout_job_with_registration_hooks(
        document,
        view,
        provider_requirements,
        job_id,
        priority,
        region,
        cancellation,
        true,
        false,
        || {},
        || {},
    )
}

/// Capture a cache fill without superseding the visible viewport's job. Its
/// coordinator separately owns the one current speculative token for the view.
pub(crate) fn prepare_cache_layout_job(
    document: &Document,
    view: &mut ViewLayout,
    requirements: LayoutProviderRequirements,
    job_id: LayoutJobId,
    region: HardLineLayoutRegion,
    cancellation: LayoutCancellationToken,
) -> Result<LayoutJobRequest, LayoutJobError> {
    let mut request = prepare_layout_job_with_registration_hooks(
        document,
        view,
        requirements,
        job_id,
        LayoutJobPriority::Background,
        LayoutJobRegion::HardLines(region),
        cancellation,
        false,
        true,
        || {},
        || {},
    )?;
    // Speculative rows are retained for any later horizontal scroll, so a
    // table row materializes every column; callers bound each line's text,
    // including a giant line that a cache fill lays out whole.
    request.captured_view.complete_table_columns = true;
    request.input.complete_table_columns();
    Ok(request)
}

/// Capture every hard line of the document, each laid out whole however long
/// it is, as the view's current job. The caller accepts work proportional to
/// the document; foreground layout uses [`prepare_layout_job`] instead.
pub(crate) fn prepare_whole_document_layout_job(
    document: &Document,
    view: &mut ViewLayout,
    requirements: LayoutProviderRequirements,
    job_id: LayoutJobId,
) -> Result<LayoutJobRequest, LayoutJobError> {
    let lines = 0..document.projection().presentation_line_count();
    let region = ViewportLayoutRegion::new(
        lines,
        view.viewport_top(),
        view.height().max(f32::MIN_POSITIVE),
    )?
    .with_complete_horizontal_geometry();
    prepare_layout_job_with_registration_hooks(
        document,
        view,
        requirements,
        job_id,
        LayoutJobPriority::ChangedVisibleRows,
        LayoutJobRegion::Viewport(region),
        LayoutCancellationToken::new(),
        true,
        true,
        || {},
        || {},
    )
}

/// As [`prepare_whole_document_layout_job`], for text with no owning document
/// whose styles the caller resolved itself. `line_ranges` are its hard lines.
pub(crate) fn prepare_styled_text_layout_job(
    (document_id, document_revision): (DocumentId, Revision),
    text: &str,
    line_ranges: Vec<Range<usize>>,
    styles: DocumentLayoutStyles,
    view: &mut ViewLayout,
    provider_requirements: LayoutProviderRequirements,
    job_id: LayoutJobId,
) -> Result<LayoutJobRequest, LayoutJobError> {
    let region = ViewportLayoutRegion::new(
        0..line_ranges.len(),
        view.viewport_top(),
        view.height().max(f32::MIN_POSITIVE),
    )?
    .with_complete_horizontal_geometry();
    let mut captured_view = view.capture_for_regional_layout_job(0..text.len());
    captured_view.complete_horizontal_geometry = true;
    let cancellation = LayoutCancellationToken::new();
    cancellation
        .try_register()
        .expect("a new token registers once");
    if !view.begin_layout_job(job_id) {
        return Err(LayoutJobError::NonMonotonicJobId {
            requested: job_id,
            newest: view.active_layout_job(),
        });
    }
    Ok(LayoutJobRequest {
        job_id,
        priority: LayoutJobPriority::ChangedVisibleRows,
        document_id,
        document_revision,
        configuration_generation: view.configuration_generation(),
        geometry_generation: view.geometry_generation(),
        provider_requirements,
        region: LayoutJobRegion::Viewport(region),
        cancellation,
        projection_text_len: text.len(),
        input: CapturedLayoutInput::Regional {
            text: Arc::from(text),
            text_origin: 0,
            document_hard_line_count: line_ranges.len(),
            line_ranges,
            following_line_range: None,
            styles: Arc::new(styles),
        },
        captured_view,
        table_measurements: None,
        indent_projection: None,
        indent_index: view.indent_index.clone(),
    })
}

/// The callbacks are deterministic test seams around registration. Production
/// callers always use the no-op wrapper above.
#[allow(clippy::too_many_arguments)]
fn prepare_layout_job_with_registration_hooks<F, G>(
    document: &Document,
    view: &mut ViewLayout,
    provider_requirements: LayoutProviderRequirements,
    job_id: LayoutJobId,
    priority: LayoutJobPriority,
    region: LayoutJobRegion,
    cancellation: LayoutCancellationToken,
    register_viewport_job: bool,
    complete_lines: bool,
    before_registration: F,
    after_registration: G,
) -> Result<LayoutJobRequest, LayoutJobError>
where
    F: FnOnce(),
    G: FnOnce(),
{
    if cancellation.is_cancelled() {
        return Err(LayoutJobError::Cancelled);
    }
    let newest_job = view
        .active_layout_job()
        .into_iter()
        .chain(view.last_installed_layout_job())
        .max();
    if newest_job.is_some_and(|newest| job_id <= newest) {
        return Err(LayoutJobError::NonMonotonicJobId {
            requested: job_id,
            newest: newest_job,
        });
    }
    let hard_line_count = document.projection().presentation_line_count();
    let requested_lines = region.hard_lines();
    if requested_lines.end > hard_line_count {
        return Err(LayoutJobError::RegionOutsideDocument { hard_line_count });
    }

    let (input, captured_view) = capture_layout_input_segments(
        document,
        view,
        provider_requirements,
        &region,
        &cancellation,
        complete_lines,
        hard_line_count,
    )?;
    before_registration();
    // This CAS is the preparation acceptance point. If cancellation happened
    // while capture was running, it wins the token's atomic modification order
    // and the existing view job remains current. Once registration wins, a
    // later cancellation legitimately applies to this accepted request.
    cancellation.try_register().map_err(|error| match error {
        CancellationRegistrationError::Cancelled => LayoutJobError::Cancelled,
        CancellationRegistrationError::AlreadyRegistered => {
            LayoutJobError::CancellationTokenAlreadyRegistered
        }
    })?;
    let registered = !register_viewport_job || view.begin_layout_job(job_id);
    debug_assert!(
        registered,
        "the serial view job precondition was validated before capture"
    );
    if !registered {
        return Err(LayoutJobError::NonMonotonicJobId {
            requested: job_id,
            newest: newest_job,
        });
    }
    after_registration();

    Ok(LayoutJobRequest {
        job_id,
        priority,
        document_id: document.id(),
        document_revision: document.revision(),
        configuration_generation: view.configuration_generation(),
        geometry_generation: view.geometry_generation(),
        provider_requirements,
        region,
        cancellation,
        projection_text_len: document.projection().text_tree().byte_len(),
        input,
        captured_view,
        table_measurements: None,
        indent_projection: (view
            .whitespace_presentation()
            .align_indents_to_previous_line
            && document.format().is_code())
        .then(|| Arc::new(document.projection().clone())),
        indent_index: view.indent_index.clone(),
    })
}

/// Capture one request's input. A range crossing diff mode's hidden
/// collapsed-context runs captures each visible segment on its own, and
/// computation joins them across zero-height stand-ins, so hidden lines
/// contribute no text, styles or shaping however many there are.
fn capture_layout_input_segments(
    document: &Document,
    view: &mut ViewLayout,
    provider_requirements: LayoutProviderRequirements,
    region: &LayoutJobRegion,
    cancellation: &LayoutCancellationToken,
    complete_lines: bool,
    hard_line_count: usize,
) -> Result<(CapturedLayoutInput, LayoutJobViewConfiguration), LayoutJobError> {
    let range = region.hard_lines();
    let hidden = view.elided().within(range.clone());
    let continuation = matches!(region, LayoutJobRegion::Viewport(viewport) if viewport.long_line_checkpoint().is_some());
    if hidden.is_empty() || continuation {
        return capture_layout_input(
            document,
            view,
            provider_requirements,
            region,
            cancellation,
            complete_lines,
            hard_line_count,
        );
    }
    let mut segments = Vec::new();
    let mut at = range.start;
    for run in hidden {
        if at < run.start {
            segments.push((at..run.start, false));
        }
        at = run.end;
        segments.push((run, true));
    }
    if at < range.end {
        segments.push((at..range.end, false));
    }
    let mut parts = Vec::with_capacity(segments.len());
    let mut first_view = None;
    for (lines, hidden) in segments {
        if cancellation.is_cancelled() {
            return Err(LayoutJobError::Cancelled);
        }
        if hidden {
            let first = document_line_range(document, lines.start)?;
            let last = document_line_range(document, lines.end - 1)?;
            parts.push(CapturedSegment::Hidden {
                lines,
                text: first.start..last.end,
            });
            continue;
        }
        let part_region = region.with_hard_lines(lines)?;
        let (input, captured_view) = capture_layout_input(
            document,
            view,
            provider_requirements,
            &part_region,
            cancellation,
            complete_lines,
            hard_line_count,
        )?;
        first_view.get_or_insert_with(|| captured_view.clone());
        parts.push(CapturedSegment::Visible {
            region: part_region,
            input: Box::new(input),
            captured_view: Box::new(captured_view),
        });
    }
    let captured_view = first_view.ok_or(LayoutJobError::InvalidRegion(
        "every requested hard line is hidden",
    ))?;
    Ok((CapturedLayoutInput::Segmented { parts }, captured_view))
}

/// Capture the text, styles and cached lines one contiguous region needs.
fn capture_layout_input(
    document: &Document,
    view: &mut ViewLayout,
    provider_requirements: LayoutProviderRequirements,
    region: &LayoutJobRegion,
    cancellation: &LayoutCancellationToken,
    complete_lines: bool,
    hard_line_count: usize,
) -> Result<(CapturedLayoutInput, LayoutJobViewConfiguration), LayoutJobError> {
    let cancellation = cancellation.clone();
    let range = region.hard_lines();
    let diff = view
        .presentation_overlays(document.id(), document.revision())
        .diff;
    let line_ranges = (range.clone())
        .map(|hard_line| {
            if cancellation.is_cancelled() {
                return Err(LayoutJobError::Cancelled);
            }
            let mut line = document_line_range(document, hard_line)?;
            // A zero-context gap needs one caret stop and the normal empty
            // row metrics. Never shape the unchanged line behind it.
            if diff.is_some_and(|diff| diff.is_gap(line.start)) {
                line.end = line.start;
            }
            Ok(line)
        })
        .collect::<Result<Vec<_>, LayoutJobError>>()?;
    // The line after the region, whose paragraph decides its trailing spacing.
    let following_line_range = if range.end < hard_line_count {
        Some(document_line_range(document, range.end)?)
    } else {
        None
    };
    let mut checkpoint = match &region {
        LayoutJobRegion::Viewport(viewport) => viewport.long_line_checkpoint().cloned(),
        LayoutJobRegion::HardLines(_) => None,
    };
    if let Some(checkpoint) = &mut checkpoint {
        if !view.wrap() || line_ranges.len() != 1 {
            return Err(LayoutJobError::InvalidLongLineCheckpoint(
                "a continuation requires one wrapped viewport hard line",
            ));
        }
        validate_long_line_checkpoint(
            document,
            view,
            provider_requirements,
            &line_ranges[0],
            checkpoint,
        )?;
    }
    let has_table_line = line_ranges.iter().any(|line| {
        document
            .projection()
            .table_at(line.start)
            .is_some_and(|table| line.end <= table.range.end)
    });
    // A pre-rendered document retains its giant lines whole and exact.
    // Visible layout reuses them like any other cached line rather than
    // shaping resumable slices; the document's size bounds their capture.
    let prepared_whole = !complete_lines
        && checkpoint.is_none()
        && view.wrap()
        && !has_table_line
        && range
            .clone()
            .zip(&line_ranges)
            .filter(|(_, line)| line.len() > MAX_LONG_LINE_LAYOUT_SLICE_BYTES)
            .all(|(hard_line, _)| {
                view.regional_line_prepared_whole(
                    document.id(),
                    document.revision(),
                    provider_requirements,
                    hard_line_count,
                    hard_line,
                )
            });
    // A cache fill retains only complete lines, so it never uses the
    // resumable slices that bound foreground work in a giant line.
    let use_long_line_slice = !complete_lines
        && !prepared_whole
        && !has_table_line
        && line_ranges.len() == 1
        && view.wrap()
        && (checkpoint.is_some() || line_ranges[0].len() > MAX_LONG_LINE_LAYOUT_SLICE_BYTES);

    // Multi-line viewport capture shares the tree whenever one line is
    // enormous; the worker wraps its ordinary lines and streams oversized rows.
    // Single wrapped-line continuations retain the explicit resumable protocol.
    let giant_line = !prepared_whole
        && line_ranges
            .iter()
            .any(|line| line.len() > MAX_LONG_LINE_LAYOUT_SLICE_BYTES);
    let stream_wrapped_region = !complete_lines
        && view.wrap()
        && checkpoint.is_none()
        && (line_ranges.len() > 1
            || (giant_line
                && super::line_breaks::first_line_break(
                    document.projection().text_tree(),
                    line_ranges[0].clone(),
                    &mut view.initial_wrap_break_state(),
                    &cancellation,
                )? == line_ranges[0].end));
    let use_unwrapped_viewport = giant_line
        && (has_table_line
            || ((!view.wrap() || stream_wrapped_region)
                && matches!(&region, LayoutJobRegion::Viewport(viewport) if !viewport.complete_horizontal_geometry)));
    let (input, mut captured_view) = if use_unwrapped_viewport {
        let text_origin = line_ranges.first().unwrap().start;
        let text_end = line_ranges.last().unwrap().end;
        let style_end = following_style_end(document, following_line_range.as_ref(), text_end)?;
        let styles = DocumentLayoutStyles::resolve_region_for_presentation(
            document.projection(),
            text_origin..style_end,
            view.presentation_overlays(document.id(), document.revision()),
            document.format(),
        )?;
        let styles = retain_regional_styles(styles, &line_ranges, following_line_range.as_ref());
        (
            CapturedLayoutInput::UnwrappedViewport {
                text: document.projection().text_tree().clone(),
                line_ranges,
                following_line_range,
                document_hard_line_count: hard_line_count,
                styles: Arc::new(styles),
            },
            view.capture_for_regional_layout_job(text_origin..text_end),
        )
    } else if use_long_line_slice {
        let full_range = line_ranges[0].clone();
        let work_start = checkpoint
            .as_ref()
            .map_or(full_range.start, LongLineLayoutCheckpoint::next_text_offset);
        if work_start >= full_range.end {
            return Err(LayoutJobError::InvalidLongLineCheckpoint(
                "the continuation is already at the hard-line end",
            ));
        }
        let mut break_state = checkpoint.as_ref().map_or_else(
            || view.initial_wrap_break_state(),
            |checkpoint| checkpoint.wrap_break_state,
        );
        let work_end = bounded_long_line_work_end(
            document,
            work_start,
            full_range.end,
            break_state,
            &cancellation,
        )?;
        let context_start = bounded_context_start(document, work_start, full_range.start);
        let context_end = bounded_context_end(document, work_end, full_range.end);
        let capture_range = context_start..context_end;
        let stream_overflow = matches!(&region, LayoutJobRegion::Viewport(viewport) if !viewport.complete_horizontal_geometry)
            && work_end - work_start > MAX_LONG_LINE_LAYOUT_SLICE_BYTES
            && super::line_breaks::first_line_break(
                document.projection().text_tree(),
                work_start..full_range.end,
                &mut break_state,
                &cancellation,
            )? == work_end;
        let text = if stream_overflow {
            None
        } else {
            Some(
                document
                    .projection()
                    .text_tree()
                    .slice(capture_range.clone())?,
            )
        };
        let following_line_range =
            following_line_range.filter(|_| work_end == full_range.end || stream_overflow);
        // The rare width-fit fallback can complete the remaining paragraph.
        // Retain its immutable style metadata, while the text stays in the tree.
        let indentation_tree = (checkpoint.is_none()
            && document.format().is_code()
            && view.wrap()
            && work_end < full_range.end)
            .then(|| document.projection().text_tree().clone());
        let mut style_capture_range = if stream_overflow {
            context_start..full_range.end
        } else {
            capture_range.clone()
        };
        if let Some(tree) = &indentation_tree {
            // Initial slices entirely inside a giant indentation prefix need
            // all of its styles for measurement, but retain only bounded text.
            let indentation_end = ascii_indentation_end(tree, full_range.clone(), &cancellation)?;
            style_capture_range.end = style_capture_range.end.max(indentation_end);
        }
        let style_end = following_style_end(
            document,
            following_line_range.as_ref(),
            style_capture_range.end,
        )?;
        if cancellation.is_cancelled() {
            return Err(LayoutJobError::Cancelled);
        }
        let styles = DocumentLayoutStyles::resolve_region_for_presentation(
            document.projection(),
            context_start..style_end,
            view.presentation_overlays(document.id(), document.revision()),
            document.format(),
        )?;
        if cancellation.is_cancelled() {
            return Err(LayoutJobError::Cancelled);
        }
        let styles = retain_regional_styles(
            styles,
            std::slice::from_ref(&style_capture_range),
            following_line_range.as_ref(),
        );
        let captured_view = view.capture_for_regional_layout_job(style_capture_range);
        let line_slice = HardLineLayoutSlice {
            indentation_tree,
            full_range,
            work_range: work_start..work_end,
            shaping_context_range: capture_range,
            hard_line_index: range.start,
            checkpoint,
        };
        let input = if stream_overflow {
            CapturedLayoutInput::StreamingOverflowSlice {
                tree: document.projection().text_tree().clone(),
                line_slice,
                document_hard_line_count: hard_line_count,
                following_line_range,
                styles: Arc::new(styles),
            }
        } else {
            CapturedLayoutInput::LongHardLineSlice {
                text: Arc::from(text.expect("ordinary slice captured its text")),
                text_origin: context_start,
                line_slice,
                document_hard_line_count: hard_line_count,
                following_line_range,
                styles: Arc::new(styles),
            }
        };
        (input, captured_view)
    } else {
        let text_origin = line_ranges
            .first()
            .expect("a validated job region is nonempty")
            .start;
        let text_end = line_ranges
            .last()
            .expect("a validated job region is nonempty")
            .end;
        let text = document
            .projection()
            .text_tree()
            .slice(text_origin..text_end)?;
        // Resolve document-root values once, but visit only the requested
        // blocks, intersecting spans, and one following paragraph needed to
        // determine the requested region's trailing spacing.
        let style_end = following_style_end(document, following_line_range.as_ref(), text_end)?;
        if cancellation.is_cancelled() {
            return Err(LayoutJobError::Cancelled);
        }
        // Successive viewport captures share most paragraphs; speculative
        // regions elsewhere would only displace them.
        let styles = if matches!(region, LayoutJobRegion::Viewport(_)) {
            let (search_matches, cache) =
                view.style_resolution_inputs(document.id(), document.revision());
            DocumentLayoutStyles::resolve_region_for_presentation_cached(
                document.projection(),
                text_origin..style_end,
                search_matches,
                document.format(),
                cache,
            )?
        } else {
            DocumentLayoutStyles::resolve_region_for_presentation(
                document.projection(),
                text_origin..style_end,
                view.presentation_overlays(document.id(), document.revision()),
                document.format(),
            )?
        };
        if cancellation.is_cancelled() {
            return Err(LayoutJobError::Cancelled);
        }
        let styles = retain_regional_styles(styles, &line_ranges, following_line_range.as_ref());
        let captured_view = view.capture_for_regional_layout_job(text_origin..text_end);
        (
            CapturedLayoutInput::Regional {
                text: Arc::from(text),
                text_origin,
                line_ranges,
                following_line_range,
                document_hard_line_count: hard_line_count,
                styles: Arc::new(styles),
            },
            captured_view,
        )
    };
    let styles = match &input {
        CapturedLayoutInput::UnwrappedViewport { styles, .. }
        | CapturedLayoutInput::StreamingOverflowSlice { styles, .. }
        | CapturedLayoutInput::Regional { styles, .. }
        | CapturedLayoutInput::LongHardLineSlice { styles, .. } => styles,
        CapturedLayoutInput::Segmented { .. } => {
            unreachable!("a contiguous capture is never segmented")
        }
    };
    captured_view.default_font_metrics = view
        .snapshot()
        .filter(|snapshot| {
            snapshot.document_id == document.id()
                && snapshot.document_revision == document.revision()
                && snapshot.configuration_generation == view.configuration_generation()
                && snapshot.document_style_revision == Some(styles.style_sheet_revision)
                && snapshot.measurement_environment_id
                    == provider_requirements.measurement_environment_id
                && snapshot.metrics_generation == provider_requirements.metrics_generation
        })
        .and_then(|snapshot| snapshot.default_font_metrics.clone());
    if matches!(&input, CapturedLayoutInput::Regional { .. }) {
        captured_view.cached_lines = view.capture_regional_cache_hits(
            document.id(),
            document.revision(),
            provider_requirements.measurement_environment_id,
            provider_requirements.metrics_generation,
            hard_line_count,
            range.clone(),
        );
    }
    if let LayoutJobRegion::Viewport(viewport) = &region {
        let prefix = view
            .hard_line_prefix_height(range.start)
            .map_or(0.0, |height| height.height() as f32);
        captured_view.regional_viewport_top = (viewport.viewport_top - prefix).max(0.0);
        captured_view.horizontal_focus_offset = viewport.horizontal_focus_offset;
        captured_view.horizontal_anchor_offset = viewport.horizontal_anchor_offset;
        captured_view.horizontal_desired_x = viewport.horizontal_desired_x;
        captured_view.complete_horizontal_geometry = viewport.complete_horizontal_geometry;
    }
    Ok((input, captured_view))
}

/// The worker products are intentionally distinct so a hard-line cache fill
/// cannot accidentally replace the visible viewport snapshot.
#[derive(Debug)]
pub enum LayoutJobProduct {
    /// Exact rows and heights for only the requested hard-line range.
    RegionalHardLines(RegionalLayoutSnapshot),
    /// Exact rows and heights used to assemble a coverage-bounded visible
    /// snapshot at installation time.
    PartialViewport(RegionalLayoutSnapshot),
}

/// Immutable worker result. Only `install_layout_job` can consume its private
/// product and publish it to a view.
#[derive(Debug)]
pub struct LayoutJobCandidate {
    job_id: LayoutJobId,
    priority: LayoutJobPriority,
    document_id: DocumentId,
    document_revision: Revision,
    configuration_generation: super::engine::ViewConfigurationGeneration,
    geometry_generation: u64,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
    requested_region: LayoutJobRegion,
    computation_scope: LayoutComputationScope,
    cancellation: LayoutCancellationToken,
    product: LayoutJobProduct,
    table_measurements: super::engine::tables::TableMeasurementCache,
    indent_index: Option<super::engine::indent_alignment::IndentSnapshot>,
}

impl LayoutJobCandidate {
    pub(crate) fn table_measurements(&self) -> super::engine::tables::TableMeasurementCache {
        self.table_measurements.clone()
    }
    pub fn job_id(&self) -> LayoutJobId {
        self.job_id
    }

    pub fn priority(&self) -> LayoutJobPriority {
        self.priority
    }

    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub fn document_revision(&self) -> Revision {
        self.document_revision
    }

    pub fn configuration_generation(&self) -> super::engine::ViewConfigurationGeneration {
        self.configuration_generation
    }

    pub fn metrics_generation(&self) -> MetricsGeneration {
        self.metrics_generation
    }

    pub fn measurement_environment_id(&self) -> MeasurementEnvironmentId {
        self.measurement_environment_id
    }

    pub fn requested_region(&self) -> &LayoutJobRegion {
        &self.requested_region
    }

    pub fn computation_scope(&self) -> LayoutComputationScope {
        self.computation_scope
    }

    pub fn product(&self) -> &LayoutJobProduct {
        &self.product
    }

    /// The bounded worker result for either computation kind.
    pub fn regional_snapshot(&self) -> &RegionalLayoutSnapshot {
        match &self.product {
            LayoutJobProduct::RegionalHardLines(snapshot)
            | LayoutJobProduct::PartialViewport(snapshot) => snapshot,
        }
    }

    pub fn next_long_line_checkpoint(&self) -> Option<&LongLineLayoutCheckpoint> {
        self.regional_snapshot().next_long_line_checkpoint()
    }

    pub(crate) fn take_streamed_checkpoints(&mut self) -> Vec<LongLineLayoutCheckpoint> {
        match &mut self.product {
            LayoutJobProduct::RegionalHardLines(region)
            | LayoutJobProduct::PartialViewport(region) => region.take_streamed_checkpoints(),
        }
    }

    pub(crate) fn retain_viewport_tail(&mut self, previous: Option<&RegionalLayoutSnapshot>) {
        match &mut self.product {
            LayoutJobProduct::RegionalHardLines(region)
            | LayoutJobProduct::PartialViewport(region) => {
                region.retain_viewport_tail(previous);
            }
        }
    }

    pub(crate) fn append_adjacent_region(&mut self, following: &RegionalLayoutSnapshot) {
        match &mut self.product {
            LayoutJobProduct::RegionalHardLines(region)
            | LayoutJobProduct::PartialViewport(region) => region.append_adjacent_region(following),
        }
    }

    pub(crate) fn prepend_adjacent_region(&mut self, preceding: &RegionalLayoutSnapshot) {
        match &mut self.product {
            LayoutJobProduct::RegionalHardLines(region)
            | LayoutJobProduct::PartialViewport(region) => {
                region.prepend_adjacent_region(preceding);
            }
        }
    }

    pub(crate) fn prepend_long_line_slice(&mut self, preceding: &RegionalLayoutSnapshot) {
        match &mut self.product {
            LayoutJobProduct::RegionalHardLines(region)
            | LayoutJobProduct::PartialViewport(region) => {
                region.prepend_long_line_slice(preceding)
            }
        }
    }

    pub(crate) fn prepend_long_line_slice_in_range(
        &mut self,
        preceding: &RegionalLayoutSnapshot,
        retained: Range<f32>,
    ) {
        match &mut self.product {
            LayoutJobProduct::RegionalHardLines(region)
            | LayoutJobProduct::PartialViewport(region) => {
                region.prepend_long_line_slice_in_range(preceding, retained)
            }
        }
    }

    pub(crate) fn append_following_viewport_tail(
        &mut self,
        following: Option<&RegionalLayoutSnapshot>,
    ) {
        match &mut self.product {
            LayoutJobProduct::RegionalHardLines(region)
            | LayoutJobProduct::PartialViewport(region) => {
                region.append_following_viewport_tail(following);
            }
        }
    }
}

/// Compute using only captured values. No mutable document or live view is
/// reachable here, and provider callbacks occur outside any core lock. Both
/// request kinds are strict shaping/wrapping work bounds. Cooperative
/// checkpoints bound cancellation latency in either path.
pub fn compute_layout_job<P: TextMeasurementProvider>(
    engine: &mut LayoutEngine<P>,
    request: &LayoutJobRequest,
    execution_context: LayoutExecutionContext,
) -> Result<LayoutJobCandidate, LayoutJobError> {
    if request.cancellation.is_cancelled() {
        return Err(LayoutJobError::Cancelled);
    }
    if !execution_context.permits(request.provider_requirements.threading) {
        return Err(LayoutJobError::WrongExecutionContext {
            required: request.provider_requirements.threading,
            actual: execution_context,
        });
    }
    let actual_requirements = inspect_layout_provider(engine);
    if actual_requirements.threading != request.provider_requirements.threading {
        return Err(LayoutJobError::ProviderThreadingChanged {
            expected: request.provider_requirements.threading,
            actual: actual_requirements.threading,
        });
    }
    if actual_requirements.measurement_environment_id
        != request.provider_requirements.measurement_environment_id
    {
        return Err(LayoutJobError::WrongMeasurementEnvironment {
            expected: request.provider_requirements.measurement_environment_id,
            actual: actual_requirements.measurement_environment_id,
        });
    }
    if actual_requirements.metrics_generation != request.provider_requirements.metrics_generation {
        return Err(LayoutJobError::StaleMetrics {
            expected: request.provider_requirements.metrics_generation,
            actual: actual_requirements.metrics_generation,
        });
    }

    engine.prepare_indent_alignment(
        request.indent_projection.clone(),
        request.indent_index.clone(),
        request.captured_view.whitespace.tabstop,
    );
    engine.reuse_captured_font_metrics(&request.captured_view);
    if let Some(cache) = &request.table_measurements {
        engine.install_table_measurements(cache.clone());
    }
    let snapshot = compute_input(
        engine,
        request,
        &request.input,
        &request.region,
        &request.captured_view,
    )?;
    if snapshot.measurement_environment_id()
        != request.provider_requirements.measurement_environment_id
    {
        return Err(LayoutJobError::WrongMeasurementEnvironment {
            expected: request.provider_requirements.measurement_environment_id,
            actual: snapshot.measurement_environment_id(),
        });
    }
    if snapshot.metrics_generation() != request.provider_requirements.metrics_generation {
        return Err(LayoutJobError::StaleMetrics {
            expected: request.provider_requirements.metrics_generation,
            actual: snapshot.metrics_generation(),
        });
    }
    let (computation_scope, product) = match request.region {
        LayoutJobRegion::HardLines(_) => (
            LayoutComputationScope::RegionalHardLines,
            LayoutJobProduct::RegionalHardLines(snapshot),
        ),
        LayoutJobRegion::Viewport(_) => (
            LayoutComputationScope::PartialViewport,
            LayoutJobProduct::PartialViewport(snapshot),
        ),
    };
    if request.cancellation.is_cancelled() {
        return Err(LayoutJobError::Cancelled);
    }

    Ok(LayoutJobCandidate {
        job_id: request.job_id,
        priority: request.priority,
        document_id: request.document_id,
        document_revision: request.document_revision,
        configuration_generation: request.configuration_generation,
        geometry_generation: request.geometry_generation,
        measurement_environment_id: request.provider_requirements.measurement_environment_id,
        metrics_generation: request.provider_requirements.metrics_generation,
        requested_region: request.region.clone(),
        computation_scope,
        cancellation: request.cancellation.clone(),
        product,
        table_measurements: engine.table_measurements(),
        indent_index: engine.indent_alignment.snapshot.clone(),
    })
}

/// Compute one captured input. Segments are computed in order and joined
/// across zero-height stand-ins for the hidden runs between them.
fn compute_input<P: TextMeasurementProvider>(
    engine: &mut LayoutEngine<P>,
    request: &LayoutJobRequest,
    input: &CapturedLayoutInput,
    region: &LayoutJobRegion,
    captured_view: &LayoutJobViewConfiguration,
) -> Result<super::engine::RegionalLayoutSnapshot, LayoutJobError> {
    if let CapturedLayoutInput::Segmented { parts } = input {
        let mut joined: Option<RegionalLayoutSnapshot> = None;
        let mut leading: Option<(Range<usize>, Range<usize>)> = None;
        for part in parts {
            if request.cancellation.is_cancelled() {
                return Err(LayoutJobError::Cancelled);
            }
            let next = match part {
                CapturedSegment::Visible {
                    region,
                    input,
                    captured_view,
                } => compute_input(engine, request, input, region, captured_view)?,
                CapturedSegment::Hidden { lines, text } => {
                    // The first visible segment supplies the layout identities
                    // for a leading fold. Captured runs alternate thereafter.
                    let Some(template) = &joined else {
                        leading = Some(match leading {
                            Some((prior, bytes)) => (prior.start..lines.end, bytes.start..text.end),
                            None => (lines.clone(), text.clone()),
                        });
                        continue;
                    };
                    RegionalLayoutSnapshot::elided_run(template, lines.clone(), text.clone())
                }
            };
            if let Some((lines, text)) = leading.take() {
                joined = Some(RegionalLayoutSnapshot::elided_run(&next, lines, text));
            }
            if let Some(result) = &mut joined {
                result.append_segment(next);
            } else {
                joined = Some(next);
            }
        }
        return joined.ok_or(LayoutJobError::InvalidRegion(
            "every requested hard line is hidden",
        ));
    }
    Ok(match input {
        CapturedLayoutInput::Segmented { .. } => unreachable!("handled above"),
        CapturedLayoutInput::UnwrappedViewport {
            text,
            line_ranges,
            following_line_range,
            document_hard_line_count,
            styles,
        } => {
            match engine.layout_unwrapped_viewport_cancellable(
                request.document_id,
                request.document_revision,
                text,
                line_ranges,
                region.hard_lines().start,
                *document_hard_line_count,
                following_line_range.clone(),
                styles,
                captured_view,
                &request.cancellation,
            ) {
                Ok(snapshot) => snapshot,
                Err(LayoutComputationError::Cancelled) => return Err(LayoutJobError::Cancelled),
                Err(LayoutComputationError::Layout(error)) => {
                    return Err(LayoutJobError::Layout(error))
                }
            }
        }
        CapturedLayoutInput::StreamingOverflowSlice {
            tree,
            line_slice,
            document_hard_line_count,
            following_line_range,
            styles,
        } => {
            match engine.layout_overflow_slice_cancellable(
                request.document_id,
                request.document_revision,
                tree,
                line_slice,
                *document_hard_line_count,
                following_line_range.clone(),
                styles,
                captured_view,
                &request.cancellation,
            ) {
                Ok(snapshot) => snapshot,
                Err(LayoutComputationError::Cancelled) => return Err(LayoutJobError::Cancelled),
                Err(LayoutComputationError::Layout(error)) => {
                    return Err(LayoutJobError::Layout(error))
                }
            }
        }
        CapturedLayoutInput::Regional {
            text,
            text_origin,
            line_ranges,
            following_line_range,
            document_hard_line_count,
            styles,
        } => {
            match engine.layout_hard_line_region_cancellable(
                request.document_id,
                request.document_revision,
                text,
                *text_origin,
                line_ranges,
                region.hard_lines().start,
                *document_hard_line_count,
                request.projection_text_len,
                following_line_range.clone(),
                styles,
                captured_view,
                &request.cancellation,
            ) {
                Ok(snapshot) => snapshot,
                Err(LayoutComputationError::Cancelled) => return Err(LayoutJobError::Cancelled),
                Err(LayoutComputationError::Layout(error)) => {
                    return Err(LayoutJobError::Layout(error));
                }
            }
        }
        CapturedLayoutInput::LongHardLineSlice {
            text,
            text_origin,
            line_slice,
            document_hard_line_count,
            following_line_range,
            styles,
        } => {
            match engine.layout_hard_line_slices_cancellable(
                request.document_id,
                request.document_revision,
                text,
                *text_origin,
                std::slice::from_ref(line_slice),
                *document_hard_line_count,
                request.projection_text_len,
                following_line_range.clone(),
                styles,
                captured_view,
                &request.cancellation,
            ) {
                Ok(snapshot) => snapshot,
                Err(LayoutComputationError::Cancelled) => return Err(LayoutJobError::Cancelled),
                Err(LayoutComputationError::Layout(error)) => {
                    return Err(LayoutJobError::Layout(error));
                }
            }
        }
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutInstallTarget {
    pub document_id: DocumentId,
    pub document_revision: Revision,
    pub measurement_environment_id: MeasurementEnvironmentId,
    pub metrics_generation: MetricsGeneration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstalledLayoutJob {
    pub job_id: LayoutJobId,
    pub layout_revision: LayoutRevision,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayoutJobInstallRejection {
    Cancelled,
    OutsideHorizontalCoverage,
    WrongDocument {
        expected: DocumentId,
        actual: DocumentId,
    },
    StaleDocumentRevision {
        expected: Revision,
        actual: Revision,
    },
    StaleConfiguration {
        expected: super::engine::ViewConfigurationGeneration,
        actual: super::engine::ViewConfigurationGeneration,
    },
    WrongMeasurementEnvironment {
        expected: MeasurementEnvironmentId,
        actual: MeasurementEnvironmentId,
    },
    StaleMetrics {
        expected: MetricsGeneration,
        actual: MetricsGeneration,
    },
    Superseded {
        installed: LayoutJobId,
        candidate: LayoutJobId,
    },
    NotCurrentJob {
        expected: Option<LayoutJobId>,
        actual: LayoutJobId,
    },
    Layout(LayoutError),
}

/// Validate every dependency before performing the sole view mutation. Any
/// rejection leaves the installed snapshot and presentation state unchanged.
/// The start of this coordinator call is the cancellation linearization point:
/// cancellation observed later races after an already accepted result.
pub fn install_layout_job(
    view: &mut ViewLayout,
    target: LayoutInstallTarget,
    candidate: LayoutJobCandidate,
) -> Result<InstalledLayoutJob, LayoutJobInstallRejection> {
    install_layout_job_impl(view, target, candidate, false)
}

pub(crate) fn install_layout_job_cache(
    view: &mut ViewLayout,
    target: LayoutInstallTarget,
    candidate: LayoutJobCandidate,
) -> Result<InstalledLayoutJob, LayoutJobInstallRejection> {
    install_layout_job_impl(view, target, candidate, true)
}

fn install_layout_job_impl(
    view: &mut ViewLayout,
    target: LayoutInstallTarget,
    candidate: LayoutJobCandidate,
    cache_only: bool,
) -> Result<InstalledLayoutJob, LayoutJobInstallRejection> {
    if candidate.cancellation.is_cancelled() {
        return Err(LayoutJobInstallRejection::Cancelled);
    }
    if candidate.document_id != target.document_id {
        return Err(LayoutJobInstallRejection::WrongDocument {
            expected: target.document_id,
            actual: candidate.document_id,
        });
    }
    if candidate.document_revision != target.document_revision {
        return Err(LayoutJobInstallRejection::StaleDocumentRevision {
            expected: target.document_revision,
            actual: candidate.document_revision,
        });
    }
    let current_configuration = view.configuration_generation();
    let mut candidate = candidate;
    let unchanged_geometry = match &candidate.product {
        LayoutJobProduct::RegionalHardLines(region) | LayoutJobProduct::PartialViewport(region) => {
            view.geometry_unchanged_since(candidate.geometry_generation, &region.hard_lines())
        }
    };
    if cache_only
        && candidate.configuration_generation != current_configuration
        && unchanged_geometry
    {
        // Only paint changed since capture: the geometry remains exact.
        candidate.configuration_generation = current_configuration;
        match &mut candidate.product {
            LayoutJobProduct::RegionalHardLines(region)
            | LayoutJobProduct::PartialViewport(region) => {
                region.rebind_configuration(current_configuration)
            }
        }
    }
    if candidate.configuration_generation != current_configuration {
        return Err(LayoutJobInstallRejection::StaleConfiguration {
            expected: current_configuration,
            actual: candidate.configuration_generation,
        });
    }
    if candidate.measurement_environment_id != target.measurement_environment_id {
        return Err(LayoutJobInstallRejection::WrongMeasurementEnvironment {
            expected: target.measurement_environment_id,
            actual: candidate.measurement_environment_id,
        });
    }
    if candidate.metrics_generation != target.metrics_generation {
        return Err(LayoutJobInstallRejection::StaleMetrics {
            expected: target.metrics_generation,
            actual: candidate.metrics_generation,
        });
    }
    if let Some(installed) = view.last_installed_layout_job().filter(|_| !cache_only) {
        if candidate.job_id <= installed {
            return Err(LayoutJobInstallRejection::Superseded {
                installed,
                candidate: candidate.job_id,
            });
        }
    }
    if !cache_only && view.active_layout_job() != Some(candidate.job_id) {
        return Err(LayoutJobInstallRejection::NotCurrentJob {
            expected: view.active_layout_job(),
            actual: candidate.job_id,
        });
    }
    let region = match &candidate.product {
        LayoutJobProduct::RegionalHardLines(region) | LayoutJobProduct::PartialViewport(region) => {
            region
        }
    };
    if !region.covers_horizontal_viewport(view.viewport_left(), view.width()) {
        return Err(LayoutJobInstallRejection::OutsideHorizontalCoverage);
    }

    let job_id = candidate.job_id;
    let requested_viewport_top = match &candidate.requested_region {
        LayoutJobRegion::Viewport(region) => Some(region.viewport_top()),
        LayoutJobRegion::HardLines(_) => None,
    };
    let layout_revision = match candidate.product {
        LayoutJobProduct::RegionalHardLines(region) if cache_only => view
            .cache_layout_job_region(region)
            .map_err(LayoutJobInstallRejection::Layout)?,
        LayoutJobProduct::RegionalHardLines(region) => view
            .publish_layout_job_region(job_id, region)
            .map_err(LayoutJobInstallRejection::Layout)?,
        LayoutJobProduct::PartialViewport(region) => view
            .publish_layout_job_viewport(
                job_id,
                region,
                requested_viewport_top.expect("a viewport product has a viewport request"),
            )
            .map_err(LayoutJobInstallRejection::Layout)?,
    };
    if !view
        .indent_index
        .as_ref()
        .zip(candidate.indent_index.as_ref())
        .is_some_and(|(current, candidate)| current.has_longer_compatible_prefix(candidate))
    {
        view.indent_index = candidate.indent_index;
    }
    Ok(InstalledLayoutJob {
        job_id,
        layout_revision,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayoutJobError {
    Cancelled,
    CancellationTokenAlreadyRegistered,
    CancellationTokenAlreadyActive {
        job_id: LayoutJobId,
    },
    InvalidRegion(&'static str),
    InvalidLongLineCheckpoint(&'static str),
    RegionOutsideDocument {
        hard_line_count: usize,
    },
    InvalidDocumentLineIndex {
        hard_line: usize,
    },
    NonMonotonicJobId {
        requested: LayoutJobId,
        newest: Option<LayoutJobId>,
    },
    WrongExecutionContext {
        required: ProviderThreading,
        actual: LayoutExecutionContext,
    },
    ProviderThreadingChanged {
        expected: ProviderThreading,
        actual: ProviderThreading,
    },
    WrongMeasurementEnvironment {
        expected: MeasurementEnvironmentId,
        actual: MeasurementEnvironmentId,
    },
    StaleMetrics {
        expected: MetricsGeneration,
        actual: MetricsGeneration,
    },
    DocumentStyle(DocumentStyleError),
    FormattedText(FormattedTextError),
    Layout(LayoutError),
}

impl From<DocumentStyleError> for LayoutJobError {
    fn from(value: DocumentStyleError) -> Self {
        Self::DocumentStyle(value)
    }
}

impl From<FormattedTextError> for LayoutJobError {
    fn from(value: FormattedTextError) -> Self {
        Self::FormattedText(value)
    }
}

impl From<LayoutError> for LayoutJobError {
    fn from(value: LayoutError) -> Self {
        Self::Layout(value)
    }
}

#[cfg(test)]
mod tests;
