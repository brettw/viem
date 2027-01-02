//! Wrap shaped text, position its rows and record exact continuation state.
use super::*;

struct WrappedLine {
    clusters: Vec<ShapedCluster>,
    empty_metrics: TextMetrics,
    tab_units: BTreeMap<usize, f32>,
    first: ParagraphRowBox,
    continuation: ParagraphRowBox,
    right_to_left: bool,
    ranges: Vec<Range<usize>>,
    break_state: WrapBreakState,
    breaks: BTreeSet<usize>,
    code_wrap_indent: f32,
}

impl Line<'_> {
    fn has_more_text(&self) -> bool {
        self.slice.work_range.end < self.slice.full_range.end
    }

    fn starting_row(&self) -> usize {
        self.slice
            .checkpoint
            .as_ref()
            .map_or(0, |c| c.completed_visual_rows)
    }

    fn whitespace_leading(&self) -> bool {
        self.slice
            .checkpoint
            .as_ref()
            .is_none_or(|c| c.whitespace_leading)
    }
}

impl<P: TextMeasurementProvider> RegionBuilder<'_, P> {
    pub(super) fn build_text_line(
        &mut self,
        line: Line<'_>,
        fragments: &[ShapedFragment],
        right_to_left: bool,
    ) -> Result<Arc<RegionalHardLineLayout>, LayoutComputationError> {
        let wrapped = self.wrap_line(&line, fragments, right_to_left)?;
        let (mut rows, bottom) = self.position_rows(&line, &wrapped)?;
        let height = self.finish_rows(&line, &mut rows, bottom, right_to_left)?;
        let range = &line.slice.work_range;
        let end = rows.last().map_or(range.end, |row| row.text_range.end);
        let text_coverage = range.start..end;
        let next_checkpoint = if line.has_more_text() {
            Some(self.continuation(&line, &wrapped, end, rows.len(), height)?)
        } else {
            None
        };
        let diagnostics = self
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic_in_range(diagnostic, &text_coverage))
            .cloned()
            .collect();
        Ok(RegionalHardLineLayout {
            layout_revision: self.layout_revision,
            hard_line_index: line.slice.hard_line_index,
            hard_line_range: line.slice.full_range.clone(),
            text_coverage,
            rows,
            height: f64::from(height),
            height_is_exact: !line.has_more_text(),
            next_checkpoint,
            diagnostics,
            render_run_policy: self.render_run_policy,
            inputs: line.inputs,
            elided: 0,
        }
        .into_retained())
    }

    fn wrap_line(
        &mut self,
        line: &Line<'_>,
        fragments: &[ShapedFragment],
        right_to_left: bool,
    ) -> Result<WrappedLine, LayoutComputationError> {
        let region = self.region;
        let view = region.view;
        let line_slice = line.slice;
        let paragraph = line.paragraph;
        let (mut clusters, empty_metrics) = flatten_line_fragments_for_slice(
            &line_slice.work_range,
            fragments,
            line.has_more_text(),
            &region.control,
        )?;
        let (_, _, tab_units) = self.engine.layout_whitespace_clusters(
            &mut clusters,
            region.text,
            region.origin,
            &view.whitespace,
            region.whitespace_unit,
            region.line_style(paragraph),
            region.style_runs,
            view.scale,
            region.document_id,
            region.document_revision,
            &region.control,
            line.whitespace_leading(),
            line_slice
                .checkpoint
                .as_ref()
                .map_or(0.0, |c| c.cumulative_advance),
        )?;
        self.engine.align_indent_clusters(
            &mut clusters,
            line_slice.full_range.start,
            view,
            &region.styles.whitespace_shaping_style,
            region.document_id,
            region.document_revision,
            &region.control,
        )?;
        let (paragraph_first_box, continuation_box) = paragraph_row_boxes(
            region.content_insets.left,
            region.usable_width,
            &paragraph.style,
            right_to_left,
            view.scale,
        );
        fit_inline_images(
            &mut clusters,
            &region.styles.inline_images,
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

        let code_wrap_indent = self.code_wrap_indent(line, &clusters)?;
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
                &region.text[region.local(&line_slice.shaping_context_range)],
                line_slice.shaping_context_range.start,
                line_slice.work_range.start,
                wrap_break_state,
                &region.control,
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
            &region.control,
        )?;
        self.work.wrapped_cluster_count = self
            .work
            .wrapped_cluster_count
            .saturating_add(clusters.len());
        self.work.maximum_wrap_checkpoint_clusters = self
            .work
            .maximum_wrap_checkpoint_clusters
            .max(clusters.len().min(CANCELLATION_CLUSTER_BATCH));

        if line.has_more_text() {
            retain_complete_rows(
                &mut row_cluster_ranges,
                &clusters,
                &breaks,
                first_row_box.width,
                continuation_box.width,
                line_slice.work_range.start,
                &region.control,
            )?;
        }
        Ok(WrappedLine {
            clusters,
            empty_metrics,
            tab_units,
            first: first_row_box,
            continuation: continuation_box,
            right_to_left,
            ranges: row_cluster_ranges,
            break_state: wrap_break_state,
            breaks,
            code_wrap_indent,
        })
    }

    fn code_wrap_indent(
        &mut self,
        line: &Line<'_>,
        clusters: &[ShapedCluster],
    ) -> Result<f32, LayoutComputationError> {
        let region = self.region;
        let view = region.view;
        if !view.wrap || !view.whitespace.format.is_code() {
            return Ok(0.);
        }
        let line_slice = line.slice;
        if let Some(checkpoint) = &line_slice.checkpoint {
            return Ok(checkpoint.code_wrap_indent);
        }
        let line_default_style = region.line_style(line.paragraph);
        let leading =
            if line.has_more_text()
                && region.text[region.local(&line_slice.work_range)]
                    .bytes()
                    .all(|byte| byte == b' ' || byte == b'\t')
            {
                let tree = line_slice.indentation_tree.as_ref().ok_or(
                    LayoutError::MalformedMeasurement(
                        "a partial Code indent requires its text snapshot",
                    ),
                )?;
                let (leading, prefix_statistics) = self.engine.code_leading_indent_from_tree(
                    tree,
                    &line_slice.full_range,
                    view,
                    region.whitespace_unit,
                    &region.styles.whitespace_shaping_style,
                    line_default_style,
                    region.style_runs,
                    region.document_id,
                    region.document_revision,
                    &region.control,
                )?;

                self.work = self.work.merged(prefix_statistics);
                leading
            } else {
                whitespace_geometry::leading_indent_advance(clusters, region.text, region.origin)
            };
        let extra = self.engine.code_wrap_extra_indent(
            line_slice.full_range.start,
            view,
            &region.styles.whitespace_shaping_style,
            line_default_style,
            region.style_runs,
            region.document_id,
            region.document_revision,
            &region.control,
        )?;

        Ok((leading + f64::from(extra)) as f32)
    }

    fn position_rows(
        &mut self,
        line: &Line<'_>,
        wrapped: &WrappedLine,
    ) -> Result<(Vec<VisualRow>, f32), LayoutComputationError> {
        let region = self.region;
        let view = region.view;
        let line_slice = line.slice;
        let hard_line_index = line_slice.hard_line_index;
        let paragraph = line.paragraph;
        let starting_row = line.starting_row();
        let right_to_left = wrapped.right_to_left;
        let (hard_line_origin, limited_origin) = block_box::editable_flow_position(
            None,
            if starts_document(hard_line_index, &paragraph.style) {
                region.content_insets.top + block_box::before(&paragraph.style) * view.scale
            } else {
                0.
            },
            view.scale,
        );
        if limited_origin && line_slice.checkpoint.is_none() {
            self.diagnostics.push(ShapingDiagnostic {
                text_range: line_slice.work_range.clone(),
                message: block_box::REVERSE_FLOW_DIAGNOSTIC.into(),
            });
        }
        let mut y = line_slice.checkpoint.as_ref().map_or_else(
            || hard_line_origin,
            |checkpoint| checkpoint.completed_height,
        );

        let row_count = wrapped.ranges.len().max(1);
        let rows_in_line = starting_row + row_count + usize::from(line.has_more_text());
        let mut rows = Vec::with_capacity(row_count);
        for relative_row in 0..row_count {
            let row_in_line = starting_row + relative_row;
            let mut row = if wrapped.clusters.is_empty() {
                empty_row(line, wrapped, y)
            } else {
                region.control.checkpoint()?;
                let cluster_range = &wrapped.ranges[relative_row];
                let mut row = position_row(
                    &wrapped.clusters[cluster_range.clone()],
                    paragraph.paragraph_id,
                    if relative_row == 0 {
                        wrapped.first
                    } else {
                        wrapped.continuation
                    },
                    &paragraph.style,
                    right_to_left,
                    wrapped.empty_metrics.height(),
                    hard_line_index,
                    line_slice.full_range.clone(),
                    relative_row,
                    row_in_line,
                    rows_in_line,
                    y,
                    region.document_id,
                    region.document_revision,
                    self.layout_revision,
                    &region.control,
                )?;
                attach_whitespace_units(&mut row, &wrapped.tab_units);
                self.work.positioned_cluster_count = self
                    .work
                    .positioned_cluster_count
                    .saturating_add(cluster_range.len());
                self.work.maximum_position_checkpoint_clusters = self
                    .work
                    .maximum_position_checkpoint_clusters
                    .max(cluster_range.len().min(CANCELLATION_CLUSTER_BATCH));

                row
            };
            if paragraph.is_first_hard_line && row_in_line == 0 {
                self.engine.decorate_list_row(
                    &mut row,
                    &paragraph.style,
                    right_to_left,
                    region.document_id,
                    region.document_revision,
                    view.default_style_is_override
                        .then_some(&view.default_style),
                    view.scale,
                    self.measurement_environment_id,
                    self.metrics_generation,
                    &region.control,
                )?;
            }
            decorate_quote_row(&mut row, &paragraph.style, view.scale);
            y += row.height();

            rows.push(row);
        }
        Ok((rows, y))
    }

    fn finish_rows(
        &mut self,
        line: &Line<'_>,
        rows: &mut [VisualRow],
        mut y: f32,
        right_to_left: bool,
    ) -> Result<f32, LayoutComputationError> {
        let region = self.region;
        let view = region.view;
        let paragraph = line.paragraph;
        let mut resolved_gap = 0.;
        if !line.has_more_text() {
            if let Some(next) = line.next {
                if starts_new_paragraph(paragraph, next) {
                    let (position, limited) = block_box::editable_flow_position(
                        rows.last().map(|row| row.y),
                        y + block_box::between(&paragraph.style, &next.style) * view.scale,
                        view.scale,
                    );
                    resolved_gap = position - y;
                    y = position;
                    if limited {
                        self.diagnostics.push(ShapingDiagnostic {
                            text_range: line.slice.work_range.clone(),
                            message: block_box::REVERSE_FLOW_DIAGNOSTIC.into(),
                        });
                    }
                }
            }
        }
        let plan = BlockDecorationPlan::new(
            &paragraph.style,
            region.content_insets.left,
            region.usable_width,
            view.scale,
            right_to_left,
        );
        for row in rows.iter_mut() {
            decorate_block_row_with(row, &paragraph.style, &plan, resolved_gap);
            self.engine.shape_alert_titles(
                row,
                &paragraph.style,
                region.document_id,
                region.document_revision,
                view.scale,
                &region.control,
            )?;
        }
        if !line.has_more_text() && line.next.is_none() {
            y = document_end_extent(
                y,
                rows.last(),
                block_box::after(&paragraph.style) * view.scale,
                region.content_insets.bottom,
            );
        }
        if !y.is_finite() || y <= 0.0 {
            return Err(LayoutError::HeightIndex(
                ViewHeightIndexError::InconsistentLayoutSnapshot(
                    "regional hard-line height must be finite and positive",
                ),
            )
            .into());
        }

        Ok(y)
    }

    fn continuation(
        &self,
        line: &Line<'_>,
        wrapped: &WrappedLine,
        end: usize,
        row_count: usize,
        height: f32,
    ) -> Result<LongLineLayoutCheckpoint, LayoutComputationError> {
        let region = self.region;
        let slice = line.slice;
        let consumed = &region.text[region.local(&(slice.work_range.start..end))];
        let mut break_state = wrapped.break_state;
        for (index, character) in consumed.chars().enumerate() {
            if index % CANCELLATION_CLUSTER_BATCH == 0 {
                region.control.checkpoint()?;
            }
            break_state.push(character);
        }
        let consumed_advance = wrapped
            .ranges
            .iter()
            .flat_map(|range| &wrapped.clusters[range.clone()])
            .map(|cluster| f64::from(cluster.advance))
            .sum::<f64>();
        Ok(LongLineLayoutCheckpoint {
            wrap_break_state: break_state,
            code_wrap_indent: wrapped.code_wrap_indent,
            whitespace_leading: line.whitespace_leading()
                && consumed.bytes().all(|b| b == b' ' || b == b'\t'),
            document_id: region.document_id,
            document_revision: region.document_revision,
            configuration_generation: region.view.configuration_generation,
            geometry_generation: region.view.geometry_generation,
            measurement_environment_id: self.measurement_environment_id,
            metrics_generation: self.metrics_generation,
            hard_line_index: slice.hard_line_index,
            hard_line_range: slice.full_range.clone(),
            next_text_offset: end,
            lookahead_bytes: slice.shaping_context_range.end - end,
            completed_visual_rows: line.starting_row() + row_count,
            completed_height: height,
            cumulative_advance: slice
                .checkpoint
                .as_ref()
                .map_or(0., |c| c.cumulative_advance)
                + consumed_advance,
            last_candidate_break: wrapped.breaks.contains(&end).then_some(end),
            continuation_width: wrapped.continuation.width,
            right_to_left: wrapped.right_to_left,
        })
    }
}

