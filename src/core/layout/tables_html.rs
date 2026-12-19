//! HTML spans couple the dimensions of multiple rows. Retain numeric
//! measurements, never glyphs, between bounded discovery passes.
use super::*;
use crate::document::{HtmlTable, HtmlTableCell, TableVerticalAlignment as Vertical, TableWidth};

#[derive(Debug, Clone, Copy, Default)]
struct CellSize {
    width: Track,
    natural_width: f32,
    height: f32,
    ascent: f32,
    intrinsic_complete: bool,
    height_complete: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Band {
    height: f32,
    baseline: f32,
    descent: f32,
    constrained: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Grid {
    key: WidthKey,
    available: f32,
    wrap: bool,
    columns: Vec<f32>,
    bands: Vec<Band>,
    cells: Vec<CellSize>,
    width_cursor: usize,
    height_cursor: usize,
    discovery_layout: Option<LayoutRevision>,
}

fn edges(
    boxes: &TableBoxStyles<'_>,
    table: &MarkdownTable,
    cell: &HtmlTableCell,
    rtl: bool,
) -> [TableEdge; 4] {
    let style = if cell.header {
        boxes.header
    } else {
        boxes.body
    };
    let mut result = boxes.edges(style);
    let end = cell.column + cell.colspan;
    if cell.row > 0 {
        let prev = table.rows[cell.row - 1].cells[cell.column].html.as_deref();
        let previous = boxes.edges(if prev.is_some_and(|c| c.header) {
            boxes.header
        } else {
            boxes.body
        })[2];
        if previous.width >= result[0].width {
            result[0] = previous;
        }
    }
    if cell.row + cell.rowspan < table.rows.len() {
        result[2] = TableEdge::default();
    }
    let left = if rtl {
        end < table.columns.len()
    } else {
        cell.column > 0
    };
    let right = if rtl {
        cell.column > 0
    } else {
        end < table.columns.len()
    };
    if left && result[1].width >= result[3].width {
        result[3] = result[1];
    }
    if right {
        result[1] = TableEdge::default();
    }
    result
}

fn resolve_heights(bands: &mut [Band], spans: &mut [(Range<usize>, f32)]) {
    // Two constraints may share a row. Spend their common deficit once,
    // on that row, before considering the surrounding unconstrained rows.
    let mut starts = vec![0usize; bands.len() + 1];
    let mut ends = vec![0usize; bands.len() + 1];
    for (range, _) in &*spans {
        starts[range.start] += 1;
        ends[range.end] += 1;
    }
    let mut count = 0;
    for (start, end) in starts.iter_mut().zip(ends) {
        count += *start;
        count -= end;
        *start = count;
    }
    spans.sort_by_key(|(range, _)| range.len());
    for (range, wanted) in spans {
        let needed = *wanted - bands[range.clone()].iter().map(|b| b.height).sum::<f32>();
        if needed <= 0. {
            continue;
        }
        let priority = |i: usize| (!bands[i].constrained, starts[i]);
        let best = range.clone().map(priority).max().unwrap();
        let selected = range
            .clone()
            .filter(|i| priority(*i) == best)
            .collect::<Vec<_>>();
        let weight: f32 = selected.iter().map(|&i| bands[i].height).sum();
        for &i in &selected {
            let part = if weight > 0. {
                bands[i].height / weight
            } else {
                1. / selected.len() as f32
            };
            bands[i].height += part * needed;
        }
    }
}

impl Grid {
    fn assign_columns(&mut self, table: &MarkdownTable, em: f32) {
        let count = self.columns.len();
        let mut tracks = vec![Track::default(); count];
        let mut spans = Vec::new();
        for (i, m) in self.cells.iter().enumerate() {
            let column = i % count;
            let source = &table.rows[i / count].cells[column];
            let Some(cell) = source.html.as_deref().filter(|_| !source.missing) else {
                continue;
            };
            tracks[column].origin = true;
            let mut width = m.width;
            if !self.wrap {
                width.minimum = m.natural_width;
                width.preferred = width.preferred.max(width.minimum);
            }
            // Unmeasured origins must not collapse to zero at the
            // viewport edge, making the entire tail appear visible.
            if !m.intrinsic_complete && width.preferred == 0. {
                width.minimum = em;
                width.preferred = 4. * em;
            }
            if cell.colspan == 1 {
                tracks[column].include(width);
            } else {
                spans.push((column..column + cell.colspan, width));
            }
        }
        for t in &mut tracks {
            if t.pixels > 0. && t.share == 0. {
                t.preferred = t.pixels.max(t.minimum);
            }
            if t.origin && t.preferred == 0. {
                t.preferred = em;
            }
        }
        sizing::include_spans(&mut tracks, &mut spans);
        let assigned = sizing::allocate(&mut tracks, self.available, self.wrap);
        if self.wrap && self.columns != assigned {
            // Offscreen discovery can grow one column per pass. Retain the
            // heights of cells whose covered tracks have not changed.
            for (i, size) in self.cells.iter_mut().enumerate() {
                if !size.height_complete {
                    continue;
                }
                let source = &table.rows[i / count].cells[i % count];
                let Some(cell) = source
                    .html
                    .as_deref()
                    .filter(|h| !h.nowrap && !source.missing)
                else {
                    continue;
                };
                let range = cell.column..cell.column + cell.colspan;
                if self.columns[range.clone()] != assigned[range] {
                    self.height_cursor = self.height_cursor.min(i);
                    size.height_complete = false;
                }
            }
        }
        self.columns = assigned;
    }
    fn assign_heights(&mut self, table: &MarkdownTable, scale: f32, minimum: f32) {
        let mut spans = Vec::new();
        let count = self.columns.len();
        for (y, row) in table.rows.iter().enumerate() {
            let explicit =
                row.html.as_ref().and_then(|r| r.height).unwrap_or_default() as f32 * scale;
            let band = &mut self.bands[y];
            *band = Band {
                height: explicit.max(minimum),
                constrained: explicit > 0.,
                ..Band::default()
            };
            for (x, source) in row.cells.iter().enumerate() {
                let Some(cell) = source.html.as_deref().filter(|_| !source.missing) else {
                    continue;
                };
                let m = self.cells[y * count + x];
                let baseline = cell.vertical == Vertical::Baseline;
                if baseline {
                    band.baseline = band.baseline.max(m.ascent);
                }
                if cell.rowspan > 1 {
                    continue;
                }
                band.constrained |= cell.height.is_some();
                band.height = band.height.max(m.height);
                if baseline {
                    band.descent = band.descent.max(m.height - m.ascent);
                }
            }
            band.height = band.height.max(band.baseline + band.descent);
            for (x, source) in row.cells.iter().enumerate() {
                let Some(cell) = source
                    .html
                    .as_deref()
                    .filter(|c| !source.missing && c.rowspan > 1)
                else {
                    continue;
                };
                let m = self.cells[y * count + x];
                let shift = if cell.vertical == Vertical::Baseline {
                    band.baseline - m.ascent
                } else {
                    0.
                };
                spans.push((y..y + cell.rowspan, m.height + shift));
            }
        }
        resolve_heights(&mut self.bands, &mut spans);
    }
}

impl<P: TextMeasurementProvider> LayoutEngine<P> {
    pub(super) fn html_table_line(
        &mut self,
        context: &TableLayoutContext,
        table: &MarkdownTable,
        html: &HtmlTable,
        row_index: usize,
        boxes: &TableBoxStyles<'_>,
        x: f32,
        right_inset: f32,
        document: DocumentId,
        revision: Revision,
        view: &LayoutJobViewConfiguration,
        line_index: usize,
        layout_revision: LayoutRevision,
        y: f32,
        complete_columns: bool,
        discover_only: bool,
        minimum_height: f32,
        em: f32,
        control: &LayoutRunControl<'_>,
    ) -> Result<(Vec<VisualRow>, f32), LayoutComputationError> {
        let perimeter = boxes.container_edges();
        let x = x + boxes.table.margin_left * view.scale;
        let available = (view.width
            - x
            - right_inset
            - boxes.table.margin_right * view.scale
            - perimeter.left
            - perimeter.right)
            .max(0.);
        let cols = table.columns.len();
        let rows = table.rows.len();
        let total = cols * rows;
        let key = WidthKey {
            document,
            revision,
            table: table.id,
            image_max_width: if context.projection.has_inline_images_in_region(&table.range) {
                view.width.to_bits()
            } else {
                0
            },
            metrics: self.provider.metrics_generation(),
            environment: self.provider.measurement_environment_id(),
            scale: view.scale,
            style_revision: context.projection.style_sheet().revision,
            override_style: view
                .default_style_is_override
                .then(|| view.default_style.clone()),
        };
        let mut grid = self
            .table_cache
            .html
            .iter()
            .position(|g| g.key == key && g.cells.len() == total && g.columns.len() == cols)
            .and_then(|i| self.table_cache.html.remove(i))
            .map(Arc::unwrap_or_clone)
            .unwrap_or_else(|| Grid {
                key,
                available,
                wrap: view.wrap,
                columns: vec![em * 4.; cols],
                bands: vec![Band::default(); rows],
                cells: vec![CellSize::default(); total],
                width_cursor: 0,
                height_cursor: 0,
                discovery_layout: None,
            });
        let cold = grid.discovery_layout != Some(layout_revision);
        grid.discovery_layout = Some(layout_revision);
        let mut dirty = grid.available != available || grid.wrap != view.wrap;
        if grid.wrap != view.wrap {
            grid.wrap = view.wrap;
            grid.height_cursor = 0;
            for size in &mut grid.cells {
                size.height_complete = false;
            }
        }
        grid.available = available;
        let style = |cell: &HtmlTableCell| {
            if cell.header {
                boxes.header
            } else {
                boxes.body
            }
        };
        let horizontal = |cell: &HtmlTableCell| {
            let s = style(cell);
            let border = edges(boxes, table, cell, html.rtl);
            (s.padding_left + s.padding_right) * view.scale + border[1].width + border[3].width
        };
        let current = (row_index * cols)..((row_index + 1) * cols);
        let positions = |columns: &[f32]| {
            let mut offsets = Vec::with_capacity(cols + 1);
            offsets.push(0.);
            for &width in columns {
                offsets.push(offsets.last().unwrap() + width);
            }
            offsets
        };
        let origin = |track_width: f32| {
            let spare = (available - track_width).max(0.);
            x + if html.centered || boxes.table.alignment == ParagraphAlignment::Center {
                spare / 2.
            } else if boxes.table.alignment == ParagraphAlignment::End {
                spare
            } else {
                0.
            }
        };
        let left_edge = |offsets: &[f32], cell: &HtmlTableCell| {
            origin(offsets[cols])
                + perimeter.left
                + if html.rtl {
                    offsets[cols] - offsets[cell.column + cell.colspan]
                } else {
                    offsets[cell.column]
                }
        };
        let focused_column = view.horizontal_focus_offset.and_then(|at| {
            let (_, source) = table.cell_at(at)?;
            source.html.as_ref().map(|cell| cell.column)
        });
        let row_cells = &table.rows[row_index].cells;
        let first_origin = row_cells.iter().position(|source| !source.missing);
        let last_origin = row_cells.iter().rposition(|source| !source.missing);
        // Use the previous assignment to prioritize intrinsic measurements.
        // Re-evaluate against the new boundaries before shaping wrapped lines.
        let requested = |offsets: &[f32], i: usize| {
            if !current.contains(&i) {
                return false;
            }
            let source = &row_cells[i % cols];
            let Some(cell) = source.html.as_deref().filter(|_| !source.missing) else {
                return false;
            };
            let end = cell.column + cell.colspan;
            let left = left_edge(offsets, cell);
            let width = offsets[end] - offsets[cell.column];
            complete_columns
                || cols <= 16
                || Some(cell.column) == first_origin
                || Some(cell.column) == last_origin
                || focused_column.is_some_and(|col| (cell.column..end).contains(&col))
                || (left <= view.viewport_left + view.width && left + width >= view.viewport_left)
                || view
                    .horizontal_focus_offset
                    .into_iter()
                    .chain(view.horizontal_anchor_offset)
                    .any(|at| source.range.start <= at && at <= source.range.end)
        };
        let previous = positions(&grid.columns);
        let active = |i: &usize| requested(&previous, *i);
        let mut intrinsic_rows = BTreeMap::new();
        let mut budget = if cold { DISCOVERY_CELLS / 2 } else { 0 };
        for i in current
            .clone()
            .filter(active)
            .chain((grid.width_cursor..total).filter(|i| !active(i)))
        {
            if grid.cells[i].intrinsic_complete {
                continue;
            }
            if !active(&i) {
                if budget == 0 {
                    break;
                }
                budget -= 1;
            }
            control.checkpoint()?;
            let source = &table.rows[i / cols].cells[i % cols];
            let Some(cell) = source.html.as_deref().filter(|_| !source.missing) else {
                grid.cells[i].intrinsic_complete = true;
                continue;
            };
            let range = &source.range;
            let lines =
                self.shape_table_cell(context, range.clone(), document, revision, view, control)?;
            let intrinsic = self.table_cell_width(range, revision);
            let (minimum, preferred) = match intrinsic {
                Some(widths) => widths,
                None => (
                    sizing::minimum(context, &lines, control)?,
                    span_width(&lines),
                ),
            };
            let minimum = if cell.nowrap {
                preferred
            } else if cell.blocks.is_empty() {
                minimum
            } else {
                let mut width = minimum;
                for line in &lines {
                    let offset = line.text_range.start.saturating_sub(range.start);
                    let i = cell.blocks.partition_point(|b| b.range.end < offset);
                    if cell.blocks.get(i).is_some_and(|block| {
                        block.range.start <= offset
                            && block.kind == crate::document::HtmlTableBlockKind::Code
                    }) {
                        width = width.max(line.width + line.paragraph_content_x);
                    }
                }
                width
            };
            let inset = horizontal(cell);
            let mut width = Track {
                minimum: minimum.max(em) + inset,
                preferred: preferred.max(em) + inset,
                origin: true,
                ..Track::default()
            };
            match cell.width {
                Some(TableWidth::Pixels(px)) if px > 0 => {
                    width.pixels = px as f32 * view.scale;
                    width.preferred = width.pixels.max(width.minimum);
                }
                Some(TableWidth::PercentMillionths(p)) => width.share = p as f32 / 100_000_000.,
                _ => {}
            }
            grid.cells[i].natural_width = preferred.max(em) + inset;
            grid.cells[i].width = width;
            grid.cells[i].intrinsic_complete = self.table_cell_complete(range, revision);
            if current.contains(&i) && source.nested.is_some() {
                intrinsic_rows.insert(i, lines);
            }
            dirty = true;
        }
        while grid.width_cursor < total && grid.cells[grid.width_cursor].intrinsic_complete {
            grid.width_cursor += 1;
        }
        if dirty {
            grid.assign_columns(table, em);
        }
        let positions = positions(&grid.columns);
        let track_width = positions[cols];
        let x = origin(track_width);
        let left = |cell: &HtmlTableCell| left_edge(&positions, cell);
        let width =
            |cell: &HtmlTableCell| positions[cell.column + cell.colspan] - positions[cell.column];
        let active = |i: &usize| requested(&positions, *i);
        let mut measured = Vec::new();
        let mut budget = if cold {
            DISCOVERY_CELLS / 2 + budget
        } else {
            0
        };
        let mut heights_changed = dirty;
        for i in current
            .clone()
            .filter(active)
            .chain((grid.height_cursor..total).filter(|i| !active(i)))
        {
            let active = active(&i);
            if (!active || discover_only) && grid.cells[i].height_complete {
                continue;
            }
            if !active {
                if budget == 0 {
                    break;
                }
                budget -= 1;
            }
            control.checkpoint()?;
            let source = &table.rows[i / cols].cells[i % cols];
            let Some(cell) = source.html.as_deref().filter(|_| !source.missing) else {
                grid.cells[i].height_complete = true;
                continue;
            };
            let range = &source.range;
            // Only constrain cells that lost width during allocation. A
            // second wrap pass at the natural width can turn a rounding
            // difference into an entire extra line while typing.
            let assigned: f32 = grid.columns[cell.column..cell.column + cell.colspan].iter().sum();
            let inner = (assigned - horizontal(cell)).max(1.);
            let wrap = view.wrap && !cell.nowrap
                && sizing::needs_wrap(assigned, grid.cells[i].natural_width);
            let lines = if let Some(lines) = intrinsic_rows.remove(&i).filter(|_| !wrap) {
                lines
            } else if range.len() <= progress::PROGRESS_FRAGMENT {
                self.shape_table_cell_piece(
                    context,
                    range.clone(),
                    document,
                    revision,
                    view,
                    control,
                    None,
                    wrap.then_some(inner),
                )?
            } else {
                let mut lines = self.shape_table_cell(
                    context,
                    range.clone(),
                    document,
                    revision,
                    view,
                    control,
                )?;
                self.wrap_long_cell(
                    context,
                    range,
                    document,
                    revision,
                    view,
                    control,
                    wrap.then_some(inner),
                    &mut lines,
                )?;
                lines
            };
            let natural = self
                .table_cell_height(range, revision)
                .unwrap_or_else(|| cell_content_height(&lines, minimum_height));
            let s = style(cell);
            let border = edges(boxes, table, cell, html.rtl);
            let top = s.padding_top * view.scale + border[0].width;
            let height = (top + natural + s.padding_bottom * view.scale + border[2].width)
                .max(cell.height.unwrap_or_default() as f32 * view.scale);
            let ascent = top + lines.first().map_or(natural, |r| r.baseline);
            let size = &mut grid.cells[i];
            heights_changed |= height != size.height || ascent != size.ascent;
            size.height = height;
            size.ascent = ascent;
            size.height_complete =
                size.intrinsic_complete && self.table_cell_height_complete(range, revision);
            if active && !discover_only {
                measured.push((i, lines));
            }
        }
        while grid.height_cursor < total && grid.cells[grid.height_cursor].height_complete {
            grid.height_cursor += 1;
        }
        if heights_changed {
            grid.assign_heights(table, view.scale, minimum_height);
        }
        let exact = grid.height_cursor == total && grid.width_cursor == total;
        // A fully covered row has no text or caret of its own. Attach its
        // geometry to the preceding presentation line, keeping the grid's
        // physical row indices for selection, splitting and span constraints.
        let visible = |index: usize| table.rows[index].has_content_cells();
        let origins = table.rows[row_index]
            .cells
            .iter()
            .filter(|cell| !cell.missing)
            .count();
        let first = table.rows[row_index].range.start == table.range.start;
        let next = (row_index + 1..rows)
            .find(|&row| visible(row))
            .unwrap_or(rows);
        let container_top = if first {
            perimeter.top
                + grid.bands[..row_index]
                    .iter()
                    .map(|band| band.height)
                    .sum::<f32>()
        } else {
            0.
        };
        let container_bottom = if next == rows { perimeter.bottom } else { 0. };
        let band = grid.bands[row_index];
        let height = container_top
            + container_bottom
            + grid.bands[row_index..next]
                .iter()
                .map(|b| b.height)
                .sum::<f32>();
        let row_rect = LayoutRect {
            x,
            y,
            width: track_width + perimeter.left + perimeter.right,
            height,
        };
        let mut result = Vec::new();
        for (i, mut lines) in measured {
            let source = &row_cells[i % cols];
            let cell = source.html.as_deref().unwrap();
            let s = style(cell);
            let border = edges(boxes, table, cell, html.rtl);
            let cell_height = grid.bands[row_index..row_index + cell.rowspan]
                .iter()
                .map(|r| r.height)
                .sum::<f32>();
            let geometry = TableCellGeometry {
                table_id: table.id,
                row: row_index,
                column: cell.column,
                cell_id: source.id,
                row_span: cell.rowspan,
                line_span: (row_index..row_index + cell.rowspan)
                    .filter(|&row| visible(row))
                    .count(),
                column_span: cell.colspan,
                span_tracks: (cell.colspan > 1 || cell.rowspan > 1).then(|| {
                    grid.columns[cell.column..cell.column + cell.colspan]
                        .iter()
                        .copied()
                        .chain(
                            grid.bands[row_index..row_index + cell.rowspan]
                                .iter()
                                .map(|band| band.height),
                        )
                        .collect::<Arc<[f32]>>()
                }),
                html: true,
                parent: None,
                text_range: source.range.clone(),
                rect: LayoutRect {
                    x: left(cell),
                    y: y + container_top,
                    width: width(cell),
                    height: cell_height,
                },
                columns: origins,
                rows,
                table_x: x,
                table_width: row_rect.width,
                table_row_rect: row_rect,
                exact,
            };
            let top = border[0].width + s.padding_top * view.scale;
            let bottom = border[2].width + s.padding_bottom * view.scale;
            let remaining = (cell_height
                - top
                - bottom
                - self
                    .table_cell_height(&source.range, revision)
                    .unwrap_or_else(|| cell_content_height(&lines, minimum_height)))
            .max(0.);
            let offset = match cell.vertical {
                Vertical::Top => 0.,
                Vertical::Middle => remaining / 2.,
                Vertical::Bottom => remaining,
                Vertical::Baseline => (band.baseline - grid.cells[i].ascent).max(0.),
            };
            let start = geometry.rect.x + border[3].width + s.padding_left * view.scale;
            let inner = (geometry.rect.width - horizontal(cell)).max(0.);
            complete_boundary_affinities(&mut lines, &source.range);
            for (fragment, line) in lines.iter_mut().enumerate() {
                let rtl = cell
                    .direction
                    .map_or(html.rtl, |d| d == WritingDirection::RightToLeft);
                let align = if rtl && cell.alignment == TableAlignment::Unspecified {
                    TableAlignment::Right
                } else {
                    cell.alignment
                };
                translate_x(
                    line,
                    start + alignment_extra(align, (inner - line.width).max(0.)),
                );
                translate_row_vertically(line, geometry.rect.y + top + offset)
                    .map_err(LayoutError::from)?;
                line.fragment_index = line.fragment_index.max(fragment);
                place_in_cell(line, &geometry, start, inner);
                line.table_widths_are_exact =
                    Some(exact && line.table_widths_are_exact != Some(false));
                line.hard_line_index = line_index;
                line.hard_line_range = table.rows[row_index].range.clone();
            }
            if let Some(first) = lines.first_mut() {
                decorate_cell(first, &geometry, 0., 0., s, border);
            }
            result.extend(lines);
        }
        result.sort_by(|a, b| {
            a.y.total_cmp(&b.y)
                .then(a.paragraph_content_x.total_cmp(&b.paragraph_content_x))
        });
        if let Some(first) = result.first_mut() {
            let start = if table.rows[row_index].range.start == table.range.start {
                0
            } else {
                row_index
            };
            let end = if next == rows { start + 1 } else { rows };
            decorate_table(first, table.id, start, end, row_rect, boxes);
        }
        self.table_cache.html.push_back(Arc::new(grid));
        while self.table_cache.html.len() > 16 {
            self.table_cache.html.pop_front();
        }
        Ok((result, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(heights: [f32; 3]) -> [Band; 3] {
        heights.map(|height| Band {
            height,
            ..Band::default()
        })
    }

    #[test]
    fn overlapping_spans_share_only_the_growing_row() {
        let mut bands = rows([20., 20., 20.]);
        resolve_heights(&mut bands, &mut [(0..2, 90.), (1..3, 90.)]);
        assert_eq!(bands.map(|band| band.height), [20., 70., 20.]);
    }

    #[test]
    fn isolated_spans_grow_auto_rows_first_in_proportion_to_their_heights() {
        let mut bands = rows([10., 20., 30.]);
        bands[0].constrained = true;
        resolve_heights(&mut bands, &mut [(0..3, 110.)]);
        assert_eq!(bands.map(|band| band.height), [10., 40., 60.]);
        let mut bands = rows([0.; 3]);
        resolve_heights(&mut bands, &mut [(0..2, 157.)]);
        assert_eq!(bands.map(|band| band.height), [78.5, 78.5, 0.]);
    }
}
