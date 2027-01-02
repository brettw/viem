//! One regional computation. Only the job installer publishes its result.
use super::*;
use tables::TableLayoutContext;

mod rows;

struct Region<'a> {
    document_id: DocumentId,
    document_revision: Revision,
    text: &'a str,
    origin: usize,
    styles: &'a DocumentLayoutStyles,
    view: &'a LayoutJobViewConfiguration,
    control: LayoutRunControl<'a>,
    default_style: &'a ResolvedTextStyle,
    style_runs: &'a [ShapeStyleRun],
    content_insets: EdgeInsets,
    usable_width: f32,
    whitespace_unit: f32,
}

struct RegionParagraphs {
    lines: Vec<LineParagraphLayout>,
    following: Option<LineParagraphLayout>,
}

struct Line<'a> {
    slice: &'a HardLineLayoutSlice,
    paragraph: &'a LineParagraphLayout,
    next: Option<&'a LineParagraphLayout>,
    inputs: LineLayoutInputs,
}

enum LineSource<'a> {
    Cached(&'a Arc<RegionalHardLineLayout>),
    Table(&'a TableLayoutContext),
    Text {
        fragments: Range<usize>,
        right_to_left: bool,
    },
}

/// Per-fragment inputs for one call to the shaping cache. Lines refer to their
/// own range of results, so a cache hit never advances a shared cursor.
#[derive(Default)]
struct ShapeBatch {
    ranges: Vec<Range<usize>>,
    bounds: Vec<Range<usize>>,
    styles: Vec<ResolvedTextStyle>,
    directions: Vec<TextDirection>,
}

struct RegionBuilder<'a, P: TextMeasurementProvider> {
    engine: &'a mut LayoutEngine<P>,
    region: &'a Region<'a>,
    layout_revision: LayoutRevision,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
    render_run_policy: Option<RenderRunPolicy>,
    work: LayoutWorkStatistics,
    diagnostics: Vec<ShapingDiagnostic>,
}

impl<P: TextMeasurementProvider> LayoutEngine<P> {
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

        let content_insets = add_insets(view.insets, document_styles.document_insets);
        let region = Region {
            document_id,
            document_revision,
            text: region_text,
            origin: text_origin,
            styles: document_styles,
            view,
            control: LayoutRunControl::cancellable(cancellation),
            default_style: if view.default_style_is_override {
                &view.default_style
            } else {
                &document_styles.default_shaping_style
            },
            style_runs: if view.style_runs_are_override {
                &view.style_runs
            } else {
                &document_styles.shaping_runs
            },
            content_insets,
            usable_width: usable_width(view.width, content_insets),
            whitespace_unit: document_styles.whitespace_shaping_style.size * view.scale * 0.5,
        };
        let hard_lines = region.validate(
            &self.provider,
            line_slices,
            document_hard_line_count,
            document_text_len,
            following_line_range.is_some(),
        )?;
        let paragraphs = region.paragraphs(line_slices, following_line_range.as_ref())?;
        let render_run_policy = self.provider.render_run_policy();
        let mut batch = ShapeBatch::default();
        let plans = region.prepare_lines(
            self,
            line_slices,
            &paragraphs,
            render_run_policy,
            &mut batch,
        )?;
        let measurement_environment_id = self.provider.measurement_environment_id();
        let metrics_generation = self.provider.metrics_generation();
        let work = batch.statistics(line_slices);
        let shaped = batch.shape(
            self,
            &region,
            measurement_environment_id,
            metrics_generation,
        )?;
        let mut builder = RegionBuilder {
            engine: self,
            region: &region,
            layout_revision: LayoutRevision::allocate()?,
            measurement_environment_id,
            metrics_generation,
            render_run_policy,
            work,
            diagnostics: shaped
                .iter()
                .flat_map(|fragment| fragment.diagnostics.iter().cloned())
                .chain(document_styles.recovery_diagnostic.iter().cloned())
                .collect(),
        };
        let lines = builder.build_lines(plans, &shaped)?;
        builder.assemble(
            lines,
            hard_lines,
            document_hard_line_count,
            document_text_len,
            table_work_before,
        )
    }
}

