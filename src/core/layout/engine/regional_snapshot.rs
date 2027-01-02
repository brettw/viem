use super::*;

impl RegionalLayoutSnapshot {
    /// A cache-only result computed before a paint-only configuration change
    /// has unchanged geometry; adopt the current configuration identity.
    pub(in crate::layout) fn rebind_configuration(&mut self, configuration: ViewConfigurationGeneration) {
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

    pub(in crate::layout) fn take_streamed_checkpoints(&mut self) -> Vec<LongLineLayoutCheckpoint> {
        std::mem::take(&mut self.streamed).into()
    }

    pub fn work_statistics(&self) -> LayoutWorkStatistics {
        self.work_statistics
    }

    /// Hidden collapsed-context lines between independently laid out
    /// neighbours: one zero-height record with no rows, sharing `template`'s
    /// identities so the regions join. Nothing is shaped, captured or cached.
    pub(crate) fn elided_run(template: &Self, lines: Range<usize>, text: Range<usize>) -> Self {
        let inputs = template
            .lines
            .last()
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
            streamed: VecDeque::new(),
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
        self.append_segment(following.clone());
    }

    pub(in crate::layout) fn append_segment(&mut self, mut next: Self) {
        next.take_prefix(self);
        *self = next;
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
        self.take_prefix(&mut preceding.clone());
    }

    // Keep the latest region's metadata, but grow the prefix's buffers.
    // Each source entry moves once, even across many alternating folds.
    fn take_prefix(&mut self, preceding: &mut Self) {
        fn join<T>(prefix: &mut Vec<T>, next: &mut Vec<T>) {
            #[cfg(test)]
            JOIN_MOVES.set(JOIN_MOVES.get() + next.len());
            prefix.append(next);
            std::mem::swap(prefix, next);
        }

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
        if let Some(mut prefix) = preceding.horizontal_materialization.take() {
            if let Some(next) = &mut self.horizontal_materialization {
                debug_assert!(next.text.shares_root_with(&prefix.text));
                join(&mut prefix.rows, &mut next.rows);
            } else {
                self.horizontal_materialization = Some(prefix);
            }
        }
        self.hard_lines.start = preceding.hard_lines.start;
        self.work_statistics = preceding.work_statistics.merged(self.work_statistics);
        if !preceding.streamed.is_empty() {
            preceding.streamed.append(&mut self.streamed);
            let excess = preceding
                .streamed
                .len()
                .saturating_sub(crate::layout::long_line_cache::MAX_CHECKPOINTS);
            preceding.streamed.drain(..excess);
            self.streamed = std::mem::take(&mut preceding.streamed);
        }
        join(&mut preceding.lines, &mut self.lines);
        join(&mut preceding.paint_runs, &mut self.paint_runs);
        join(&mut preceding.diagnostics, &mut self.diagnostics);
        let prefix = &mut preceding.grapheme_boundaries;
        if let (Some(last), Some(first)) = (prefix.last(), self.grapheme_boundaries.first()) {
            debug_assert!(last <= first);
            if last == first {
                prefix.pop();
            }
        }
        join(prefix, &mut self.grapheme_boundaries);
    }

    /// Caret stops carry no identity, so retained lines stay shared.
    pub(super) fn rebind_revision(&mut self, revision: LayoutRevision) {
        self.revision = revision;
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static JOIN_MOVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
