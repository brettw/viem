use super::*;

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
    pub(super) fn rebind_revision(&mut self, revision: LayoutRevision) {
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