impl Region<'_> {
    fn validate(
        &self,
        provider: &impl TextMeasurementProvider,
        line_slices: &[HardLineLayoutSlice],
        document_hard_line_count: usize,
        document_text_len: usize,
        has_following: bool,
    ) -> Result<Range<usize>, LayoutComputationError> {
        let region_text = self.text;
        let text_origin = self.origin;
        self.control.checkpoint()?;
        let invalid_bounds =
            LayoutError::MalformedMeasurement("regional hard-line bounds are inconsistent");
        let Some(first) = line_slices.first() else {
            return Err(invalid_bounds.into());
        };
        let first_hard_line = first.hard_line_index;
        let Some(requested_end) = first_hard_line.checked_add(line_slices.len()) else {
            return Err(invalid_bounds.into());
        };
        if requested_end > document_hard_line_count {
            return Err(invalid_bounds.into());
        }
        let regional_end = text_origin
            .checked_add(region_text.len())
            .ok_or(LayoutError::InvalidTextOffset(text_origin))?;
        if regional_end > document_text_len {
            return Err(LayoutError::InvalidTextOffset(regional_end).into());
        }
        for (index, line) in (first_hard_line..requested_end).zip(line_slices) {
            self.control.checkpoint()?;
            if line.hard_line_index != index {
                return Err(invalid_bounds.into());
            }
            self.validate_slice(provider, line, regional_end)?;
        }
        let reaches_last_line_end = line_slices
            .last()
            .is_some_and(|line| line.work_range.end == line.full_range.end);
        if ((requested_end < document_hard_line_count) && reaches_last_line_end) != has_following {
            return Err(LayoutError::MalformedMeasurement(
                "regional layout requires exactly one following-line style context",
            )
            .into());
        }

        if !self.default_style.is_valid() {
            return Err(LayoutError::InvalidStyle.into());
        }
        validate_style_runs_structure(self.style_runs)?;
        Ok(first_hard_line..requested_end)
    }

    fn validate_slice(
        &self,
        provider: &impl TextMeasurementProvider,
        line: &HardLineLayoutSlice,
        regional_end: usize,
    ) -> Result<(), LayoutError> {
        let valid_range = |range: &Range<usize>| {
            range.start >= self.origin
                && range.end <= regional_end
                && range.start <= range.end
                && self.text.is_char_boundary(range.start - self.origin)
                && self.text.is_char_boundary(range.end - self.origin)
        };
        if line.full_range.start > line.work_range.start
            || line.work_range.end > line.full_range.end
            || line.shaping_context_range.start > line.work_range.start
            || line.work_range.end > line.shaping_context_range.end
            || !valid_range(&line.work_range)
            || !valid_range(&line.shaping_context_range)
        {
            return Err(LayoutError::MalformedMeasurement(
                "regional hard-line slice is invalid",
            ));
        }
        if let Some(checkpoint) = &line.checkpoint {
            if checkpoint.document_id != self.document_id
                || checkpoint.document_revision != self.document_revision
                || checkpoint.configuration_generation != self.view.configuration_generation
                || checkpoint.measurement_environment_id != provider.measurement_environment_id()
                || checkpoint.metrics_generation != provider.metrics_generation()
                || checkpoint.hard_line_index != line.hard_line_index
                || checkpoint.hard_line_range != line.full_range
                || checkpoint.next_text_offset != line.work_range.start
                || (self.view.wrap
                    && checkpoint.last_candidate_break != Some(line.work_range.start))
                || !checkpoint.completed_height.is_finite()
                || checkpoint.completed_height < 0.0
                || !checkpoint.cumulative_advance.is_finite()
                || checkpoint.cumulative_advance < 0.0
                || !checkpoint.code_wrap_indent.is_finite()
                || checkpoint.code_wrap_indent < 0.0
            {
                return Err(LayoutError::MalformedMeasurement(
                    "long-line checkpoint does not match captured dependencies",
                ));
            }
        } else if line.work_range.start != line.full_range.start {
            return Err(LayoutError::MalformedMeasurement(
                "a partial hard line requires an exact break checkpoint",
            ));
        }

        Ok(())
    }

    fn paragraphs(
        &self,
        slices: &[HardLineLayoutSlice],
        following: Option<&Range<usize>>,
    ) -> Result<RegionParagraphs, LayoutComputationError> {
        let resolve = |range: &Range<usize>| {
            resolve_flow_line_paragraph(
                range,
                &self.styles.paragraphs,
                self.default_style,
                self.styles.table_context.as_ref(),
            )
        };
        let mut lines = Vec::with_capacity(slices.len());
        for slice in slices {
            self.control.checkpoint()?;
            lines.push(resolve(&slice.full_range)?);
        }
        self.control.checkpoint()?;
        Ok(RegionParagraphs {
            lines,
            following: following.map(resolve).transpose()?,
        })
    }

    fn local(&self, range: &Range<usize>) -> Range<usize> {
        range.start - self.origin..range.end - self.origin
    }

    fn line_style<'a>(&'a self, paragraph: &'a LineParagraphLayout) -> &'a ResolvedTextStyle {
        if self.view.default_style_is_override {
            self.default_style
        } else {
            &paragraph.style.default_shaping_style
        }
    }

    fn prepare_lines<'a>(
        &'a self,
        engine: &mut LayoutEngine<impl TextMeasurementProvider>,
        slices: &'a [HardLineLayoutSlice],
        paragraphs: &'a RegionParagraphs,
        policy: Option<RenderRunPolicy>,
        batch: &mut ShapeBatch,
    ) -> Result<Vec<(Line<'a>, LineSource<'a>)>, LayoutComputationError> {
        let mut plans = Vec::with_capacity(slices.len());
        for (i, slice) in slices.iter().enumerate() {
            let paragraph = &paragraphs.lines[i];
            let next = paragraphs
                .lines
                .get(i + 1)
                .or(paragraphs.following.as_ref());
            let mut inputs = line_layout_inputs(
                &slice.full_range,
                paragraph,
                next,
                self.style_runs,
                self.styles,
            );
            inputs.aligned_indent_width = engine
                .aligned_indent_width_for_line(
                    slice.full_range.start,
                    self.view,
                    &self.styles.whitespace_shaping_style,
                    self.document_id,
                    self.document_revision,
                    &self.control,
                )?
                .map(f64::to_bits);
            let line = Line {
                slice,
                paragraph,
                next: next.filter(|_| !ends_document(&paragraph.style)),
                inputs,
            };
            let source = self.line_source(engine, &line, policy, batch)?;
            plans.push((line, source));
        }
        Ok(plans)
    }

    fn line_source(
        &self,
        engine: &mut LayoutEngine<impl TextMeasurementProvider>,
        line: &Line<'_>,
        policy: Option<RenderRunPolicy>,
        batch: &mut ShapeBatch,
    ) -> Result<LineSource<'_>, LayoutComputationError> {
        let slice = line.slice;
        let table = self
            .styles
            .table_context
            .as_ref()
            .filter(|ctx| ctx.contains_line(&slice.full_range));
        if let Some(cached) = self
            .view
            .cached_lines
            .get(&slice.hard_line_index)
            .filter(|cached| {
                cached.render_run_policy == policy
                    && cached.hard_line_range == slice.full_range
                    && cached.text_coverage == slice.work_range
                    && slice.checkpoint.is_none()
                    && cached.inputs == line.inputs
            })
        {
            if table.is_none_or(|ctx| {
                engine.table_line_reusable(
                    ctx,
                    &slice.full_range,
                    self.document_id,
                    self.document_revision,
                    self.view,
                    cached,
                )
            }) {
                return Ok(LineSource::Cached(cached));
            }
        }
        if let Some(context) = table {
            return Ok(LineSource::Table(context));
        }
        batch.push_line(self, line)
    }
}