fn retain_complete_rows(
    row_cluster_ranges: &mut Vec<Range<usize>>,
    clusters: &[ShapedCluster],
    breaks: &BTreeSet<usize>,
    first_width: f32,
    continuation_width: f32,
    text_offset: usize,
    control: &LayoutRunControl<'_>,
) -> Result<(), LayoutComputationError> {
    // A real break at the capture edge is not enough: if this row
    // still has room, following text might fit. Publish it only
    // when the normal wrapper would stop here without lookahead.
    // Oversized first words already reach their first real break.
    if let Some(range) = row_cluster_ranges.last() {
        let available = if row_cluster_ranges.len() == 1 {
            first_width
        } else {
            continuation_width
        };
        let mut width = 0.0;
        for (index, cluster) in clusters[range.clone()].iter().enumerate() {
            if index % CANCELLATION_CLUSTER_BATCH == 0 {
                control.checkpoint()?;
            }
            width += cluster.advance;
        }
        if !breaks.contains(&clusters[range.end - 1].text_range.end) || width < available {
            row_cluster_ranges.pop();
        }
    }
    if row_cluster_ranges.is_empty() {
        return Err(LayoutError::LongLineSliceNeedsMoreText { text_offset }.into());
    }

    Ok(())
}

fn empty_row(line: &Line<'_>, wrapped: &WrappedLine, y: f32) -> VisualRow {
    let paragraph = line.paragraph;
    let first_row_box = wrapped.first;
    let empty_metrics = &wrapped.empty_metrics;
    let starting_row = line.starting_row();
    let line_advance = line_advance(empty_metrics.height(), paragraph.style.line_spacing);
    let x = aligned_row_x(
        first_row_box,
        0.0,
        paragraph.style.alignment,
        wrapped.right_to_left,
    );

    let caret = |affinity| PositionedCaret {
        point: CaretStop {
            text_offset: line.slice.work_range.start,
            affinity,
        },
        x,
        row_index: 0,
    };
    VisualRow {
        table_cell: None,
        table_widths_are_exact: None,
        paragraph_id: paragraph.paragraph_id,
        hard_line_index: line.slice.hard_line_index,
        fragment_index: starting_row,
        hard_line_range: line.slice.full_range.clone(),
        text_range: line.slice.work_range.clone(),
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
            caret(BoundaryAffinity::Downstream),
            caret(BoundaryAffinity::Upstream),
        ],
    }
}
