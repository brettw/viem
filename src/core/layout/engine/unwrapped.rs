//! Streaming geometry for enormous unwrapped rows. Width and bidi summaries
//! are compact; glyphs and carets are retained only around demanded geometry.
use super::*;
use crate::document::FormattedTextTree;

#[derive(Clone, Debug)]
pub(super) struct HorizontalMaterialization {
    pub text: FormattedTextTree,
    pub rows: Vec<(usize, usize, Vec<Range<f32>>)>,
}

impl PartialEq for HorizontalMaterialization {
    fn eq(&self, other: &Self) -> bool {
        self.text.shares_root_with(&other.text) && self.rows == other.rows
    }
}

#[derive(Clone)]
struct DirectionRun {
    text: Range<usize>,
    level: u8,
    width: f64,
    left: f64,
}

#[derive(Clone)]
struct FragmentSummary {
    text: Range<usize>,
    /// The text its shaping depended on.
    context: Range<usize>,
    runs: Range<usize>,
    whitespace_leading: bool,
    whitespace_advance: f64,
    whitespace_leading_after: bool,
    /// Tab advances depend on the preceding line advance.
    has_tabs: bool,
    width: f64,
    metrics: TextMetrics,
    font_height: f32,
    leading_indent_width: f64,
    marker_width: f32,
    marker_end: Option<usize>,
}

#[derive(PartialEq)]
struct SummaryKey {
    code_wrap: bool,
    aligned_indent_width: Option<u64>,
    whitespace_style: ResolvedTextStyle,
    whitespace_basis: super::super::WhitespaceBasis,
    whitespace_tabstop: u32,
    whitespace_leading: bool,
    whitespace_advance: u64,
    text: crate::document::FormattedTextSnapshotIdentity,
    line: Range<usize>,
    context_line: Range<usize>,
    default_style: ResolvedTextStyle,
    style_runs: Vec<ShapeStyleRun>,
    inline_images: Vec<ShapeInlineImage>,
    image_max_width: u32,
    direction: TextDirection,
    marker: Option<Range<usize>>,
    scale: u32,
    environment: MeasurementEnvironmentId,
    metrics: MetricsGeneration,
    render_policy: Option<RenderRunPolicy>,
}

impl SummaryKey {
    /// Whether an earlier summary's shaping can be reused, fragment by
    /// fragment, for this key: everything but the text, the line's position
    /// and the style runs (checked per fragment) must match.
    fn reuse_compatible(&self, other: &Self) -> bool {
        self.code_wrap == other.code_wrap
            && self.aligned_indent_width == other.aligned_indent_width
            && self.whitespace_style == other.whitespace_style
            && self.whitespace_basis == other.whitespace_basis
            && self.whitespace_tabstop == other.whitespace_tabstop
            && self.whitespace_leading == other.whitespace_leading
            && self.whitespace_advance == other.whitespace_advance
            && self.line == self.context_line
            && other.line == other.context_line
            && self.default_style == other.default_style
            && self.inline_images.is_empty()
            && other.inline_images.is_empty()
            && self.image_max_width == other.image_max_width
            && self.direction == other.direction
            && self.marker.is_none()
            && other.marker.is_none()
            && self.scale == other.scale
            && self.environment == other.environment
            && self.metrics == other.metrics
            && self.render_policy == other.render_policy
    }
}

/// An earlier summary of the same line and the text change since it.
struct IncrementalBase {
    summary: Arc<LineSummary>,
    style_runs: Vec<ShapeStyleRun>,
    /// The changed bytes in the earlier and current text, if any changed.
    change: Option<(Range<usize>, Range<usize>)>,
}

/// An earlier fragment's text and shaping context in current coordinates.
struct MappedFragment {
    text: Range<usize>,
    context: Range<usize>,
    old_start: usize,
}

impl MappedFragment {
    fn shift(&self, range: &Range<usize>) -> Range<usize> {
        range.start - self.old_start + self.text.start..range.end - self.old_start + self.text.start
    }
}

impl IncrementalBase {
    /// The fragment's position in the current text when its shaping context
    /// lies entirely before or after the change.
    fn map(&self, fragment: &FragmentSummary) -> Option<MappedFragment> {
        let shift = match &self.change {
            None => 0,
            Some((old, _)) if fragment.context.end <= old.start => 0,
            Some((old, new))
                if fragment.context.start >= old.end && fragment.text.start > old.start =>
            {
                new.end as isize - old.end as isize
            }
            Some(_) => return None,
        };
        let text = fragment.text.start.checked_add_signed(shift)?
            ..fragment.text.end.checked_add_signed(shift)?;
        let context = fragment.context.start.checked_add_signed(shift)?
            ..fragment.context.end.checked_add_signed(shift)?;
        Some(MappedFragment {
            text,
            context,
            old_start: fragment.text.start,
        })
    }

    /// Whether shaping the mapped fragment now would reproduce the earlier
    /// result: the same context text and boundaries, styles and whitespace
    /// state. Leading indentation is always shaped again because its
    /// alignment depends on the whole indentation prefix.
    #[allow(clippy::too_many_arguments)]
    fn reusable(
        &self,
        old: &FragmentSummary,
        mapped: &MappedFragment,
        tree: &FormattedTextTree,
        line: &Range<usize>,
        style_runs: &[ShapeStyleRun],
        whitespace_leading: bool,
        whitespace_advance: f64,
    ) -> Result<bool, LayoutComputationError> {
        if old.whitespace_leading
            || whitespace_leading
            || (old.has_tabs && old.whitespace_advance.to_bits() != whitespace_advance.to_bits())
            || mapped.context.start < line.start
            || mapped.context.end > line.end
            || mapped.text.end > line.end
        {
            return Ok(false);
        }
        if !tree
            .is_grapheme_boundary(mapped.text.start)
            .map_err(text_error)?
            || !tree
                .is_grapheme_boundary(mapped.text.end)
                .map_err(text_error)?
            || context(tree, &mapped.text, line)? != mapped.context
        {
            return Ok(false);
        }
        Ok(clipped_style_runs(&self.style_runs, &old.context)
            .eq(clipped_style_runs(style_runs, &mapped.context)))
    }
}