impl ShapeBatch {
    fn push_line<'a>(
        &mut self,
        region: &'a Region<'_>,
        line: &Line<'_>,
    ) -> Result<LineSource<'a>, LayoutComputationError> {
        let slice = line.slice;
        let context = region.local(&slice.shaping_context_range);
        let ranges = fragment_range_at_graphemes(
            region.text,
            region.local(&slice.work_range),
            &region.control,
        )?;
        let right_to_left = slice.checkpoint.as_ref().map_or_else(
            || {
                paragraph_is_right_to_left(
                    &line.paragraph.style,
                    &region.text[context.clone()],
                    slice.shaping_context_range.start,
                )
            },
            |checkpoint| checkpoint.right_to_left,
        );
        let direction = if right_to_left {
            TextDirection::RightToLeft
        } else {
            TextDirection::LeftToRight
        };
        let style = region.line_style(line.paragraph);
        let start = self.ranges.len();
        for (index, range) in ranges.into_iter().enumerate() {
            if index % MAX_CANCELLABLE_SHAPE_BATCH_FRAGMENTS == 0 {
                region.control.checkpoint()?;
            }
            self.ranges.push(range);
            self.bounds.push(context.clone());
            self.styles.push(style.clone());
            self.directions.push(direction);
        }
        Ok(LineSource::Text {
            fragments: start..self.ranges.len(),
            right_to_left,
        })
    }

    fn statistics(&self, slices: &[HardLineLayoutSlice]) -> LayoutWorkStatistics {
        LayoutWorkStatistics {
            segmented_text_bytes: slices.iter().map(|line| line.work_range.len()).sum(),
            shaping_fragment_count: self.ranges.len(),
            maximum_shaping_fragment_bytes: self.ranges.iter().map(Range::len).max().unwrap_or(0),
            ..LayoutWorkStatistics::default()
        }
    }

    fn shape(
        self,
        engine: &mut LayoutEngine<impl TextMeasurementProvider>,
        region: &Region<'_>,
        environment: MeasurementEnvironmentId,
        metrics: MetricsGeneration,
    ) -> Result<Vec<ShapedFragment>, LayoutComputationError> {
        let shaped = engine.shape_ranges_with_origin(
            region.document_id,
            region.document_revision,
            region.text,
            &self.ranges,
            &self.bounds,
            region.origin,
            region.style_runs,
            &region.styles.inline_images,
            &self.styles,
            &self.directions,
            region.view.scale,
            environment,
            metrics,
            &region.control,
        )?;
        region.control.checkpoint()?;
        check_measurements(&engine.provider, environment, metrics)?;
        Ok(shaped)
    }
}

