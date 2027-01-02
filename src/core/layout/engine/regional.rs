use super::*;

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
                lookahead_bytes: line_slice.shaping_context_range.end - text_coverage_end,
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
            streamed: VecDeque::new(),
            work_statistics,
            horizontal_materialization: None,
        };
        control.checkpoint()?;
        Ok(result)
    }
}