/// Style runs that intersect a range, relative to its start.
fn clipped_style_runs<'a>(
    runs: &'a [ShapeStyleRun],
    range: &Range<usize>,
) -> impl Iterator<Item = (Range<usize>, &'a ResolvedTextStyle)> + 'a {
    let range = range.clone();
    let first = runs.partition_point(|run| run.text_range.end <= range.start);
    runs[first..]
        .iter()
        .take_while(move |run| run.text_range.start < range.end)
        .map(move |run| {
            (
                run.text_range.start.max(range.start) - range.start
                    ..run.text_range.end.min(range.end) - range.start,
                &run.style,
            )
        })
}

struct LineSummary {
    whitespace_unit: f32,
    leading_indent_width: f64,
    fragments: Vec<FragmentSummary>,
    runs: Vec<DirectionRun>,
    metrics: TextMetrics,
    font_height: f32,
    width: f64,
    marker_width: f32,
    marker_end: usize,
}

#[derive(Default)]
pub(super) struct UnwrappedSummaryCache {
    entries: VecDeque<(SummaryKey, Arc<LineSummary>, usize)>,
    bytes: usize,
    /// The texts of the two most recent snapshots summarized, so that a
    /// summary of either can seed an incremental one after an edit. Two
    /// cover every line laid out in the same pass after the edit; older
    /// snapshots' text is not retained.
    recent_trees: VecDeque<FormattedTextTree>,
}

impl UnwrappedSummaryCache {
    pub fn clear(&mut self) {
        self.entries = VecDeque::new();
        self.bytes = 0;
        self.recent_trees = VecDeque::new();
    }

    /// The most recent compatible summary of the same line in a retained
    /// snapshot, with the text change since then.
    fn incremental_base(
        &self,
        key: &SummaryKey,
        tree: &FormattedTextTree,
    ) -> Option<IncrementalBase> {
        self.entries.iter().rev().find_map(|(cached, summary, _)| {
            if !cached.reuse_compatible(key) {
                return None;
            }
            let old_tree = self
                .recent_trees
                .iter()
                .find(|old| old.snapshot_identity() == cached.text)?;
            let change = old_tree.changed_extent(tree);
            let map = |offset: usize| match &change {
                None => Some(offset),
                Some((old, _)) if offset <= old.start => Some(offset),
                Some((old, new)) if offset >= old.end => (offset - old.end).checked_add(new.end),
                Some(_) => None,
            };
            // The earlier line must be this line: the change may lie inside
            // it but not across either end.
            let start = map(cached.line.start)?;
            let end = match &change {
                Some((old, new))
                    if cached.line.end == old.end && old.start >= cached.line.start =>
                {
                    new.end
                }
                _ => map(cached.line.end)?,
            };
            (start == key.line.start && end == key.line.end).then(|| IncrementalBase {
                summary: Arc::clone(summary),
                style_runs: cached.style_runs.clone(),
                change,
            })
        })
    }

    fn get(&mut self, key: &SummaryKey) -> Option<Arc<LineSummary>> {
        let index = self
            .entries
            .iter()
            .position(|(cached, _, _)| cached == key)?;
        let entry = self.entries.remove(index)?;
        let summary = Arc::clone(&entry.1);
        self.entries.push_back(entry);
        Some(summary)
    }

    fn insert(&mut self, key: SummaryKey, summary: Arc<LineSummary>, tree: &FormattedTextTree) {
        if !self
            .recent_trees
            .iter()
            .any(|recent| recent.shares_root_with(tree))
        {
            if self.recent_trees.len() == 2 {
                self.recent_trees.pop_front();
            }
            self.recent_trees.push_back(tree.clone());
        }
        const MAX_BYTES: usize = 8 * 1024 * 1024;
        const MAX_ENTRIES: usize = 32;
        fn style_bytes(style: &ResolvedTextStyle) -> usize {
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
        let bytes = std::mem::size_of::<(SummaryKey, Arc<LineSummary>, usize)>()
            + std::mem::size_of::<LineSummary>()
            + 2 * std::mem::size_of::<usize>()
            + key.text.retained_identity_bytes()
            + summary.fragments.capacity() * std::mem::size_of::<FragmentSummary>()
            + summary.runs.capacity() * std::mem::size_of::<DirectionRun>()
            + key.style_runs.capacity() * std::mem::size_of::<ShapeStyleRun>()
            + key.inline_images.capacity() * std::mem::size_of::<ShapeInlineImage>()
            + key
                .inline_images
                .iter()
                .map(|image| image.destination.capacity())
                .sum::<usize>()
            + key
                .style_runs
                .iter()
                .map(|run| style_bytes(&run.style))
                .sum::<usize>()
            + style_bytes(&key.default_style)
            + style_bytes(&key.whitespace_style);
        if bytes > MAX_BYTES {
            return;
        }
        while self.entries.len() >= MAX_ENTRIES || self.bytes > MAX_BYTES - bytes {
            if let Some((_, _, removed)) = self.entries.pop_front() {
                self.bytes -= removed;
            }
        }
        self.bytes += bytes;
        self.entries.push_back((key, summary, bytes));
    }
}

fn text_error(error: crate::document::FormattedTextError) -> LayoutComputationError {
    LayoutError::DocumentStyle(DocumentStyleError::TextStorage(error)).into()
}

fn next_break(
    tree: &FormattedTextTree,
    range: Range<usize>,
    state: &mut WrapBreakState,
    cancellation: &dyn LayoutCancellationProbe,
) -> Result<usize, LayoutComputationError> {
    super::super::line_breaks::first_line_break(tree, range, state, cancellation).map_err(|error| {
        match error {
            super::super::jobs::LayoutJobError::Cancelled => LayoutComputationError::Cancelled,
            super::super::jobs::LayoutJobError::FormattedText(error) => text_error(error),
            _ => LayoutError::MalformedMeasurement("streamed line-break range is invalid").into(),
        }
    })
}

fn chunk_end(
    tree: &FormattedTextTree,
    start: usize,
    end: usize,
) -> Result<usize, LayoutComputationError> {
    bounded_end(tree, start, end, MAX_SHAPE_FRAGMENT_BYTES)
}

fn bounded_end(
    tree: &FormattedTextTree,
    start: usize,
    end: usize,
    limit: usize,
) -> Result<usize, LayoutComputationError> {
    let mut target = start.saturating_add(limit).min(end);
    if target == end {
        return Ok(end);
    }
    while target > start && !tree.is_char_boundary(target).map_err(text_error)? {
        target -= 1;
    }
    if tree.is_grapheme_boundary(target).map_err(text_error)? {
        return Ok(target);
    }
    let previous = tree
        .previous_grapheme_boundary(target)
        .map_err(text_error)?
        .unwrap_or(start);
    if previous > start {
        return Ok(previous);
    }
    tree.next_grapheme_boundary(start)
        .map_err(text_error)?
        .ok_or_else(|| LayoutError::MalformedMeasurement("unwrapped chunk cannot advance").into())
}

fn context(
    tree: &FormattedTextTree,
    text: &Range<usize>,
    line: &Range<usize>,
) -> Result<Range<usize>, LayoutComputationError> {
    let mut start = text.start;
    while start > line.start && text.start - start < SHAPING_CONTEXT_BYTES {
        start = tree
            .previous_grapheme_boundary(start)
            .map_err(text_error)?
            .unwrap_or(line.start)
            .max(line.start);
    }
    let mut end = text.end;
    while end < line.end && end - text.end < SHAPING_CONTEXT_BYTES {
        end = tree
            .next_grapheme_boundary(end)
            .map_err(text_error)?
            .unwrap_or(line.end)
            .min(line.end);
    }
    Ok(start..end)
}

fn base_direction(
    tree: &FormattedTextTree,
    range: Range<usize>,
    style: &ParagraphLayoutStyle,
    control: &LayoutRunControl<'_>,
) -> Result<bool, LayoutComputationError> {
    use unicode_bidi::BidiClass;
    match style.base_direction {
        WritingDirection::LeftToRight => return Ok(false),
        WritingDirection::RightToLeft => return Ok(true),
        WritingDirection::Natural => {}
    }
    let mut at = style
        .list_marker_range
        .as_ref()
        .map_or(range.start, |marker| marker.end.max(range.start))
        .min(range.end);
    let mut isolates = 0usize;
    while at < range.end {
        control.checkpoint()?;
        let bytes = tree.byte_chunk_at(at);
        let bytes = &bytes[..bytes.len().min(range.end - at)];
        let text = std::str::from_utf8(bytes)
            .map_err(|_| LayoutError::MalformedMeasurement("text leaf is not UTF-8"))?;
        for character in text.chars() {
            match unicode_bidi::bidi_class(character) {
                BidiClass::LRI | BidiClass::RLI | BidiClass::FSI => isolates += 1,
                BidiClass::PDI => isolates = isolates.saturating_sub(1),
                BidiClass::L if isolates == 0 => return Ok(false),
                BidiClass::R | BidiClass::AL if isolates == 0 => return Ok(true),
                _ => {}
            }
        }
        at += bytes.len();
    }
    Ok(false)
}

fn run_order(runs: &[DirectionRun]) -> Vec<usize> {
    let mut order: Vec<_> = (0..runs.len()).collect();
    let Some(lowest) = runs
        .iter()
        .map(|run| run.level)
        .filter(|level| level % 2 != 0)
        .min()
    else {
        return order;
    };
    let highest = runs.iter().map(|run| run.level).max().unwrap_or(0);
    for level in (lowest..=highest).rev() {
        let mut at = 0;
        while at < order.len() {
            while at < order.len() && runs[order[at]].level < level {
                at += 1;
            }
            let start = at;
            while at < order.len() && runs[order[at]].level >= level {
                at += 1;
            }
            order[start..at].reverse();
        }
    }
    order
}

fn intersects(bands: &[Range<f32>], left: f64, right: f64) -> bool {
    bands
        .iter()
        .any(|band| left <= f64::from(band.end) && f64::from(band.start) <= right)
}

fn merge_bands(mut bands: Vec<Range<f32>>) -> Vec<Range<f32>> {
    bands.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut result: Vec<Range<f32>> = Vec::new();
    for band in bands {
        if let Some(last) = result.last_mut().filter(|last| band.start <= last.end) {
            last.end = last.end.max(band.end);
        } else {
            result.push(band);
        }
    }
    result
}

/// Retain the bounded shaping input until whitespace and indentation
/// measurements finish. A ligature can extend into the following context.
pub(super) struct FragmentText {
    text: String,
    context: Range<usize>,
}

impl FragmentText {
    pub(super) fn slice(&self, range: Range<usize>) -> Result<&str, LayoutError> {
        self.text
            .get(range.start - self.context.start..range.end - self.context.start)
            .ok_or(LayoutError::MalformedMeasurement(
                "cluster exceeds its shaping context",
            ))
    }
}

impl<P: TextMeasurementProvider> LayoutEngine<P> {
    #[allow(clippy::too_many_arguments)]
    fn layout_wrapped_tree_line(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        tree: &FormattedTextTree,
        full_range: &Range<usize>,
        hard_line_index: usize,
        document_hard_line_count: usize,
        following: Option<Range<usize>>,
        styles: &DocumentLayoutStyles,
        view: &LayoutJobViewConfiguration,
        desired_top: f32,
        cancellation: &dyn LayoutCancellationProbe,
    ) -> Result<RegionalLayoutSnapshot, LayoutComputationError> {
        let mut streamed = VecDeque::new();
        let mut retained_rows = Vec::new();
        let mut horizontal_rows = Vec::new();
        let mut statistics = LayoutWorkStatistics::default();
        let mut diagnostics: Vec<_> = styles.recovery_diagnostic.iter().cloned().collect();
        let mut wanted_top = (desired_top - view.height).max(0.0);
        let mut wanted_bottom = desired_top + view.height * 2.0;
        let focus = view
            .horizontal_focus_offset
            .filter(|offset| full_range.start <= *offset && *offset <= full_range.end);
        // The viewport needs an extra screen above it. A focus at the
        // seam may need its upstream row as well. Never skip either band.
        let mut checkpoint = view
            .wrap_checkpoints
            .iter()
            .rev()
            .find(|checkpoint| {
                checkpoint.hard_line_index == hard_line_index
                    && checkpoint.hard_line_range == *full_range
                    && checkpoint.completed_height <= wanted_top
                    && focus.is_none_or(|at| checkpoint.next_text_offset < at)
            })
            .cloned();
        loop {
            if cancellation.is_cancelled() {
                return Err(LayoutComputationError::Cancelled);
            }
            let start = checkpoint
                .as_ref()
                .map_or(full_range.start, |checkpoint| checkpoint.next_text_offset);
            let mut break_state = checkpoint.as_ref().map_or_else(
                || WrapBreakState::new(view.whitespace.format.is_code()),
                |checkpoint| checkpoint.wrap_break_state,
            );
            let first_break =
                next_break(tree, start..full_range.end, &mut break_state, cancellation)?;
            let end = bounded_end(
                tree,
                start,
                full_range.end,
                super::super::jobs::MAX_LONG_LINE_LAYOUT_SLICE_BYTES,
            )?
            .max(first_break);
            let slice = HardLineLayoutSlice {
                full_range: full_range.clone(),
                work_range: start..end,
                shaping_context_range: context(tree, &(start..end), full_range)?,
                hard_line_index,
                indentation_tree: (checkpoint.is_none()
                    && view.wrap
                    && view.whitespace.format.is_code())
                .then(|| tree.clone()),
                checkpoint,
            };
            let mut part = if end - start > super::super::jobs::MAX_LONG_LINE_LAYOUT_SLICE_BYTES
                && first_break == end
            {
                self.layout_overflow_slice_cancellable(
                    document_id,
                    document_revision,
                    tree,
                    &slice,
                    document_hard_line_count,
                    following.clone(),
                    styles,
                    view,
                    cancellation,
                )?
            } else {
                let text = tree
                    .slice(slice.shaping_context_range.clone())
                    .map_err(text_error)?;
                self.layout_hard_line_slices_cancellable(
                    document_id,
                    document_revision,
                    &text,
                    slice.shaping_context_range.start,
                    std::slice::from_ref(&slice),
                    document_hard_line_count,
                    tree.byte_len(),
                    (end == full_range.end).then(|| following.clone()).flatten(),
                    styles,
                    view,
                    cancellation,
                )?
            };
            statistics = statistics.merged(part.work_statistics);
            diagnostics.extend(part.diagnostics.iter().cloned());
            let line = Arc::make_mut(&mut part.lines[0]);
            if let Some(focus_row) = focus.and_then(|focus| {
                line.rows
                    .iter()
                    .find(|row| row.text_range.start <= focus && focus <= row.text_range.end)
            }) {
                if focus_row.y >= wanted_bottom {
                    wanted_top = (focus_row.y - view.height).max(0.0);
                    wanted_bottom = focus_row.y + view.height * 2.0;
                    retained_rows.clear();
                    horizontal_rows.clear();
                }
            }
            let last = line.rows.last().cloned();
            retained_rows.extend(
                line.rows
                    .drain(..)
                    .filter(|row| row.y + row.height() > wanted_top && row.y < wanted_bottom),
            );
            if let Some(sparse) = &part.horizontal_materialization {
                horizontal_rows.extend(sparse.rows.iter().cloned());
            }
            checkpoint = line.next_checkpoint.clone();
            let focus_reached =
                focus.is_none_or(|focus| focus < line.text_coverage.end || checkpoint.is_none());
            if checkpoint.is_none() || (line.height >= f64::from(wanted_bottom) && focus_reached) {
                if retained_rows.is_empty() {
                    retained_rows.extend(last);
                }
                line.rows = retained_rows;
                line.text_coverage = line.rows.first().unwrap().text_range.start
                    ..line.rows.last().unwrap().text_range.end;
                horizontal_rows.retain(|(line_index, fragment, _)| {
                    line.rows.iter().any(|row| {
                        row.hard_line_index == *line_index && row.fragment_index == *fragment
                    })
                });
                part.horizontal_materialization = Some(HorizontalMaterialization {
                    text: tree.clone(),
                    rows: horizontal_rows,
                });
                part.grapheme_boundaries.clear();
                part.streamed = streamed;
                part.work_statistics = statistics;
                part.diagnostics = diagnostics;
                return Ok(part);
            }
            if streamed.len() == super::super::long_line_cache::MAX_CHECKPOINTS {
                streamed.pop_front();
            }
            streamed.push_back(checkpoint.as_ref().expect("continuing the line").clone());
        }
    }

    pub(super) fn shape_unwrapped_fragment(
        &mut self,
        document_id: DocumentId,
        revision: Revision,
        tree: &FormattedTextTree,
        fragment: Range<usize>,
        line: &Range<usize>,
        default_style: &ResolvedTextStyle,
        style_runs: &[ShapeStyleRun],
        inline_images: &[ShapeInlineImage],
        image_max_width: f32,
        direction: TextDirection,
        view: &LayoutJobViewConfiguration,
        control: &LayoutRunControl<'_>,
    ) -> Result<(ShapedFragment, FragmentText), LayoutComputationError> {
        let context = context(tree, &fragment, line)?;
        let text = tree.slice(context.clone()).map_err(text_error)?;
        let mut result = self.shape_ranges_with_origin(
            document_id,
            revision,
            &text,
            &[fragment.start - context.start..fragment.end - context.start],
            &[0..text.len()],
            context.start,
            style_runs,
            inline_images,
            std::slice::from_ref(default_style),
            &[direction],
            view.scale,
            self.provider.measurement_environment_id(),
            self.provider.metrics_generation(),
            control,
        )?;
        let mut fragment = result.remove(0);
        fit_inline_images(
            &mut fragment.clusters,
            inline_images,
            image_max_width,
            view.scale,
        );
        Ok((fragment, FragmentText { text, context }))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_unwrapped_viewport_cancellable(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        tree: &FormattedTextTree,
        line_ranges: &[Range<usize>],
        first_hard_line: usize,
        document_hard_line_count: usize,
        following_line_range: Option<Range<usize>>,
        styles: &DocumentLayoutStyles,
        view: &LayoutJobViewConfiguration,
        cancellation: &dyn LayoutCancellationProbe,
    ) -> Result<RegionalLayoutSnapshot, LayoutComputationError> {
        if styles
            .table_context
            .as_ref()
            .is_some_and(|context| line_ranges.iter().any(|range| context.contains_line(range)))
        {
            return self.layout_table_region_from_tree(
                document_id,
                document_revision,
                tree,
                line_ranges,
                first_hard_line,
                document_hard_line_count,
                following_line_range,
                styles,
                view,
                cancellation,
            );
        }
        self.layout_streamed_rows_cancellable(
            document_id,
            document_revision,
            tree,
            line_ranges,
            first_hard_line,
            document_hard_line_count,
            following_line_range,
            styles,
            view,
            cancellation,
            None,
        )
        .map(|(region, _)| region)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn layout_overflow_slice_cancellable(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        tree: &FormattedTextTree,
        slice: &HardLineLayoutSlice,
        document_hard_line_count: usize,
        following_line_range: Option<Range<usize>>,
        styles: &DocumentLayoutStyles,
        view: &LayoutJobViewConfiguration,
        cancellation: &dyn LayoutCancellationProbe,
    ) -> Result<RegionalLayoutSnapshot, LayoutComputationError> {
        let (mut region, code_wrap_indent) = self.layout_streamed_rows_cancellable(
            document_id,
            document_revision,
            tree,
            std::slice::from_ref(&slice.work_range),
            slice.hard_line_index,
            document_hard_line_count,
            following_line_range.clone(),
            styles,
            view,
            cancellation,
            Some(slice),
        )?;
        let extends = slice.work_range.end < slice.full_range.end;
        let row = &region.lines[0].rows[0];
        if extends && row.width < row.paragraph_content_width {
            // Byte length alone does not establish overflow. An unusually wide
            // viewport or a nearly zero-advance word can fit with following
            // content, so retain the existing exact complete-row computation.
            let mut tail = slice.clone();
            tail.work_range.end = tail.full_range.end;
            tail.shaping_context_range.end = tail.full_range.end;
            let text = tree
                .slice(tail.shaping_context_range.clone())
                .map_err(text_error)?;
            return self.layout_hard_line_slices_cancellable(
                document_id,
                document_revision,
                &text,
                tail.shaping_context_range.start,
                std::slice::from_ref(&tail),
                document_hard_line_count,
                tree.byte_len(),
                following_line_range,
                styles,
                view,
                cancellation,
            );
        }
        let starting_row = slice
            .checkpoint
            .as_ref()
            .map_or(0, |checkpoint| checkpoint.completed_visual_rows);
        let delta = slice
            .checkpoint
            .as_ref()
            .map_or(0.0, |checkpoint| checkpoint.completed_height - row.y);
        let default_style = if view.default_style_is_override {
            &view.default_style
        } else {
            &styles.default_shaping_style
        };
        let paragraph =
            resolve_line_paragraph(&slice.full_range, &styles.paragraphs, default_style);
        let right_to_left = if let Some(checkpoint) = &slice.checkpoint {
            checkpoint.right_to_left
        } else {
            base_direction(
                tree,
                slice.full_range.clone(),
                &paragraph.style,
                &LayoutRunControl::cancellable(cancellation),
            )?
        };
        let (_, continuation) = paragraph_row_boxes(
            region.content_insets.left,
            region.usable_width,
            &paragraph.style,
            right_to_left,
            view.scale,
        );
        let code_wrap_indent = code_wrap_indent.unwrap_or(0.0);
        let continuation = if view.wrap && view.whitespace.format.is_code() {
            code_continuation_box(continuation, code_wrap_indent, right_to_left)
        } else {
            continuation
        };
        let line = Arc::make_mut(&mut region.lines[0]);
        let row = &mut line.rows[0];
        translate_row_vertically(row, delta).map_err(LayoutError::from)?;
        row.hard_line_range = slice.full_range.clone();
        row.fragment_index = starting_row;
        row.wrapped_from_previous = starting_row > 0;
        row.wraps_to_next = extends;
        line.hard_line_range = slice.full_range.clone();
        line.height = if extends {
            f64::from(row.y + row.height())
        } else {
            line.height + f64::from(delta)
        };
        line.height_is_exact = !extends;
        let mut wrap_break_state = slice.checkpoint.as_ref().map_or_else(
            || WrapBreakState::new(view.whitespace.format.is_code()),
            |checkpoint| checkpoint.wrap_break_state,
        );
        if extends {
            // This slice is one indivisible overflow segment. Advance directly
            // over tree leaves, retaining no flat copy of a potentially huge word.
            let end = next_break(
                tree,
                slice.work_range.clone(),
                &mut wrap_break_state,
                cancellation,
            )?;
            debug_assert_eq!(end, slice.work_range.end);
        }
        line.next_checkpoint = extends.then(|| LongLineLayoutCheckpoint {
            wrap_break_state,
            // A soft wrap can no longer occur inside the initial whitespace.
            whitespace_leading: false,
            code_wrap_indent,
            document_id,
            document_revision,
            configuration_generation: view.configuration_generation,
            geometry_generation: view.geometry_generation,
            measurement_environment_id: region.measurement_environment_id,
            metrics_generation: region.metrics_generation,
            hard_line_index: slice.hard_line_index,
            hard_line_range: slice.full_range.clone(),
            next_text_offset: slice.work_range.end,
            lookahead_bytes: slice.shaping_context_range.end - slice.work_range.end,
            completed_visual_rows: starting_row + 1,
            completed_height: row.y + row.height(),
            cumulative_advance: slice
                .checkpoint
                .as_ref()
                .map_or(0.0, |checkpoint| checkpoint.cumulative_advance)
                + f64::from(row.width),
            last_candidate_break: Some(slice.work_range.end),
            continuation_width: continuation.width,
            right_to_left,
        });
        if let Some(sparse) = &mut region.horizontal_materialization {
            for (_, fragment, _) in &mut sparse.rows {
                *fragment = starting_row;
            }
        }
        Ok(region)
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_streamed_rows_cancellable(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        tree: &FormattedTextTree,
        line_ranges: &[Range<usize>],
        first_hard_line: usize,
        document_hard_line_count: usize,
        following_line_range: Option<Range<usize>>,
        styles: &DocumentLayoutStyles,
        view: &LayoutJobViewConfiguration,
        cancellation: &dyn LayoutCancellationProbe,
        overflow_slice: Option<&HardLineLayoutSlice>,
    ) -> Result<(RegionalLayoutSnapshot, Option<f32>), LayoutComputationError> {
        let control = LayoutRunControl::cancellable(cancellation);
        let measurement_environment_id = self.provider.measurement_environment_id();
        let metrics_generation = self.provider.metrics_generation();
        let mut whitespace_unit = styles.whitespace_shaping_style.size * view.scale * 0.5;
        let layout_revision = LayoutRevision::allocate()?;
        let default_style = if view.default_style_is_override {
            &view.default_style
        } else {
            &styles.default_shaping_style
        };
        let style_runs = if view.style_runs_are_override {
            &view.style_runs
        } else {
            &styles.shaping_runs
        };
        validate_style_runs_structure(style_runs)?;
        let content_insets = add_insets(view.insets, styles.document_insets);
        let usable_width = usable_width(view.width, content_insets);
        let mut lines: Vec<RegionalHardLineLayout> = Vec::with_capacity(line_ranges.len());
        let mut horizontal_rows = Vec::new();
        let mut diagnostics = Vec::new();
        let mut statistics = LayoutWorkStatistics::default();
        let mut overflow_code_wrap_indent = None;
        let mut streamed = VecDeque::new();
        for (line_offset, line_range) in line_ranges.iter().enumerate() {
            control.checkpoint()?;
            let hard_line_index = first_hard_line + line_offset;
            let following = line_ranges
                .get(line_offset + 1)
                .cloned()
                .or_else(|| following_line_range.clone());
            if line_range.len() <= super::super::jobs::MAX_LONG_LINE_LAYOUT_SLICE_BYTES {
                let text = tree.slice(line_range.clone()).map_err(text_error)?;
                let region = self.layout_hard_line_region_cancellable(
                    document_id,
                    document_revision,
                    &text,
                    line_range.start,
                    std::slice::from_ref(line_range),
                    hard_line_index,
                    document_hard_line_count,
                    tree.byte_len(),
                    following,
                    styles,
                    view,
                    cancellation,
                )?;
                statistics = statistics.merged(region.work_statistics);
                lines.extend(region.lines.into_iter().map(Arc::unwrap_or_clone));
                diagnostics.extend(region.diagnostics);
                continue;
            }
            // A validated continuation proves there is a wrap opportunity.
            // Avoid scanning a potentially enormous first word again.
            if view.wrap
                && overflow_slice.is_none()
                && (view
                    .wrap_checkpoints
                    .iter()
                    .any(|c| c.hard_line_index == hard_line_index)
                    || next_break(
                        tree,
                        line_range.clone(),
                        &mut WrapBreakState::new(view.whitespace.format.is_code()),
                        cancellation,
                    )? < line_range.end)
            {
                let preceding_height: f64 = lines.iter().map(|line| line.height).sum();
                let desired_top = (view.regional_viewport_top - preceding_height as f32).max(0.0);
                let mut region = self.layout_wrapped_tree_line(
                    document_id,
                    document_revision,
                    tree,
                    line_range,
                    hard_line_index,
                    document_hard_line_count,
                    following,
                    styles,
                    view,
                    desired_top,
                    cancellation,
                )?;
                statistics = statistics.merged(region.work_statistics);
                if let Some(sparse) = &region.horizontal_materialization {
                    horizontal_rows.extend(sparse.rows.iter().cloned());
                }
                streamed.append(&mut region.streamed);
                let excess = streamed
                    .len()
                    .saturating_sub(super::super::long_line_cache::MAX_CHECKPOINTS);
                streamed.drain(..excess);
                let partial = region
                    .lines
                    .last()
                    .is_some_and(|line| !line.height_is_exact);
                lines.extend(region.lines.into_iter().map(Arc::unwrap_or_clone));
                diagnostics.extend(region.diagnostics);
                if partial {
                    break;
                }
                continue;
            }
            let full_range = overflow_slice.map_or(line_range, |slice| &slice.full_range);
            let mut paragraph =
                resolve_line_paragraph(full_range, &styles.paragraphs, default_style);
            if overflow_slice.is_some_and(|slice| slice.checkpoint.is_some()) {
                paragraph.is_first_hard_line = false;
            }
            let shaping_style = if view.default_style_is_override {
                default_style
            } else {
                &paragraph.style.default_shaping_style
            };
            let right_to_left = if let Some(checkpoint) =
                overflow_slice.and_then(|slice| slice.checkpoint.as_ref())
            {
                checkpoint.right_to_left
            } else {
                base_direction(tree, full_range.clone(), &paragraph.style, &control)?
            };
            let direction = if right_to_left {
                TextDirection::RightToLeft
            } else {
                TextDirection::LeftToRight
            };
            let (_, image_box) = paragraph_row_boxes(
                content_insets.left,
                usable_width,
                &paragraph.style,
                right_to_left,
                view.scale,
            );
            let inline_images = images_for_shaping_span(&styles.inline_images, full_range).0;
            let image_max_width = if inline_images.is_empty() {
                0
            } else {
                image_box.width.to_bits()
            };
            let summary_key = SummaryKey {
                code_wrap: view.wrap && view.whitespace.format.is_code(),
                aligned_indent_width: self
                    .aligned_indent_width_for_line(
                        full_range.start,
                        view,
                        &styles.whitespace_shaping_style,
                        document_id,
                        document_revision,
                        &control,
                    )?
                    .map(f64::to_bits),
                whitespace_style: styles.whitespace_shaping_style.clone(),
                whitespace_basis: view.whitespace.basis(),
                whitespace_tabstop: view.whitespace.tabstop,
                whitespace_leading: overflow_slice
                    .and_then(|s| s.checkpoint.as_ref())
                    .is_none_or(|c| c.whitespace_leading),
                whitespace_advance: overflow_slice
                    .and_then(|s| s.checkpoint.as_ref())
                    .map_or(0.0, |c| c.cumulative_advance)
                    .to_bits(),
                text: tree.snapshot_identity(),
                line: line_range.clone(),
                context_line: full_range.clone(),
                default_style: shaping_style.clone(),
                style_runs: style_runs.to_vec(),
                inline_images,
                image_max_width,
                direction,
                marker: paragraph.style.list_marker_range.clone(),
                scale: view.scale.to_bits(),
                environment: measurement_environment_id,
                metrics: metrics_generation,
                render_policy: self.provider.render_run_policy(),
            };
            let summary = if let Some(summary) = self.unwrapped_summary_cache.get(&summary_key) {
                summary
            } else {
                // After an edit or a style change, shaping outside the
                // change's context is reused from an earlier summary of the
                // same line; only the fragments the change can affect are
                // shaped again.
                let base = if overflow_slice.is_none() {
                    self.unwrapped_summary_cache
                        .incremental_base(&summary_key, tree)
                } else {
                    None
                };
                let mut fragments: Vec<FragmentSummary> = Vec::new();
                let mut runs: Vec<DirectionRun> = Vec::new();
                let mut at = line_range.start;
                // A fragment's last cluster can extend past its text end; the
                // following fragment's clusters then start after it.
                let mut expected = at;
                let mut whitespace_leading = summary_key.whitespace_leading;
                let mut whitespace_advance = f64::from_bits(summary_key.whitespace_advance);
                let mut next_base = 0;
                let mut reused_fragments = 0;
                while at < line_range.end {
                    control.checkpoint()?;
                    let mut end = chunk_end(tree, at, line_range.end)?;
                    if let Some(base) = &base {
                        let old_fragments = &base.summary.fragments;
                        while old_fragments.get(next_base).is_some_and(|old| {
                            base.map(old).is_none_or(|mapped| mapped.text.start < at)
                        }) {
                            next_base += 1;
                        }
                        if let Some((old, mapped)) = old_fragments
                            .get(next_base)
                            .and_then(|old| Some((old, base.map(old)?)))
                        {
                            let old_runs = &base.summary.runs[old.runs.clone()];
                            if mapped.text.start == at
                                && expected == at
                                && old_runs
                                    .first()
                                    .is_some_and(|run| run.text.start == old.text.start)
                                && base.reusable(
                                    old,
                                    &mapped,
                                    tree,
                                    full_range,
                                    style_runs,
                                    whitespace_leading,
                                    whitespace_advance,
                                )?
                            {
                                expected = mapped
                                    .shift(&old_runs.last().expect("nonempty runs").text)
                                    .end;
                                let run_start = runs.len();
                                runs.extend(base.summary.runs[old.runs.clone()].iter().map(
                                    |run| DirectionRun {
                                        text: mapped.shift(&run.text),
                                        ..run.clone()
                                    },
                                ));
                                fragments.push(FragmentSummary {
                                    text: mapped.text.clone(),
                                    context: mapped.context.clone(),
                                    runs: run_start..runs.len(),
                                    whitespace_leading,
                                    whitespace_advance,
                                    marker_end: old
                                        .marker_end
                                        .map(|end| mapped.shift(&(end..end)).start),
                                    ..old.clone()
                                });
                                whitespace_leading = old.whitespace_leading_after;
                                whitespace_advance += old.width;
                                at = mapped.text.end;
                                next_base += 1;
                                reused_fragments += 1;
                                continue;
                            }
                            // End the shaped fragment where a reusable one
                            // can resume, when that boundary survives.
                            if at < mapped.text.start
                                && mapped.text.start < end
                                && tree
                                    .is_grapheme_boundary(mapped.text.start)
                                    .map_err(text_error)?
                            {
                                end = mapped.text.start;
                            }
                        }
                    }
                    let (mut fragment, input) = self.shape_unwrapped_fragment(
                        document_id,
                        document_revision,
                        tree,
                        at..end,
                        full_range,
                        shaping_style,
                        style_runs,
                        &styles.inline_images,
                        image_box.width,
                        direction,
                        view,
                        &control,
                    )?;
                    let initial_whitespace = (whitespace_leading, whitespace_advance);
                    let actual_end = fragment.clusters.last().map_or(end, |c| c.text_range.end);
                    let whitespace_text = input.slice(at..actual_end)?;
                    (whitespace_leading, whitespace_advance, _) = self.layout_whitespace_clusters(
                        &mut fragment.clusters,
                        whitespace_text,
                        at,
                        &view.whitespace,
                        whitespace_unit,
                        shaping_style,
                        style_runs,
                        view.scale,
                        document_id,
                        document_revision,
                        &control,
                        whitespace_leading,
                        whitespace_advance,
                    )?;
                    let original_advance: f64 =
                        fragment.clusters.iter().map(|c| f64::from(c.advance)).sum();
                    self.align_indent_clusters(
                        &mut fragment.clusters,
                        full_range.start,
                        view,
                        &styles.whitespace_shaping_style,
                        document_id,
                        document_revision,
                        &control,
                    )?;
                    whitespace_advance += fragment
                        .clusters
                        .iter()
                        .map(|c| f64::from(c.advance))
                        .sum::<f64>()
                        - original_advance;
                    let mut summary = FragmentSummary {
                        text: at..end,
                        context: input.context.clone(),
                        runs: runs.len()..runs.len(),
                        whitespace_leading: initial_whitespace.0,
                        whitespace_advance: initial_whitespace.1,
                        whitespace_leading_after: whitespace_leading,
                        has_tabs: whitespace_text.contains('\t'),
                        width: 0.0,
                        metrics: TextMetrics {
                            cap_height: 0.0,
                            ascent: 0.0,
                            descent: 0.0,
                            leading: 0.0,
                        },
                        font_height: fragment.default_metrics.height(),
                        leading_indent_width: 0.0,
                        marker_width: 0.0,
                        marker_end: None,
                    };
                    let mut measuring_leading_indent = initial_whitespace.0;
                    for cluster in &fragment.clusters {
                        if cluster.text_range.start != expected
                            || cluster.text_range.end > line_range.end
                        {
                            return Err(LayoutError::MalformedMeasurement(
                                "streamed fragments do not cover line",
                            )
                            .into());
                        }
                        expected = cluster.text_range.end;
                        if measuring_leading_indent {
                            let spelling = &whitespace_text
                                [cluster.text_range.start - at..cluster.text_range.end - at];
                            measuring_leading_indent =
                                spelling.bytes().all(|byte| byte == b' ' || byte == b'\t');
                            if measuring_leading_indent {
                                summary.leading_indent_width += f64::from(cluster.advance);
                            }
                        }
                        let metrics = &mut summary.metrics;
                        metrics.cap_height = metrics.cap_height.max(cluster.metrics.cap_height);
                        metrics.ascent = metrics.ascent.max(cluster.metrics.ascent);
                        metrics.descent = metrics.descent.max(cluster.metrics.descent);
                        metrics.leading = metrics.leading.max(cluster.metrics.leading);
                        summary.width += f64::from(cluster.advance);
                        if paragraph
                            .style
                            .list_marker_range
                            .as_ref()
                            .is_some_and(|marker| {
                                marker.start == line_range.start
                                    && cluster.text_range.end <= marker.end
                            })
                        {
                            summary.marker_width += cluster.advance;
                            summary.marker_end = Some(cluster.text_range.end);
                        }
                        let extends_run = runs.len() > summary.runs.start
                            && runs.last().is_some_and(|run| {
                                run.level == cluster.bidi_level
                                    && run.text.end == cluster.text_range.start
                            });
                        if extends_run {
                            let run = runs.last_mut().unwrap();
                            run.text.end = cluster.text_range.end;
                            run.width += f64::from(cluster.advance);
                        } else {
                            runs.push(DirectionRun {
                                text: cluster.text_range.clone(),
                                level: cluster.bidi_level,
                                width: f64::from(cluster.advance),
                                left: 0.0,
                            });
                        }
                    }
                    // Keep run ownership within each shaping fragment. Even a
                    // uniform multi-gigabyte line therefore has a sparse index.
                    summary.runs.end = runs.len();
                    fragments.push(summary);
                    statistics.segmented_text_bytes += end - at;
                    statistics.shaping_fragment_count += 1;
                    statistics.maximum_shaping_fragment_bytes =
                        statistics.maximum_shaping_fragment_bytes.max(end - at);
                    at = end;
                }
                if expected != line_range.end {
                    return Err(
                        LayoutError::MalformedMeasurement("streamed line is incomplete").into(),
                    );
                }
                statistics.reused_shaping_fragment_count += reused_fragments;
                let mut metrics = TextMetrics {
                    cap_height: 0.0,
                    ascent: 0.0,
                    descent: 0.0,
                    leading: 0.0,
                };
                let mut font_height = 0.0_f32;
                let mut width = 0.0f64;
                let mut leading_indent_width = 0.0;
                let mut marker_width = 0.0f32;
                let mut marker_end = line_range.start;
                for fragment in &fragments {
                    metrics.cap_height = metrics.cap_height.max(fragment.metrics.cap_height);
                    metrics.ascent = metrics.ascent.max(fragment.metrics.ascent);
                    metrics.descent = metrics.descent.max(fragment.metrics.descent);
                    metrics.leading = metrics.leading.max(fragment.metrics.leading);
                    font_height = font_height.max(fragment.font_height);
                    width += fragment.width;
                    leading_indent_width += fragment.leading_indent_width;
                    marker_width += fragment.marker_width;
                    marker_end = fragment.marker_end.unwrap_or(marker_end);
                }
                if summary_key.code_wrap
                    && fragments
                        .last()
                        .is_some_and(|fragment| fragment.whitespace_leading_after)
                    && line_range.start == full_range.start
                    && line_range.end < full_range.end
                {
                    // The first overflowing segment can end within an enormous
                    // indentation prefix. Cache the complete prefix measurement
                    // so every later row still uses the original line's margin.
                    let (complete_indent_width, prefix_statistics) = self
                        .code_leading_indent_from_tree(
                            tree,
                            full_range,
                            view,
                            whitespace_unit,
                            &styles.whitespace_shaping_style,
                            shaping_style,
                            style_runs,
                            document_id,
                            document_revision,
                            &control,
                        )?;
                    leading_indent_width = complete_indent_width;
                    statistics = statistics.merged(prefix_statistics);
                }
                let summary = Arc::new(LineSummary {
                    whitespace_unit,
                    leading_indent_width,
                    fragments,
                    runs,
                    metrics,
                    font_height,
                    width,
                    marker_width,
                    marker_end,
                });
                self.unwrapped_summary_cache
                    .insert(summary_key, Arc::clone(&summary), tree);
                summary
            };
            whitespace_unit = summary.whitespace_unit;
            let fragments = &summary.fragments;
            let mut runs = summary.runs.clone();
            let metrics = summary.metrics.clone();
            let width = summary.width;
            let marker_width = summary.marker_width;
            let marker_end = summary.marker_end;
            let (first_box, continuation_box) = paragraph_row_boxes(
                content_insets.left,
                usable_width,
                &paragraph.style,
                right_to_left,
                view.scale,
            );
            let code_wrap_indent = if view.wrap && view.whitespace.format.is_code() {
                if let Some(checkpoint) = overflow_slice.and_then(|slice| slice.checkpoint.as_ref())
                {
                    checkpoint.code_wrap_indent
                } else {
                    let extra_indent = self.code_wrap_extra_indent(
                        full_range.start,
                        view,
                        &styles.whitespace_shaping_style,
                        shaping_style,
                        style_runs,
                        document_id,
                        document_revision,
                        &control,
                    )?;
                    (summary.leading_indent_width + f64::from(extra_indent)) as f32
                }
            } else {
                0.0
            };
            if overflow_slice.is_some() {
                overflow_code_wrap_indent = Some(code_wrap_indent);
            }
            let first_box = if paragraph
                .style
                .list_marker_range
                .as_ref()
                .is_some_and(|marker| {
                    !marker.is_empty()
                        && marker.start == line_range.start
                        && marker.end == marker_end
                }) {
                if right_to_left {
                    row_box(
                        continuation_box.x,
                        continuation_box.x + continuation_box.width
                            - paragraph.style.first_line_indent
                            + marker_width,
                    )
                } else {
                    row_box(
                        continuation_box.x + paragraph.style.first_line_indent - marker_width,
                        continuation_box.x + continuation_box.width,
                    )
                }
            } else {
                first_box
            };
            let paragraph_box = if view.wrap
                && view.whitespace.format.is_code()
                && overflow_slice.is_some_and(|slice| slice.checkpoint.is_some())
            {
                code_continuation_box(continuation_box, code_wrap_indent, right_to_left)
            } else if paragraph.is_first_hard_line {
                first_box
            } else {
                continuation_box
            };
            let left = aligned_row_x(
                paragraph_box,
                width as f32,
                paragraph.style.alignment,
                right_to_left,
            );
            let mut x = f64::from(left);
            for index in run_order(&runs) {
                runs[index].left = x;
                x += runs[index].width;
            }
            let overscan = view.width.max(64.0);
            let mut bands =
                vec![(view.viewport_left - overscan)..(view.viewport_left + view.width + overscan)];
            if let Some(desired) = view.horizontal_desired_x {
                bands.push(desired - overscan..desired + overscan);
            }
            if let Some(focus) = view.horizontal_focus_offset {
                for run in runs
                    .iter()
                    .filter(|run| run.text.start <= focus && focus <= run.text.end)
                {
                    bands
                        .push(run.left as f32 - overscan..(run.left + run.width) as f32 + overscan);
                }
            }
            let bands = merge_bands(bands);
            let (y, limited_origin) = block_box::editable_flow_position(
                None,
                if starts_document(hard_line_index, &paragraph.style) {
                    content_insets.top + block_box::before(&paragraph.style) * view.scale
                } else {
                    0.0
                },
                view.scale,
            );
            if limited_origin {
                diagnostics.push(ShapingDiagnostic {
                    text_range: line_range.clone(),
                    message: block_box::REVERSE_FLOW_DIAGNOSTIC.into(),
                });
            }
            let baseline = y + metrics.ascent;
            let mut row = VisualRow {
                table_cell: None,
                table_widths_are_exact: None,
                paragraph_id: paragraph.paragraph_id,
                hard_line_index,
                fragment_index: 0,
                hard_line_range: line_range.clone(),
                text_range: line_range.clone(),
                y,
                baseline,
                ascent: metrics.ascent,
                descent: metrics.descent,
                leading: metrics.leading,
                line_advance: paragraph_row_advance(
                    &paragraph.style,
                    metrics.height(),
                    summary.font_height,
                ),
                width: width as f32,
                paragraph_content_x: paragraph_box.x,
                paragraph_content_width: paragraph_box.width,
                wrapped_from_previous: false,
                wraps_to_next: false,
                clusters: Vec::new(),
                carets: Vec::new(),
                decorations: Vec::new(),
            };
            for (fragment_index, summary) in fragments.iter().enumerate() {
                control.checkpoint()?;
                let endpoints = fragment_index == 0
                    || fragment_index + 1 == fragments.len()
                    || runs[summary.runs.clone()].iter().any(|run| {
                        run.left == f64::from(left)
                            || run.left + run.width == f64::from(left) + width
                    });
                if !endpoints
                    && !runs[summary.runs.clone()]
                        .iter()
                        .any(|run| intersects(&bands, run.left, run.left + run.width))
                {
                    continue;
                }
                let (mut fragment, input) = self.shape_unwrapped_fragment(
                    document_id,
                    document_revision,
                    tree,
                    summary.text.clone(),
                    full_range,
                    shaping_style,
                    style_runs,
                    &styles.inline_images,
                    image_box.width,
                    direction,
                    view,
                    &control,
                )?;
                let actual_end = fragment
                    .clusters
                    .last()
                    .map_or(summary.text.end, |c| c.text_range.end);
                let whitespace_text = input.slice(summary.text.start..actual_end)?;
                let (_, _, tab_units) = self.layout_whitespace_clusters(
                    &mut fragment.clusters,
                    whitespace_text,
                    summary.text.start,
                    &view.whitespace,
                    whitespace_unit,
                    shaping_style,
                    style_runs,
                    view.scale,
                    document_id,
                    document_revision,
                    &control,
                    summary.whitespace_leading,
                    summary.whitespace_advance,
                )?;
                self.align_indent_clusters(
                    &mut fragment.clusters,
                    full_range.start,
                    view,
                    &styles.whitespace_shaping_style,
                    document_id,
                    document_revision,
                    &control,
                )?;
                statistics.segmented_text_bytes += summary.text.len();
                statistics.shaping_fragment_count += 1;
                for run in &runs[summary.runs.clone()] {
                    let start = fragment
                        .clusters
                        .partition_point(|cluster| cluster.text_range.start < run.text.start);
                    let end = fragment
                        .clusters
                        .partition_point(|cluster| cluster.text_range.start < run.text.end);
                    let clusters = &fragment.clusters[start..end];
                    let mut x = run.left;
                    for offset in 0..clusters.len() {
                        let cluster = &clusters[if run.level % 2 == 0 {
                            offset
                        } else {
                            clusters.len() - offset - 1
                        }];
                        let right = x + f64::from(cluster.advance);
                        let is_endpoint = cluster.text_range.start == line_range.start
                            || cluster.text_range.end == line_range.end
                            || x == f64::from(left)
                            || right == f64::from(left) + width;
                        let ink_left = x + f64::from(cluster.ink_bounds.x);
                        let ink_right = ink_left + f64::from(cluster.ink_bounds.width);
                        if is_endpoint || intersects(&bands, x.min(ink_left), right.max(ink_right))
                        {
                            let cluster_x = x as f32;
                            row.clusters.push(PositionedCluster {
                                whitespace_unit: tab_units.get(&cluster.text_range.start).copied(),
                                text_range: cluster.text_range.clone(),
                                x: cluster_x,
                                advance: cluster.advance,
                                typographic_bounds: position_shaped_bounds(
                                    cluster.typographic_bounds,
                                    cluster_x,
                                    baseline,
                                ),
                                ink_bounds: position_shaped_bounds(
                                    cluster.ink_bounds,
                                    cluster_x,
                                    baseline,
                                ),
                                bidi_level: cluster.bidi_level,
                                fallback_font: Arc::clone(&cluster.fallback_font),
                                render_run: cluster.render_run.clone(),
                            });
                            for caret in &cluster.caret_stops {
                                row.carets.push(PositionedCaret {
                                    point: CaretStop {
                                        text_offset: caret.text_offset,
                                        affinity: caret.affinity,
                                    },
                                    x: cluster_x + caret.inline_offset,
                                    row_index: 0,
                                });
                            }
                        }
                        x = right;
                    }
                }
                diagnostics.extend(fragment.diagnostics);
            }
            row.clusters.sort_by(|a, b| {
                a.x.total_cmp(&b.x)
                    .then(a.text_range.start.cmp(&b.text_range.start))
            });
            row.carets.sort_by(|a, b| {
                a.x.total_cmp(&b.x)
                    .then(a.point.text_offset.cmp(&b.point.text_offset))
                    .then(affinity_rank(a.point.affinity).cmp(&affinity_rank(b.point.affinity)))
            });
            row.carets.dedup_by(|a, b| a.point == b.point && a.x == b.x);
            if paragraph.is_first_hard_line {
                self.decorate_list_row(
                    &mut row,
                    &paragraph.style,
                    right_to_left,
                    document_id,
                    document_revision,
                    view.default_style_is_override.then_some(default_style),
                    view.scale,
                    measurement_environment_id,
                    metrics_generation,
                    &control,
                )?;
            }
            decorate_quote_row(&mut row, &paragraph.style, view.scale);
            let mut height = row.y + row.height();
            let next = following
                .as_ref()
                .map(|range| {
                    resolve_flow_line_paragraph(
                        range,
                        &styles.paragraphs,
                        default_style,
                        styles.table_context.as_ref(),
                    )
                })
                .transpose()?
                .filter(|_| !ends_document(&paragraph.style));
            let inputs = super::line_layout_inputs(
                line_range,
                &paragraph,
                next.as_ref(),
                style_runs,
                styles,
            );
            let mut resolved_gap = 0.;
            if let Some(next) = &next {
                if starts_new_paragraph(&paragraph, next) {
                    let (position, limited) = block_box::editable_flow_position(
                        Some(y),
                        height + block_box::between(&paragraph.style, &next.style) * view.scale,
                        view.scale,
                    );
                    resolved_gap = position - height;
                    height = position;
                    if limited {
                        diagnostics.push(ShapingDiagnostic {
                            text_range: line_range.clone(),
                            message: block_box::REVERSE_FLOW_DIAGNOSTIC.into(),
                        });
                    }
                }
            }
            decorate_block_row(
                &mut row,
                &paragraph.style,
                resolved_gap,
                content_insets.left,
                usable_width,
                view.scale,
                right_to_left,
            );
            self.shape_alert_titles(
                &mut row,
                &paragraph.style,
                document_id,
                document_revision,
                view.scale,
                &control,
            )?;
            if next.is_none() {
                height = document_end_extent(
                    height,
                    Some(&row),
                    block_box::after(&paragraph.style) * view.scale,
                    content_insets.bottom,
                );
            }
            statistics.positioned_cluster_count += row.clusters.len();
            statistics.maximum_position_checkpoint_clusters = statistics
                .maximum_position_checkpoint_clusters
                .max(row.clusters.len().min(CANCELLATION_CLUSTER_BATCH));
            horizontal_rows.push((hard_line_index, 0, bands));
            lines.push(RegionalHardLineLayout {
                render_run_policy: self.provider.render_run_policy(),
                elided: 0,
                diagnostics: Vec::new(), // Sparse horizontal results are not cached.
                layout_revision,
                hard_line_index,
                hard_line_range: line_range.clone(),
                text_coverage: line_range.clone(),
                rows: vec![row],
                height: f64::from(height),
                height_is_exact: true,
                next_checkpoint: None,
                inputs,
            });
        }
        control.checkpoint()?;
        if self.provider.measurement_environment_id() != measurement_environment_id {
            return Err(LayoutError::MeasurementEnvironmentChangedDuringShape.into());
        }
        if self.provider.metrics_generation() != metrics_generation {
            return Err(LayoutError::MetricsChangedDuringShape.into());
        }
        let mut paint_runs = styles.paint_runs.clone();
        normalize_search_paint(
            &mut paint_runs,
            &styles.default_paint,
            lines
                .iter()
                .flat_map(|line| &line.rows)
                .flat_map(|row| &row.clusters)
                .map(|cluster| &cluster.text_range),
            styles.search_paint_overlay.as_ref(),
        );
        let default_row_advance = self.default_row_advance(
            document_id,
            document_revision,
            if view.default_style_is_override {
                &view.default_style
            } else {
                &styles.whitespace_shaping_style
            },
            styles.default_line_spacing,
            view.scale,
            measurement_environment_id,
            metrics_generation,
            &control,
        )?;
        Ok((
            RegionalLayoutSnapshot {
                whitespace_unit,
                default_row_advance,
                default_font_metrics: self.default_font_metrics.clone(),
                revision: layout_revision,
                document_id,
                document_revision,
                configuration_generation: view.configuration_generation,
                measurement_environment_id,
                metrics_generation,
                hard_lines: first_hard_line..first_hard_line + lines.len(),
                document_hard_line_count,
                document_text_len: tree.byte_len(),
                viewport_width: view.width,
                viewport_height: view.height,
                usable_width,
                content_insets,
                document_insets: styles.document_insets,
                document_style_revision: Some(styles.style_sheet_revision),
                canvas_background: styles.canvas_background,
                canvas_background_is_default: styles.canvas_background_is_default,
                default_paint: styles.default_paint.clone(),
                paint_runs,
                lines: lines
                    .into_iter()
                    .map(RegionalHardLineLayout::into_retained)
                    .collect(),
                diagnostics,
                grapheme_boundaries: Vec::new(),
                streamed,
                work_statistics: statistics,
                horizontal_materialization: Some(HorizontalMaterialization {
                    text: tree.clone(),
                    rows: horizontal_rows,
                }),
            },
            overflow_code_wrap_indent,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{
        compute_layout_job, inspect_layout_provider, install_layout_job, prepare_layout_job,
        LayoutCancellationToken, LayoutExecutionContext, LayoutInstallTarget, LayoutJobId,
        LayoutJobPriority, LayoutJobRegion, MockTextMeasurementProvider, ViewportLayoutRegion,
    };

    fn materialize(
        document: &Document,
        engine: &mut LayoutEngine<MockTextMeasurementProvider>,
        view: &mut ViewLayout,
        job: u64,
        focus: usize,
    ) -> LayoutWorkStatistics {
        let requirements = inspect_layout_provider(engine);
        let region = ViewportLayoutRegion::new(0..document.line_count(), 0.0, view.height())
            .unwrap()
            .with_horizontal_focus(focus, None);
        let request = prepare_layout_job(
            document,
            view,
            requirements,
            LayoutJobId(job),
            LayoutJobPriority::NewlyExposedRows,
            LayoutJobRegion::Viewport(region),
            LayoutCancellationToken::new(),
        )
        .unwrap();
        assert_eq!(request.captured_text_len(), 0);
        let candidate =
            compute_layout_job(engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
        let work = candidate.regional_snapshot().work_statistics();
        install_layout_job(
            view,
            LayoutInstallTarget {
                document_id: document.id(),
                document_revision: document.revision(),
                measurement_environment_id: requirements.measurement_environment_id,
                metrics_generation: requirements.metrics_generation,
            },
            candidate,
        )
        .unwrap();
        work
    }

    #[test]
    fn streamed_viewport_resumes_before_the_visible_band_and_matches_full_layout() {
        use crate::layout::{LongLineCheckpointCache, MAX_LONG_LINE_LAYOUT_SLICE_BYTES as SLICE};
        // Include a prefix that must stream as a single overflowing row and
        // another whose wraps depend on bidi, tabs and ligatures throughout.
        let phrase = "office\tשלום fi AV ";
        let prose = phrase.repeat(SLICE / phrase.len() + 256);
        for prefix in [prose.clone(), "x".repeat(SLICE + 1) + " "] {
            let document = Document::new(format!("{prefix}{prose}\ntail"));
            let mut reference = ViewLayout::new(360., 80.);
            LayoutEngine::new(MockTextMeasurementProvider::new())
                .relayout(&document, &mut reference)
                .unwrap();
            let reference = reference.snapshot().unwrap();
            let top = reference.rows.last().unwrap().y - 160.;
            let mut view = ViewLayout::new(360., 80.);
            let mut cache = LongLineCheckpointCache::default();
            let run = |id,
                       view: &mut ViewLayout,
                       cache: &LongLineCheckpointCache,
                       focus: Option<usize>| {
                // Each worker starts cold. Only captured checkpoints can
                // account for any reduction in work.
                let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
                let mut region = ViewportLayoutRegion::new(0..2, top, 80.).unwrap();
                if let Some(offset) = focus {
                    region = region.with_horizontal_focus(offset, None);
                }
                let mut request = prepare_layout_job(
                    &document,
                    view,
                    inspect_layout_provider(&engine),
                    LayoutJobId(id),
                    LayoutJobPriority::NewlyExposedRows,
                    LayoutJobRegion::Viewport(region),
                    LayoutCancellationToken::new(),
                )
                .unwrap();
                request.capture_wrap_checkpoints(&document, view, cache);
                let result =
                    compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool)
                        .unwrap();
                result.regional_snapshot().clone()
            };
            let cold = run(1, &mut view, &cache, None);
            assert!(!cold.streamed.is_empty());
            for checkpoint in cold.streamed.iter().cloned() {
                cache.insert(&document, &view, checkpoint);
            }
            let warm = run(2, &mut view, &cache, None);
            assert!(
                warm.work_statistics.segmented_text_bytes
                    < cold.work_statistics.segmented_text_bytes
            );
            assert_eq!(warm.lines[0].rows, cold.lines[0].rows);
            assert!(warm.lines[0].rows.len() > 1);
            for row in &warm.lines[0].rows {
                let expected = &reference.rows[row.fragment_index];
                assert_eq!(row.text_range, expected.text_range);
                assert_eq!(row.y, expected.y);
                // Installation assigns indices within each snapshot.
                let stop = |caret: &PositionedCaret| (caret.point, caret.x);
                assert!(row
                    .carets
                    .iter()
                    .map(stop)
                    .eq(expected.carets.iter().map(stop)));
                assert_eq!(row.width, expected.width);
            }
            // A demand for an earlier caret cannot skip its containing slice.
            let focused = run(3, &mut view, &cache, Some(0));
            assert_eq!(focused.streamed, cold.streamed);
            view.resize(361., 80.);
            let resized = run(4, &mut view, &cache, None);
            assert!(!resized.streamed.is_empty());
        }
    }

    #[test]
    fn horizontal_windows_match_complete_bidi_ligature_and_grapheme_geometry() {
        let text = format!(
            "{}fi AV e\u{301} שלום مرحبا 👩‍🚀 {}",
            "a".repeat(4095),
            "fi AV e\u{301} שלום مرحبا 👩‍🚀 ".repeat(2500)
        );
        assert!(text.len() > super::super::super::jobs::MAX_LONG_LINE_LAYOUT_SLICE_BYTES);
        let document = Document::new(text);
        let mut reference_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut reference_view = ViewLayout::new(320.0, 80.0);
        reference_view.set_wrap(false);
        reference_engine
            .relayout(&document, &mut reference_view)
            .unwrap();
        let reference = reference_view.snapshot().unwrap();
        let reference_row = &reference.rows[0];
        let expected: BTreeMap<_, _> = reference_row
            .clusters
            .iter()
            .map(|cluster| (cluster.text_range.start, cluster))
            .collect();
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(320.0, 80.0);
        view.set_wrap(false);
        for (job, left) in [
            0.0,
            reference_row.width / 2.0,
            (reference_row.width - 320.0).max(0.0),
        ]
        .into_iter()
        .enumerate()
        {
            view.set_viewport_left(left).unwrap();
            materialize(&document, &mut engine, &mut view, job as u64 + 1, 4096);
            let snapshot = view.snapshot().unwrap();
            let row = &snapshot.rows[0];
            assert_eq!(row.width, reference_row.width);
            assert_eq!(row.baseline, reference_row.baseline);
            assert_eq!(row.line_advance, reference_row.line_advance);
            assert!(row.clusters.len() < reference_row.clusters.len() / 4);
            for cluster in &row.clusters {
                let expected = expected[&cluster.text_range.start];
                assert_eq!(cluster.text_range, expected.text_range);
                assert!(
                    (cluster.x - expected.x).abs() <= 0.02,
                    "cluster {:?}: streamed {} reference {}",
                    cluster.text_range,
                    cluster.x,
                    expected.x
                );
                assert_eq!(cluster.advance, expected.advance);
                assert_eq!(cluster.bidi_level, expected.bidi_level);
            }
            for x in [left, left + 160.0, left + 319.0] {
                let point = LayoutPoint { x, y: row.y + 1.0 };
                let actual = snapshot.hit_test(point).unwrap();
                let expected = reference.hit_test(point).unwrap();
                assert_eq!(
                    (actual.text_offset, actual.affinity),
                    (expected.text_offset, expected.affinity)
                );
            }
            let full = TextRange::new(
                document.text_point(0).unwrap(),
                document.text_point(document.text_len()).unwrap(),
            )
            .unwrap();
            assert!(!snapshot
                .selection_rectangles(full, BoundaryAffinity::Downstream)
                .unwrap()
                .is_empty());
            // A logical endpoint within the cross-fragment fi ligature keeps
            // its original selection extent and uses containing-cluster ink.
            let geometry = snapshot
                .logical_endpoint_geometry(4096, BoundaryAffinity::Downstream)
                .unwrap();
            assert!(geometry.is_cluster_fallback);
        }
        let before = engine.provider().request_calls();
        engine
            .provider_mut()
            .set_metrics_generation(MetricsGeneration(2));
        view.resize(240.0, 100.0);
        materialize(&document, &mut engine, &mut view, 4, 4096);
        assert_eq!(
            view.snapshot().unwrap().metrics_generation,
            MetricsGeneration(2)
        );
        assert!(engine.provider().request_calls() > before);
    }

    #[test]
    fn multi_megabyte_ascii_line_retains_bounded_real_cluster_and_caret_arrays() {
        let document = Document::new("AV fi word ".repeat(200_000));
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(400.0, 100.0);
        view.set_wrap(false);
        materialize(&document, &mut engine, &mut view, 1, 1_000_000);
        let snapshot = view.snapshot().unwrap();
        assert!(snapshot.rows[0].clusters.len() < 10_000);
        assert!(snapshot.rows[0].carets.len() < 20_000);
        assert!(snapshot.grapheme_boundaries.is_empty());
        assert!(snapshot
            .logical_endpoint_geometry(1_000_000, BoundaryAffinity::Downstream)
            .is_ok());
        assert_eq!(
            snapshot.logical_endpoint_geometry(500_000, BoundaryAffinity::Downstream),
            Err(LayoutError::OutsideMaterializedCoverage)
        );
        assert!(engine.shaping_cache_statistics().estimated_bytes <= DEFAULT_SHAPE_CACHE_BYTES);
        assert!(view.regional_cached_ranges().is_empty());
    }

    #[test]
    fn wrapped_multi_megabyte_word_streams_overflow_and_reuses_only_compact_summaries() {
        let mut document = Document::new("a".repeat(2 * 1024 * 1024));
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(400.0, 100.0);
        assert!(view.wrap());
        materialize(&document, &mut engine, &mut view, 1, 0);
        let snapshot = view.snapshot().unwrap();
        assert_eq!(snapshot.rows.len(), 1);
        assert!(snapshot.rows[0].clusters.len() < 5000);
        assert!(snapshot.grapheme_boundaries.is_empty());
        let width = snapshot.rows[0].width;
        assert!(engine.unwrapped_summary_cache.bytes < 128 * 1024);
        view.set_viewport_left(width / 2.0).unwrap();
        let scrolled_work = materialize(&document, &mut engine, &mut view, 2, 0);
        assert_eq!(view.snapshot().unwrap().rows[0].width, width);
        assert!(
            scrolled_work.segmented_text_bytes < 64 * 1024,
            "horizontal scrolling must not rescan every glyph of the giant word"
        );
        document.insert(100_000, "W").unwrap();
        let edited_work = materialize(&document, &mut engine, &mut view, 3, 100_000);
        assert!(view.snapshot().unwrap().rows[0].width > width);
        assert!(edited_work.reused_shaping_fragment_count() > 0);
        assert!(
            edited_work.segmented_text_bytes < 64 * 1024,
            "an edit reshapes only the fragments around it, not the whole word"
        );
        engine.clear_caches();
        assert!(engine.unwrapped_summary_cache.entries.is_empty());
        assert!(view
            .snapshot()
            .unwrap()
            .logical_endpoint_geometry(100_000, BoundaryAffinity::Downstream)
            .is_ok());
    }

    #[test]
    fn edited_unwrapped_line_reuses_unchanged_fragments_and_matches_fresh_layout() {
        // Mixed scripts, combining marks and emoji cross fragment edges. A
        // tab moves with every edit before it, so only the prefix has tabs.
        let unit = "fi AV e\u{301} שלום مرحبا 👩\u{200d}🚀 word ";
        let mut document = Document::new("\tword ".repeat(1000) + &unit.repeat(5000));
        assert!(document.text_len() > super::super::super::jobs::MAX_LONG_LINE_LAYOUT_SLICE_BYTES);
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(320.0, 80.0);
        view.set_wrap(false);
        let len = document.text_len();
        let space_after = |document: &Document, at: usize| {
            at + document.owned_text().as_bytes()[at..]
                .iter()
                .position(|byte| *byte == b' ')
                .unwrap()
        };
        let middle = space_after(&document, len / 2);
        materialize(&document, &mut engine, &mut view, 1, middle);
        let mut job = 1;
        type Edit = fn(&Document, usize) -> (Range<usize>, &'static str);
        let edits: [Edit; 6] = [
            |_, middle| (middle..middle, "x"),
            |_, middle| (middle..middle, "שלום e\u{301}"),
            |document, middle| {
                let end = middle
                    + 40
                    + document.owned_text().as_bytes()[middle + 40..]
                        .iter()
                        .position(|byte| *byte == b' ')
                        .unwrap();
                (middle..end, "")
            },
            |_, _| (0..0, "\t"),
            |document, _| (document.text_len()..document.text_len(), " tail"),
            |_, _| (10..10, "🚀"),
        ];
        for edit in edits {
            let (range, text) = edit(&document, middle);
            let start = range.start;
            document.replace(range, text).unwrap();
            let focus = start + text.len();
            job += 1;
            let work = materialize(&document, &mut engine, &mut view, job, focus);
            assert!(
                work.reused_shaping_fragment_count() > 0,
                "edit at {start} reshaped every fragment"
            );
            let mut fresh_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
            let mut fresh_view = ViewLayout::new(320.0, 80.0);
            fresh_view.set_wrap(false);
            materialize(&document, &mut fresh_engine, &mut fresh_view, 1, focus);
            let (actual, expected) = (view.snapshot().unwrap(), fresh_view.snapshot().unwrap());
            let (actual, expected) = (&actual.rows[0], &expected.rows[0]);
            assert_eq!(actual.width, expected.width, "edit at {start}");
            assert_eq!(
                (actual.baseline, actual.line_advance),
                (expected.baseline, expected.line_advance)
            );
            assert_eq!(actual.clusters.len(), expected.clusters.len());
            for (actual, expected) in actual.clusters.iter().zip(&expected.clusters) {
                assert_eq!(actual.text_range, expected.text_range);
                assert!(
                    (actual.x - expected.x).abs() <= 0.02,
                    "edit at {start}: cluster {:?}",
                    actual.text_range
                );
                assert_eq!(
                    (actual.advance, actual.bidi_level),
                    (expected.advance, expected.bidi_level)
                );
            }
        }
    }

    #[test]
    fn wrapped_code_sparse_overflow_retains_the_original_line_margin() {
        use crate::document::{Encoding, Format};
        let text = format!(
            " \tfirst {} {} end\nfollowing",
            "a".repeat(80_000),
            "b".repeat(80_000)
        );
        let document =
            Document::from_bytes(text.into_bytes(), Encoding::Utf8, Format::Code).unwrap();
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(240.0, 240.0);
        for (job, indent) in [(1, 4), (2, 8)] {
            let options = WhitespacePresentationOptions {
                code_wrapped_line_indent: indent,
                ..Default::default()
            };
            view.set_whitespace_presentation(options, Format::Code, 2)
                .unwrap();
            let mut complete = view.clone();
            let mut reference_engine = LayoutEngine::new(MockTextMeasurementProvider::new());
            reference_engine.relayout(&document, &mut complete).unwrap();
            materialize(&document, &mut engine, &mut view, job, 0);
            let actual = view.snapshot().unwrap();
            let expected = complete.snapshot().unwrap();
            assert_eq!(actual.rows.len(), expected.rows.len());
            assert!(actual.rows.len() >= 3);
            assert!(actual.rows[1].paragraph_content_x > actual.rows[0].paragraph_content_x);
            for (actual, expected) in actual.rows.iter().zip(expected.rows.iter()) {
                assert_eq!(actual.text_range, expected.text_range);
                assert_eq!(actual.paragraph_content_x, expected.paragraph_content_x);
                assert_eq!(
                    actual.paragraph_content_width,
                    expected.paragraph_content_width
                );
                for cluster in &actual.clusters {
                    let index = expected
                        .clusters
                        .binary_search_by_key(&cluster.text_range.start, |candidate| {
                            candidate.text_range.start
                        })
                        .unwrap();
                    assert_eq!(cluster.x, expected.clusters[index].x);
                }
            }
            assert!(
                actual
                    .rows
                    .iter()
                    .map(|row| row.clusters.len())
                    .sum::<usize>()
                    < 10_000
            );
        }
    }

    #[test]
    fn sparse_worker_rejects_scroll_outside_its_horizontal_coverage_atomically() {
        let document = Document::new("word ".repeat(20_000));
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(320.0, 100.0);
        view.set_wrap(false);
        materialize(&document, &mut engine, &mut view, 1, 0);
        let requirements = inspect_layout_provider(&engine);
        let request = prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(2),
            LayoutJobPriority::Background,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(0..1, 0.0, 100.0).unwrap()),
            LayoutCancellationToken::new(),
        )
        .unwrap();
        let candidate =
            compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
        view.set_viewport_left(100_000.0).unwrap();
        let before = view.snapshot().unwrap().revision;
        assert_eq!(
            install_layout_job(
                &mut view,
                LayoutInstallTarget {
                    document_id: document.id(),
                    document_revision: document.revision(),
                    measurement_environment_id: requirements.measurement_environment_id,
                    metrics_generation: requirements.metrics_generation
                },
                candidate
            ),
            Err(crate::layout::LayoutJobInstallRejection::OutsideHorizontalCoverage)
        );
        assert_eq!(view.snapshot().unwrap().revision, before);
        assert_eq!(view.viewport_left(), 100_000.0);
    }
}