fn check_measurements(
    provider: &impl TextMeasurementProvider,
    measurement_environment_id: MeasurementEnvironmentId,
    metrics_generation: MetricsGeneration,
) -> Result<(), LayoutError> {
    if provider.measurement_environment_id() != measurement_environment_id {
        return Err(LayoutError::MeasurementEnvironmentChangedDuringShape);
    }
    if provider.metrics_generation() != metrics_generation {
        return Err(LayoutError::MetricsChangedDuringShape);
    }

    Ok(())
}

fn diagnostic_in_range(diagnostic: &ShapingDiagnostic, range: &Range<usize>) -> bool {
    diagnostic.text_range.start < range.end && range.start < diagnostic.text_range.end
        || (diagnostic.text_range.is_empty()
            && range.start <= diagnostic.text_range.start
            && diagnostic.text_range.start <= range.end)
}

impl<P: TextMeasurementProvider> RegionBuilder<'_, P> {
    fn build_lines(
        &mut self,
        plans: Vec<(Line<'_>, LineSource<'_>)>,
        shaped: &[ShapedFragment],
    ) -> Result<Vec<Arc<RegionalHardLineLayout>>, LayoutComputationError> {
        // A maximum discovered in a later row must affect earlier rows too.
        for (line, source) in &plans {
            if let LineSource::Table(context) = source {
                self.table_rows(context, line, 0., true)?;
            }
        }
        let mut lines = Vec::with_capacity(plans.len());
        for (line, source) in plans {
            self.region.control.checkpoint()?;
            lines.push(match source {
                LineSource::Cached(cached) => {
                    self.diagnostics.extend(cached.diagnostics.iter().cloned());
                    Arc::clone(cached)
                }
                LineSource::Table(context) => self.build_table_line(context, line)?,
                LineSource::Text {
                    fragments,
                    right_to_left,
                } => self.build_text_line(line, &shaped[fragments], right_to_left)?,
            });
        }
        Ok(lines)
    }

    fn table_rows(
        &mut self,
        context: &TableLayoutContext,
        line: &Line<'_>,
        origin: f32,
        discover_only: bool,
    ) -> Result<Option<(Vec<VisualRow>, f32)>, LayoutComputationError> {
        let region = self.region;
        self.engine.table_line(
            context,
            &line.slice.full_range,
            region.document_id,
            region.document_revision,
            region.view,
            line.slice.hard_line_index,
            self.layout_revision,
            region.content_insets,
            &line.paragraph.style,
            origin,
            discover_only,
            &region.control,
        )
    }

    fn build_table_line(
        &mut self,
        context: &TableLayoutContext,
        line: Line<'_>,
    ) -> Result<Arc<RegionalHardLineLayout>, LayoutComputationError> {
        let region = self.region;
        let view = region.view;
        let content_insets = region.content_insets;
        let paragraph = line.paragraph;
        let hard_line_index = line.slice.hard_line_index;
        let origin = if starts_document(hard_line_index, &paragraph.style) {
            (content_insets.top + block_box::before(&paragraph.style) * view.scale).max(0.)
        } else {
            0.
        };

        let (mut rows, height) = self.table_rows(context, &line, origin, false)?.ok_or(
            LayoutError::MalformedMeasurement("missing table row geometry"),
        )?;
        let (height, gap) = table_line_flow_height(
            height + origin,
            &rows,
            paragraph,
            line.next,
            content_insets.bottom,
            view.scale,
        );
        if let Some(row) = rows.first_mut().filter(|row| row.table_cell.is_some()) {
            decorate_block_row(
                row,
                &paragraph.style,
                gap,
                content_insets.left,
                region.usable_width,
                view.scale,
                paragraph.style.base_direction == WritingDirection::RightToLeft,
            );
            self.engine.shape_alert_titles(
                row,
                &paragraph.style,
                region.document_id,
                region.document_revision,
                view.scale,
                &region.control,
            )?;
        }

        Ok(RegionalHardLineLayout {
            layout_revision: self.layout_revision,
            hard_line_index,
            hard_line_range: line.slice.full_range.clone(),
            text_coverage: line.slice.full_range.clone(),
            rows,
            height: f64::from(height),
            height_is_exact: true,
            next_checkpoint: None,
            diagnostics: Vec::new(),
            render_run_policy: self.render_run_policy,
            inputs: line.inputs,
            elided: 0,
        }
        .into_retained())
    }

    fn assemble(
        self,
        lines: Vec<Arc<RegionalHardLineLayout>>,
        hard_lines: Range<usize>,
        document_hard_line_count: usize,
        document_text_len: usize,
        table_work_before: (usize, usize),
    ) -> Result<RegionalLayoutSnapshot, LayoutComputationError> {
        let Self {
            engine,
            region,
            layout_revision,
            measurement_environment_id,
            metrics_generation,
            work: mut work_statistics,
            mut diagnostics,
            ..
        } = self;
        let view = region.view;
        let document_styles = region.styles;
        check_measurements(
            &engine.provider,
            measurement_environment_id,
            metrics_generation,
        )?;
        let paint_start = lines.first().expect("nonempty range").text_coverage.start;
        let paint_end = lines.last().expect("nonempty range").text_coverage.end;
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
        let coverage_ranges = lines
            .iter()
            .map(|line| line.text_coverage.clone())
            .collect::<Vec<_>>();
        let grapheme_boundaries = boundaries_in_ordered_ranges(
            logical_grapheme_boundaries(region.text, region.origin, &region.control)?,
            &coverage_ranges,
            &region.control,
        )?;

        diagnostics.retain(|diagnostic| {
            coverage_ranges
                .iter()
                .any(|range| diagnostic_in_range(diagnostic, range))
        });
        work_statistics.table_measured_cells = engine
            .table_cache
            .measured_cells
            .saturating_sub(table_work_before.0);
        work_statistics.table_measured_text_bytes = engine
            .table_cache
            .measured_text_bytes
            .saturating_sub(table_work_before.1);
        let default_row_advance = engine.default_row_advance(
            region.document_id,
            region.document_revision,
            if view.default_style_is_override {
                region.default_style
            } else {
                &document_styles.whitespace_shaping_style
            },
            document_styles.default_line_spacing,
            view.scale,
            measurement_environment_id,
            metrics_generation,
            &region.control,
        )?;
        let result = RegionalLayoutSnapshot {
            whitespace_unit: region.whitespace_unit,
            default_row_advance,
            default_font_metrics: engine.default_font_metrics.clone(),
            revision: layout_revision,
            document_id: region.document_id,
            document_revision: region.document_revision,
            configuration_generation: view.configuration_generation,
            measurement_environment_id,
            metrics_generation,
            hard_lines,
            document_hard_line_count,
            document_text_len,
            viewport_width: view.width,
            viewport_height: view.height,
            usable_width: region.usable_width,
            content_insets: region.content_insets,
            document_insets: document_styles.document_insets,
            document_style_revision: Some(document_styles.style_sheet_revision),
            canvas_background: document_styles.canvas_background,
            canvas_background_is_default: document_styles.canvas_background_is_default,
            default_paint: document_styles.default_paint.clone(),
            paint_runs,
            lines,
            diagnostics,
            grapheme_boundaries,
            streamed: VecDeque::new(),
            work_statistics,
            horizontal_materialization: None,
        };
        region.control.checkpoint()?;
        Ok(result)
    }
}
