//! Content-sized table geometry. Source alignment changes advances only; rich
//! tables retain one presentation band per row and independent cell caret stops.
mod bidi;
mod html;
mod progress;
mod sizing;
use super::*;
use crate::document::{FormattedDocument, MarkdownTable, TableAlignment};
use crate::layout::persistent_map::PersistentMap;
use progress::CellProgress;
use sizing::Track;

const DISCOVERY_CELLS: usize = 128;
/// Measured widths retained per engine. Exact widths let a table row reuse its
/// retained geometry, so this covers the tables of a pre-rendered document.
const CACHE_TABLES: usize = 128;
const CACHE_CELL_CONTRIBUTIONS: usize = 65_536;
const CACHE_MEASURED_INTERVALS: usize = 4096;

#[derive(Clone, Debug, PartialEq)]
pub struct TableCellGeometry {
    pub table_id: u64,
    pub row: usize,
    pub column: usize,
    pub row_span: usize,
    /// Presentation lines exclude rows occupied entirely by earlier origins.
    line_span: usize,
    /// Widths followed by heights when an origin covers multiple tracks.
    span_tracks: Option<Arc<[f32]>>,
    pub column_span: usize,
    pub(crate) html: bool,
    pub(crate) parent: Option<Arc<TableCellGeometry>>,
    pub cell_id: u64,
    pub text_range: Range<usize>,
    pub rect: LayoutRect,
    pub(crate) columns: usize,
    pub(crate) table_x: f32,
    pub(crate) table_width: f32,
    pub(crate) table_row_rect: LayoutRect,
    pub(crate) rows: usize,
    pub(crate) exact: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TableGeometry {
    pub table_id: u64,
    pub rect: LayoutRect,
    pub column_widths: Vec<(usize, f32)>,
    pub row_heights: Vec<(usize, f32)>,
    /// False during bounded cold discovery or when only part is materialized.
    pub exact: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct TableLayoutContext {
    projection: Arc<FormattedDocument>,
    nested: Option<Arc<Vec<MarkdownTable>>>,
}
impl PartialEq for TableLayoutContext {
    fn eq(&self, other: &Self) -> bool {
        self.projection.revision() == other.projection.revision()
            && Arc::ptr_eq(&self.projection, &other.projection)
            && self.nested == other.nested
    }
}
impl TableLayoutContext {
    pub(crate) fn new(document: &FormattedDocument) -> Self {
        Self {
            projection: Arc::new(document.clone()),
            nested: None,
        }
    }
    fn table_at(&self, at: usize) -> Option<&MarkdownTable> {
        if let Some(tables) = &self.nested {
            let index = tables.partition_point(|t| t.range.end < at);
            tables.get(index).filter(|t| t.range.start <= at)
        } else {
            self.projection.table_at(at)
        }
    }

    fn children(&self, range: &Range<usize>) -> Option<&Arc<Vec<MarkdownTable>>> {
        let table = self.table_at(range.start)?;
        let (_, cell) = table.cell_at(range.start)?;
        cell.nested.as_ref().filter(|_| cell.range == *range)
    }

    /// Block roles inside a cell are local to that grid. In particular, a
    /// nested cell need not have the same header role as its outer cell.
    fn cell_blocks(&self, range: &Range<usize>) -> Option<Vec<crate::document::Block>> {
        use crate::document::{Block, BlockKind, HtmlTableBlockKind as Kind};
        let table = self.table_at(range.start)?;
        let (row, cell) = table.cell_at(range.start)?;
        if range.end > cell.range.end {
            return None;
        }
        let children = cell
            .html
            .as_ref()
            .map_or(&[][..], |html| html.blocks.as_ref());
        if children.is_empty() && self.nested.is_none() {
            return None;
        }
        let header = cell
            .html
            .as_ref()
            .map_or(row.id == table.rows[0].id, |html| html.header);
        let style = if header { "Table header" } else { "Table cell" };
        let mut blocks = Vec::new();
        let mut ordinal = 0;
        for child in children {
            let start = cell.range.start + child.range.start;
            let end = cell.range.start + child.range.end;
            if end < range.start || start > range.end {
                continue;
            }
            let covered = start.max(range.start)..end.min(range.end);
            let (kind, role) = match child.kind {
                Kind::Paragraph => (BlockKind::Paragraph, style.into()),
                Kind::Heading(level) => (
                    BlockKind::Heading(level),
                    crate::document::StyleId(format!("Heading{level}")),
                ),
                Kind::Quote => (BlockKind::Paragraph, "Block quote".into()),
                Kind::Code => (BlockKind::Paragraph, "Code Block".into()),
                Kind::Item { ordered } => {
                    ordinal += 1;
                    (
                        BlockKind::ListItem {
                            ordered,
                            ordinal,
                            level: 0,
                            container_start: ordinal == 1,
                            item_start: start >= range.start,
                            marker_is_decoration: true,
                        },
                        self.projection.style_sheet().list_style_id(ordered, 0),
                    )
                }
            };
            if !matches!(child.kind, Kind::Item { .. }) {
                ordinal = 0;
            }
            blocks.push(Block::new(cell.id, covered, kind, role, None));
        }
        if blocks.is_empty() {
            blocks.push(Block::new(
                cell.id,
                range.clone(),
                BlockKind::Paragraph,
                style.into(),
                None,
            ));
        }
        Some(blocks)
    }

    pub(super) fn row(&self, range: &Range<usize>) -> Option<(&MarkdownTable, usize)> {
        let table = self.table_at(range.start)?;
        let index = table
            .rows
            .partition_point(|row| row.range.start < range.start);
        let row = (index..table.rows.len())
            .take_while(|&i| table.rows[i].range.start == range.start)
            .find(|&i| table.rows[i].range == *range && table.rows[i].has_content_cells())?;
        Some((table, row))
    }
    pub(super) fn table_style(
        &self,
    ) -> Result<crate::document::ResolvedParagraphStyle, LayoutError> {
        self.resolved_style("Table")
    }

    fn resolved_style(
        &self,
        name: &str,
    ) -> Result<crate::document::ResolvedParagraphStyle, LayoutError> {
        let resolve = |sheet: &crate::document::StyleSheet| {
            if name == "Table" {
                sheet.resolve_assigned_container_style(
                    self.projection.document_style(),
                    &name.into(),
                    &Default::default(),
                    &Default::default(),
                )
            } else {
                sheet.resolve_assigned_paragraph_style(
                    self.projection.document_style(),
                    &name.into(),
                    &Default::default(),
                    &Default::default(),
                    None,
                    &Default::default(),
                )
            }
        };
        resolve(self.projection.style_sheet())
            .or_else(|_| {
                resolve(&crate::document::StyleSheet::for_format(
                    crate::document::Format::Markdown,
                ))
            })
            .map_err(DocumentStyleError::from)
            .map_err(LayoutError::from)
    }

    pub(in crate::layout) fn contains_line(&self, range: &Range<usize>) -> bool {
        self.row(range).is_some()
    }
}

#[derive(Clone, Debug, PartialEq)]
struct WidthKey {
    document: DocumentId,
    revision: Revision,
    table: u64,
    metrics: MetricsGeneration,
    environment: MeasurementEnvironmentId,
    scale: f32,
    style_revision: StyleSheetRevision,
    override_style: Option<ResolvedTextStyle>,
    image_max_width: u32,
}
#[derive(Clone, Debug)]
struct Widths {
    key: WidthKey,
    /// Last assignment, for viewport clipping and cached line validation.
    widths: Vec<f32>,
    tracks: Vec<Track>,
    measured: MeasuredCells,
    next: usize,
    total: usize,
    projection: Arc<FormattedDocument>,
    source_range_start: usize,
    contributions: PersistentMap<(usize, usize), [u32; 2]>,
    maxima: Vec<[PersistentMap<u32, usize>; 2]>,
    dirty: VecDeque<(usize, usize)>,
    discovery_layout: Option<LayoutRevision>,
    remaining_cells: usize,
    aggregate_only: bool,
    row_heights: VecDeque<Arc<RowHeights>>,
}

/// Width refinement may discard shaped offscreen glyphs, but their measured
/// heights still determine the active row's vertical geometry. Keep a bounded
/// cache independent of the all-table width contribution budget.
#[derive(Clone, Debug, Default)]
struct RowHeights {
    row: usize,
    contributions: PersistentMap<usize, u32>,
    maxima: PersistentMap<u32, usize>,
    measured: MeasuredCells,
    maximum: f32,
    aggregate_only: bool,
    next: usize,
}
impl RowHeights {
    fn height(&self) -> f32 {
        if self.aggregate_only {
            self.maximum
        } else {
            self.maxima
                .last_key_value()
                .map_or(0., |(bits, _)| f32::from_bits(*bits))
        }
    }
    fn remove(&mut self, column: usize) {
        if self.aggregate_only {
            let row = self.row;
            *self = Self {
                row,
                ..Default::default()
            };
            return;
        }
        if let Some(bits) = self.contributions.remove(&column) {
            let count = *self
                .maxima
                .get(&bits)
                .expect("height contribution is indexed");
            if count == 1 {
                self.maxima.remove(&bits);
            } else {
                self.maxima.insert(bits, count - 1);
            }
        }
        self.measured.remove(column);
        self.next = self.next.min(column);
    }
    fn record(&mut self, column: usize, height: f32, complete: bool) {
        if !self.aggregate_only
            && self.contributions.len() >= 256
            && !self.contributions.contains_key(&column)
        {
            self.maximum = self.height();
            self.aggregate_only = true;
            self.contributions.clear();
            self.maxima.clear();
        }
        if self.aggregate_only {
            self.maximum = self.maximum.max(height);
        } else {
            self.remove(column);
            let bits = height.max(0.).to_bits();
            self.contributions.insert(column, bits);
            let count = self.maxima.get(&bits).copied().unwrap_or(0);
            self.maxima.insert(bits, count + 1);
        }
        if complete {
            self.measured.insert(column);
        } else {
            self.measured.remove(column);
        }
    }
}
/// Consecutive discovery costs one interval, even for millions of cells.
#[derive(Clone, Debug, Default)]
struct MeasuredCells {
    intervals: BTreeMap<usize, usize>,
    count: usize,
}
impl MeasuredCells {
    fn contains(&self, at: usize) -> bool {
        self.intervals
            .range(..=at)
            .next_back()
            .is_some_and(|(_, end)| at < *end)
    }
    fn insert(&mut self, at: usize) {
        if self.contains(at) {
            return;
        }
        let mut start = at;
        let mut end = at + 1;
        if let Some((&before, &before_end)) = self.intervals.range(..at).next_back() {
            if before_end == at {
                start = before;
                self.intervals.remove(&before);
            }
        }
        if let Some(after_end) = self.intervals.remove(&(at + 1)) {
            end = after_end;
        }
        self.intervals.insert(start, end);
        self.count += 1;
        // Eviction changes completeness only; measured maxima remain a safe
        // provisional upper bound until discovery revisits the evicted cells.
        while self.intervals.len() > CACHE_MEASURED_INTERVALS {
            if let Some((start, end)) = self.intervals.pop_last() {
                self.count -= end - start;
            }
        }
    }
    fn remove(&mut self, at: usize) {
        if let Some((&start, &end)) = self.intervals.range(..=at).next_back() {
            if at < end {
                self.intervals.remove(&start);
                if start < at {
                    self.intervals.insert(start, at);
                }
                if at + 1 < end {
                    self.intervals.insert(at + 1, end);
                }
                self.count -= 1;
            }
        }
    }
}
impl Widths {
    fn record_height(&mut self, row: usize, column: usize, height: f32, complete: bool) {
        let index = self.row_heights.iter().position(|entry| entry.row == row);
        let mut entry = index
            .and_then(|index| self.row_heights.remove(index))
            .map(Arc::unwrap_or_clone)
            .unwrap_or_else(|| RowHeights {
                row,
                ..Default::default()
            });
        entry.record(column, height, complete);
        self.row_heights.push_back(Arc::new(entry));
        while self.row_heights.len() > 256 {
            self.row_heights.pop_front();
        }
    }
    fn seen(&self, row: usize, column: usize) -> bool {
        self.measured.contains(row * self.widths.len() + column)
    }
    fn record(&mut self, row: usize, column: usize, width: Track) {
        if !self.aggregate_only
            && self.contributions.len() >= CACHE_CELL_CONTRIBUTIONS
            && !self.contributions.contains_key(&(row, column))
        {
            self.refresh_widths();
            self.aggregate_only = true;
            self.contributions.clear();
            for maxima in &mut self.maxima {
                for map in maxima {
                    map.clear();
                }
            }
        }
        if self.aggregate_only {
            self.tracks[column].include(width);
        } else {
            self.remove(row, column);
            let bits = [width.minimum.to_bits(), width.preferred.to_bits()];
            self.contributions.insert((row, column), bits);
            for (map, value) in self.maxima[column].iter_mut().zip(bits) {
                let count = map.get(&value).copied().unwrap_or(0);
                map.insert(value, count + 1);
            }
        }
        self.measured.insert(row * self.widths.len() + column);
    }
    fn remove(&mut self, row: usize, column: usize) {
        if let Some(bits) = self.contributions.remove(&(row, column)) {
            for (map, value) in self.maxima[column].iter_mut().zip(bits) {
                let count = *map.get(&value).expect("width contribution is indexed");
                if count == 1 {
                    map.remove(&value);
                } else {
                    map.insert(value, count - 1);
                }
            }
        }
        self.measured.remove(row * self.widths.len() + column);
        if let Some(entry) = self.row_heights.iter_mut().find(|entry| entry.row == row) {
            Arc::make_mut(entry).remove(column);
        }
    }
    fn refresh_widths(&mut self) {
        if self.aggregate_only {
            return;
        }
        for (track, [min, pref]) in self.tracks.iter_mut().zip(&self.maxima) {
            track.minimum = min
                .last_key_value()
                .map_or(0., |(bits, _)| f32::from_bits(*bits));
            track.preferred = pref
                .last_key_value()
                .map_or(0., |(bits, _)| f32::from_bits(*bits));
        }
    }
}
#[derive(Clone, Debug, Default)]
pub(crate) struct TableMeasurementCache {
    entries: VecDeque<Arc<Widths>>,
    html: VecDeque<Arc<html::Grid>>,
    progress: VecDeque<Arc<CellProgress>>,
    current_layout: Option<LayoutRevision>,
    remaining_bytes: usize,
    pub(super) measured_cells: usize,
    pub(super) measured_text_bytes: usize,
}
impl TableMeasurementCache {
    /// Keep, for each table key, the entry with more measured cells. Merged
    /// entries become the most recent; the table budget still applies.
    pub(super) fn merge_from(&mut self, other: Self) {
        for entry in other.entries {
            match self
                .entries
                .iter()
                .position(|existing| existing.key == entry.key)
            {
                Some(index) if self.entries[index].measured.count >= entry.measured.count => {
                    continue
                }
                Some(index) => {
                    self.entries.remove(index);
                }
                None => {}
            }
            self.entries.push_back(entry);
        }
        while self.entries.len() > CACHE_TABLES {
            self.entries.pop_front();
        }
    }

    pub(super) fn rebase_document_change(&mut self, change: &DocumentLayoutChange) {
        let DocumentLayoutChange::Local {
            old_revision,
            old_hull,
            ..
        } = change
        else {
            self.clear();
            return;
        };
        self.progress.clear();
        self.html.clear();
        // Each entry owns an exact projection. Obsolete entries cannot be
        // compared to this transaction's coordinates and are disposable.
        self.entries.retain(|entry| {
            entry.key.revision == *old_revision
                && entry
                    .projection
                    .table_at(entry.source_range_start)
                    .is_some_and(|table| table.id == entry.key.table)
        });
        for entry in &mut self.entries {
            let Some(table) = entry.projection.table_at(entry.source_range_start) else {
                continue;
            };
            if old_hull.end < table.range.start || table.range.end < old_hull.start {
                continue;
            }
            if entry.aggregate_only {
                // An aggregate has intentionally discarded cell identities.
                // Reset its finite discovery rather than retaining a stale max.
                let widths = Arc::make_mut(entry);
                widths.measured = MeasuredCells::default();
                widths.next = 0;
                widths.widths.fill(0.);
                widths.tracks.fill(Track::default());
                widths.row_heights.clear();
                continue;
            }
            let mut changed = Vec::new();
            let first = table
                .rows
                .partition_point(|row| row.range.end < old_hull.start);
            for (row, value) in table
                .rows
                .iter()
                .enumerate()
                .skip(first)
                .take_while(|(_, row)| row.range.start <= old_hull.end)
            {
                for (column, cell) in value.cells.iter().enumerate() {
                    if cell.range.start <= old_hull.end && old_hull.start <= cell.range.end {
                        changed.push((row, column));
                    }
                }
            }

            let widths = Arc::make_mut(entry);
            for (row, column) in changed {
                widths.remove(row, column);
                widths.dirty.push_back((row, column));
            }
        }
    }
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.progress.clear();
        self.html.clear();
    }
}

pub(super) fn collect_cells(rows: &[VisualRow]) -> Vec<TableCellGeometry> {
    let mut seen = BTreeSet::new();
    let mut cells = Vec::new();
    for cell in rows.iter().filter_map(|row| row.table_cell.as_ref()) {
        for owner in std::iter::successors(Some(cell), |item| item.parent.as_deref()) {
            if !seen.insert((owner.table_id, owner.row, owner.column)) {
                break;
            }
            cells.push(owner.clone());
        }
    }
    cells.sort_by_key(|cell| (cell.table_id, cell.row, cell.column));
    cells
}
pub(super) fn collect_tables(rows: &[VisualRow]) -> Vec<TableGeometry> {
    let cells = collect_cells(rows);
    cells
        .chunk_by(|left, right| left.table_id == right.table_id)
        .map(|cells| {
            let first = &cells[0];
            let mut columns = BTreeMap::new();
            let mut rows = BTreeMap::new();
            let mut rect = first.table_row_rect;
            let mut exact = true;
            for cell in cells {
                let row = cell.table_row_rect;
                let bottom = (rect.y + rect.height).max(row.y + row.height);
                rect.y = rect.y.min(row.y);
                rect.height = bottom - rect.y;
                if let Some(tracks) = &cell.span_tracks {
                    let (widths, heights) = tracks.split_at(cell.column_span);
                    columns.extend(
                        widths
                            .iter()
                            .enumerate()
                            .map(|(i, &width)| (cell.column + i, width)),
                    );
                    rows.extend(
                        heights
                            .iter()
                            .enumerate()
                            .map(|(i, &height)| (cell.row + i, height)),
                    );
                } else {
                    columns.entry(cell.column).or_insert(cell.rect.width);
                    rows.entry(cell.row).or_insert(cell.rect.height);
                }
                exact &= cell.exact;
            }
            TableGeometry {
                table_id: first.table_id,
                rect,
                column_widths: columns.into_iter().collect(),
                row_heights: rows.into_iter().collect(),
                exact,
            }
        })
        .collect()
}

fn place_in_cell(row: &mut VisualRow, geometry: &TableCellGeometry, start: f32, width: f32) {
    if let Some(child) = &mut row.table_cell {
        let mut outer = child;
        while let Some(ref mut parent) = outer.parent {
            outer = Arc::make_mut(parent);
        }
        outer.parent = Some(Arc::new(geometry.clone()));
    } else {
        row.paragraph_content_x = start;
        row.paragraph_content_width = width;
        row.table_cell = Some(geometry.clone());
    }
}

fn cell_content_height(rows: &[VisualRow], fallback: f32) -> f32 {
    rows.iter()
        .map(|line| {
            line.table_cell
                .as_ref()
                .map_or(line.y + line.natural_height(), |cell| {
                    cell.table_row_rect.y + cell.table_row_rect.height
                })
        })
        .reduce(f32::max)
        .unwrap_or(fallback)
}

fn translate_x(row: &mut VisualRow, delta: f32) {
    let mut cell = row.table_cell.as_mut();
    while let Some(owner) = cell {
        owner.rect.x += delta;
        owner.table_x += delta;
        owner.table_row_rect.x += delta;
        cell = owner.parent.as_mut().map(Arc::make_mut);
    }
    row.paragraph_content_x += delta;
    for caret in &mut row.carets {
        caret.x += delta;
    }
    for cluster in &mut row.clusters {
        cluster.x += delta;
        cluster.typographic_bounds.x += delta;
        cluster.ink_bounds.x += delta;
    }
    for decoration in &mut row.decorations {
        decoration.x += delta;
        decoration.typographic_bounds.x += delta;
        decoration.ink_bounds.x += delta;
    }
}
fn span_width(rows: &[VisualRow]) -> f32 {
    rows.iter()
        .map(|row| {
            if let Some(cell) = &row.table_cell {
                return cell.table_width;
            }
            let width = row.width + row.paragraph_content_x;
            row.ink_bounds().map_or(width, |ink| {
                width.max(ink.x + ink.width).max(width - ink.x.min(0.))
            })
        })
        .fold(0., f32::max)
}
fn complete_boundary_affinities(rows: &mut [VisualRow], range: &Range<usize>) {
    for (offset, affinity) in [
        (range.start, BoundaryAffinity::Upstream),
        (range.end, BoundaryAffinity::Downstream),
    ] {
        if rows
            .iter()
            .flat_map(|row| &row.carets)
            .any(|caret| caret.point.text_offset == offset && caret.point.affinity == affinity)
        {
            continue;
        }
        if let Some(row) = rows.iter_mut().find(|row| {
            row.carets
                .iter()
                .any(|caret| caret.point.text_offset == offset)
        }) {
            let mut caret = row
                .carets
                .iter()
                .find(|caret| caret.point.text_offset == offset)
                .unwrap()
                .clone();
            caret.point.affinity = affinity;
            row.carets.push(caret);
            row.carets.sort_by(|left, right| left.x.total_cmp(&right.x));
        }
    }
}

fn alignment_extra(alignment: TableAlignment, available: f32) -> f32 {
    match alignment {
        TableAlignment::Center => available / 2.,
        TableAlignment::Right => available,
        _ => 0.,
    }
}

impl<P: TextMeasurementProvider> LayoutEngine<P> {
    fn shape_table_cell_piece(
        &mut self,
        context: &TableLayoutContext,
        range: Range<usize>,
        document_id: DocumentId,
        revision: Revision,
        view: &LayoutJobViewConfiguration,
        control: &LayoutRunControl<'_>,
        direction: Option<WritingDirection>,
        wrap_width: Option<f32>,
    ) -> Result<Vec<VisualRow>, LayoutComputationError> {
        control.checkpoint()?;
        self.table_cache.measured_cells = self.table_cache.measured_cells.saturating_add(1);
        self.table_cache.measured_text_bytes = self
            .table_cache
            .measured_text_bytes
            .saturating_add(range.len());
        let text = context
            .projection
            .text_tree()
            .slice(range.clone())
            .map_err(|_| LayoutError::InvalidTextOffset(range.start))?;
        let direction = context
            .table_at(range.start)
            .and_then(|table| table.cell_at(range.start))
            .and_then(|(_, cell)| cell.html.as_ref()?.direction)
            .or(direction);
        let blocks = context.cell_blocks(&range);
        let local_blocks = blocks.is_some();
        let mut styles = if let Some(blocks) = blocks {
            DocumentLayoutStyles::resolve_cell_blocks(&context.projection, range.clone(), blocks)
        } else {
            DocumentLayoutStyles::resolve_region_for_presentation(
                &context.projection,
                range.clone(),
                &[],
                crate::document::Format::Markdown,
            )
        }
        .map_err(LayoutError::from)?;
        styles.table_context = context.children(&range).map(|tables| TableLayoutContext {
            projection: Arc::clone(&context.projection),
            nested: Some(Arc::clone(tables)),
        });
        styles.document_insets = EdgeInsets::default();
        for paragraph in &mut styles.paragraphs {
            paragraph.block_box = super::super::BlockBoxStyle::default();
            paragraph.containers = Arc::from([]);
            paragraph.margin_top = 0.;
            paragraph.margin_bottom = 0.;
            if !local_blocks
                || paragraph.list_marker_decoration.is_none() && !paragraph.quote_border
            {
                paragraph.leading_indent = 0.;
            }
            paragraph.trailing_indent = 0.;
            paragraph.first_line_indent = 0.;
            if paragraph.base_direction == WritingDirection::Natural {
                if let Some(direction) = direction {
                    paragraph.base_direction = direction;
                }
            }
            // Shape in the authored direction, but always measure from the
            // physical left. Grid placement applies alignment exactly once.
            paragraph.alignment = if paragraph.base_direction == WritingDirection::RightToLeft {
                ParagraphAlignment::End
            } else {
                ParagraphAlignment::Start
            };
            if !local_blocks {
                paragraph.list_marker_decoration = None;
                paragraph.quote_border = false;
                paragraph.quote_depth = 0;
            }
            paragraph.list_marker_range = None;
            paragraph.thematic_break = false;
        }
        let mut lines = hard_line_ranges(&text, range.start);
        if let Some(tables) = context.children(&range) {
            // Preserve one presentation line per nested row. Its cell and
            // paragraph separators are internal to that line.
            let mut result = Vec::new();
            let mut next = 0;
            for child in tables.iter() {
                while next < lines.len() && lines[next].start < child.range.start {
                    result.push(lines[next].clone());
                    next += 1;
                }
                result.extend(
                    child
                        .rows
                        .iter()
                        .filter(|row| row.has_content_cells())
                        .map(|row| row.range.clone()),
                );
                while next < lines.len() && lines[next].start <= child.range.end {
                    next += 1;
                }
            }
            result.extend_from_slice(&lines[next..]);
            lines = result;
        }
        let mut cell_view = view.clone();
        cell_view.wrap = wrap_width.is_some();
        cell_view.insets = EdgeInsets::default();
        cell_view.width = wrap_width.unwrap_or(view.width).max(1.);
        cell_view.cached_lines.clear();
        let snapshot = self.layout_hard_line_region_cancellable(
            document_id,
            revision,
            &text,
            range.start,
            &lines,
            0,
            lines.len(),
            context.projection.text_tree().byte_len(),
            None,
            &styles,
            &cell_view,
            control.cancellation,
        )?;
        let mut rows = Vec::new();
        let mut y = 0.;
        for line in snapshot.lines {
            let line = Arc::unwrap_or_clone(line);
            for mut row in line.rows {
                translate_row_vertically(&mut row, y).map_err(LayoutError::from)?;
                rows.push(row);
            }
            y += line.height as f32;
        }
        Ok(rows)
    }

    /// Whether `cached` geometry for a table row is still exact: the table's
    /// widths are completely measured, unaffected by later edits, equal to the
    /// widths the row was positioned with, and every column of the row was
    /// materialized, so the geometry does not depend on the viewport.
    pub(super) fn table_line_reusable(
        &mut self,
        context: &TableLayoutContext,
        range: &Range<usize>,
        document_id: DocumentId,
        revision: Revision,
        view: &LayoutJobViewConfiguration,
        cached: &RegionalHardLineLayout,
    ) -> bool {
        let Some((table, row_index)) = context.row(range) else {
            return false;
        };
        let column_count = table.columns.len();
        // A long cell materializes a vertical band around the viewport.
        if column_count == 0
            || cached.rows.is_empty()
            || table.rows[row_index]
                .cells
                .iter()
                .any(|cell| cell.range.len() > progress::PROGRESS_FRAGMENT)
        {
            return false;
        }
        let key = WidthKey {
            document: document_id,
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
        let Some(index) = self.table_cache.entries.iter().position(|entry| {
            let mut previous = entry.key.clone();
            previous.revision = revision;
            previous == key
        }) else {
            return false;
        };
        let entry = &self.table_cache.entries[index];
        if entry.aggregate_only
            || entry.measured.count != entry.total
            || entry.total != table.rows.len() * column_count
            || entry.widths.len() != column_count
        {
            return false;
        }
        if entry.key.revision != revision {
            // Widths measured for an older revision hold while no change
            // reached this table since; adopt them for this revision, as a
            // table layout would, so the comparison runs once per table.
            if let Some((old, _)) = entry
                .projection
                .text_tree()
                .changed_extent(context.projection.text_tree())
            {
                let Some(previous) = entry.projection.table_at(entry.source_range_start) else {
                    return false;
                };
                if old.start <= previous.range.end && previous.range.start <= old.end {
                    return false;
                }
            }
            let adopted = Arc::make_mut(&mut self.table_cache.entries[index]);
            adopted.key = key;
            adopted.projection = Arc::clone(&context.projection);
            adopted.source_range_start = table.range.start;
            adopted.discovery_layout = None;
        }
        let entry = &self.table_cache.entries[index];
        let mut materialized = vec![false; column_count];
        for row in &cached.rows {
            if row.table_widths_are_exact != Some(true) {
                return false;
            }
            let Some(cell) = &row.table_cell else {
                continue;
            };
            if cell.table_id != table.id
                || cell.column >= column_count
                || cell.rect.width != entry.widths[cell.column]
            {
                return false;
            }
            materialized[cell.column] = true;
        }
        materialized.into_iter().all(|column| column)
    }

    pub(super) fn table_line(
        &mut self,
        context: &TableLayoutContext,
        range: &Range<usize>,
        document_id: DocumentId,
        revision: Revision,
        view: &LayoutJobViewConfiguration,
        line_index: usize,
        layout_revision: LayoutRevision,
        content_insets: EdgeInsets,
        paragraph: &ParagraphLayoutStyle,
        y: f32,
        discover_only: bool,
        control: &LayoutRunControl<'_>,
    ) -> Result<Option<(Vec<VisualRow>, f32)>, LayoutComputationError> {
        let Some((table, row_index)) = context.row(range) else {
            return Ok(None);
        };
        let nested_view;
        let view = if context.nested.is_some() {
            nested_view = LayoutJobViewConfiguration {
                wrap: false,
                complete_table_columns: true,
                ..view.clone()
            };
            &nested_view
        } else {
            view
        };
        let complete_columns = view.complete_horizontal_geometry || view.complete_table_columns;
        if context.nested.is_none() && self.table_cache.current_layout != Some(layout_revision) {
            self.table_cache.current_layout = Some(layout_revision);
            self.table_cache.remaining_bytes = 64 * 1024;
        }
        let column_count = table.columns.len();
        if column_count == 0 {
            return Ok(None);
        }
        // Cell boxes belong to the grid. Only enclosing list/quote boxes
        // constrain the table's canvas; source markers retain literal geometry.
        let (left, right) = block_box::horizontal_insets(
            paragraph,
            paragraph.base_direction == WritingDirection::RightToLeft,
        );
        let x = content_insets.left + left * view.scale;
        let right_inset = content_insets.right + right * view.scale;
        let cell_style = context.resolved_style("Table cell")?;
        let header_style = context.resolved_style("Table header")?;
        let table_style = context.table_style()?;
        let boxes = TableBoxStyles {
            body: &cell_style,
            header: &header_style,
            table: &table_style,
            scale: view.scale,
        };
        let default_style = if view.default_style_is_override {
            view.default_style.clone()
        } else {
            super::super::shaping_style(&cell_style.character).map_err(LayoutError::from)?
        };
        let em = default_style.size * view.scale;
        let empty = self.shape_ranges(
            document_id,
            revision,
            "",
            &[0..0],
            &[0..0],
            &[],
            &[],
            &[default_style],
            &[TextDirection::LeftToRight],
            view.scale,
            self.provider.measurement_environment_id(),
            self.provider.metrics_generation(),
            control,
        )?;
        let minimum_height = empty
            .first()
            .map_or(em, |fragment| fragment.default_metrics.height());
        if let Some(html) = &table.html {
            return self
                .html_table_line(
                    context,
                    table,
                    html,
                    row_index,
                    &boxes,
                    x,
                    right_inset,
                    document_id,
                    revision,
                    view,
                    line_index,
                    layout_revision,
                    y,
                    complete_columns,
                    discover_only,
                    minimum_height,
                    em,
                    control,
                )
                .map(Some);
        }
        let min_width = 4. * em;
        let row_count = table.rows.len();
        let minimum_column = |column| {
            min_width
                + boxes
                    .horizontal_insets(0, column, row_count, column_count)
                    .max(boxes.horizontal_insets(row_count - 1, column, row_count, column_count))
        };
        let measure = |row, column, cell: &[VisualRow], progress: Option<(f32, f32)>| {
            let (minimum, preferred) = match progress {
                Some(widths) => widths,
                None => (sizing::minimum(context, cell, control)?, span_width(cell)),
            };
            let inset = boxes.horizontal_insets(row, column, row_count, column_count);
            Ok::<_, LayoutComputationError>(Track {
                minimum: minimum.max(em) + inset,
                preferred: preferred.max(min_width) + inset,
                origin: true,
                ..Track::default()
            })
        };
        let table_edges = boxes.container_edges();
        let table_left = table_edges.left;
        let table_right = table_edges.right;
        let key = WidthKey {
            document: document_id,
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
        let compatible = |entry: &Widths| {
            let mut previous = entry.key.clone();
            previous.revision = revision;
            previous == key
                && ((!entry.aggregate_only && context.nested.is_none())
                    || entry.key.revision == revision)
                && entry.total == row_count * column_count
                && entry.widths.len() == column_count
        };
        let mut widths = self
            .table_cache
            .entries
            .iter()
            .position(|entry| compatible(entry))
            .and_then(|index| self.table_cache.entries.remove(index))
            .map(Arc::unwrap_or_clone)
            .unwrap_or_else(|| Widths {
                key: key.clone(),
                widths: (0..column_count).map(minimum_column).collect(),
                tracks: vec![Track::default(); column_count],
                measured: MeasuredCells::default(),
                next: 0,
                total: row_count * column_count,
                projection: Arc::clone(&context.projection),
                source_range_start: table.range.start,
                contributions: PersistentMap::new(),
                maxima: vec![Default::default(); column_count],
                dirty: VecDeque::new(),
                discovery_layout: None,
                remaining_cells: 0,
                aggregate_only: false,
                row_heights: VecDeque::new(),
            });
        if widths.key.revision != revision {
            if let Some((old, _)) = widths
                .projection
                .text_tree()
                .changed_extent(context.projection.text_tree())
            {
                if let Some(previous) = widths.projection.table_at(widths.source_range_start) {
                    let mut changed = Vec::new();
                    let first = previous
                        .rows
                        .partition_point(|row| row.range.end < old.start);
                    for (row_index, row) in previous
                        .rows
                        .iter()
                        .enumerate()
                        .skip(first)
                        .take_while(|(_, row)| row.range.start <= old.end)
                    {
                        for (column, cell) in row.cells.iter().enumerate() {
                            if cell.range.start <= old.end && old.start <= cell.range.end {
                                changed.push((row_index, column));
                            }
                        }
                    }

                    for (row, column) in changed {
                        widths.remove(row, column);
                        widths.dirty.push_back((row, column));
                    }
                }
            }
            widths.key = key;
            widths.projection = Arc::clone(&context.projection);
            widths.source_range_start = table.range.start;
            widths.discovery_layout = None;
        }
        let height_index = widths
            .row_heights
            .iter()
            .position(|entry| entry.row == row_index);
        let mut row_heights = height_index
            .and_then(|index| widths.row_heights.remove(index))
            .map(Arc::unwrap_or_clone)
            .unwrap_or_else(|| RowHeights {
                row: row_index,
                ..Default::default()
            });
        let ranges = |row: usize, column: usize| -> Option<Range<usize>> {
            table
                .rows
                .get(row)?
                .cells
                .get(column)
                .map(|cell| cell.range.clone())
        };
        let focused_column = view.horizontal_focus_offset.and_then(|at| {
            let (owner, row, cell) = context.projection.table_cell_at(at)?;
            (owner.id == table.id).then(|| {
                row.cells
                    .partition_point(|candidate| candidate.range.start < cell.range.start)
            })
        });
        // Exact active-row geometry is always measured first. Additional cold
        // work is limited independently of the number of rows in the table.
        let mut measured_cells = Vec::new();
        let mut materialize = vec![false; column_count];
        let mut column_left = x + table_style.margin_left * view.scale + table_left;
        for (column, materialize_cell) in materialize.iter_mut().enumerate() {
            control.checkpoint()?;
            let column_right = column_left + widths.widths[column];
            let owns_anchor = view.horizontal_anchor_offset.is_some_and(|at| {
                ranges(row_index, column).is_some_and(|range| range.start <= at && at <= range.end)
            });
            let owns_focus = owns_anchor
                || focused_column == Some(column)
                || view.horizontal_focus_offset.is_some_and(|at| {
                    ranges(row_index, column)
                        .is_some_and(|range| range.start <= at && at <= range.end)
                });
            // Insets may consume a very narrow pane. Keep the nearest edge
            // cell editable even when its border is outside the viewport.
            let visible = (column_right >= view.viewport_left || column + 1 == column_count)
                && (column_left <= view.viewport_left + view.width || column == 0);
            column_left = column_right;
            if !complete_columns && !visible && !owns_focus {
                measured_cells.push(Vec::new());
                continue;
            }
            let cell = if let Some(range) = ranges(row_index, column) {
                self.shape_table_cell(context, range, document_id, revision, view, control)?
            } else {
                Vec::new()
            };
            let progress =
                ranges(row_index, column).and_then(|range| self.table_cell_width(&range, revision));
            widths.record(
                row_index,
                column,
                measure(row_index, column, &cell, progress)?,
            );
            let complete = ranges(row_index, column)
                .is_none_or(|range| self.table_cell_complete(&range, revision));
            let height = ranges(row_index, column)
                .and_then(|range| self.table_cell_height(&range, revision))
                .unwrap_or_else(|| {
                    cell.last()
                        .map_or(minimum_height, |row| row.y + row.natural_height())
                });
            row_heights.record(column, height, complete);

            if !complete {
                widths.measured.remove(row_index * column_count + column);
            }
            *materialize_cell = true;
            measured_cells.push(cell);
        }
        let mut budget = if widths.discovery_layout == Some(layout_revision) {
            widths.remaining_cells
        } else {
            DISCOVERY_CELLS
        };
        widths.discovery_layout = Some(layout_revision);
        // Rediscover evicted active-row heights before unrelated width work.
        while row_heights.measured.count < column_count
            && row_heights.next < column_count
            && budget > 0
        {
            let column = row_heights.next;
            row_heights.next += 1;
            if row_heights.measured.contains(column) {
                continue;
            }
            control.checkpoint()?;
            budget -= 1;
            let cell = if let Some(range) = ranges(row_index, column) {
                self.shape_table_cell(context, range, document_id, revision, view, control)?
            } else {
                Vec::new()
            };
            let complete = ranges(row_index, column)
                .is_none_or(|range| self.table_cell_complete(&range, revision));
            let height = ranges(row_index, column)
                .and_then(|range| self.table_cell_height(&range, revision))
                .unwrap_or_else(|| {
                    cell.last()
                        .map_or(minimum_height, |row| row.y + row.natural_height())
                });
            let progress =
                ranges(row_index, column).and_then(|range| self.table_cell_width(&range, revision));
            widths.record(
                row_index,
                column,
                measure(row_index, column, &cell, progress)?,
            );
            row_heights.record(column, height, complete);
            measured_cells[column] = cell;
            if !complete {
                widths.measured.remove(row_index * column_count + column);
                row_heights.next = column;
                break;
            }
        }
        while (!widths.dirty.is_empty() || widths.next < widths.total) && budget > 0 {
            control.checkpoint()?;
            let (row, column) = if let Some(cell) = widths.dirty.pop_front() {
                cell
            } else {
                let cell = (widths.next / column_count, widths.next % column_count);
                widths.next += 1;
                cell
            };
            if widths.seen(row, column) {
                continue;
            }
            budget -= 1;
            let cell = if let Some(range) = ranges(row, column) {
                self.shape_table_cell(context, range, document_id, revision, view, control)?
            } else {
                Vec::new()
            };
            let progress =
                ranges(row, column).and_then(|range| self.table_cell_width(&range, revision));
            widths.record(row, column, measure(row, column, &cell, progress)?);
            let complete =
                ranges(row, column).is_none_or(|range| self.table_cell_complete(&range, revision));
            let height = ranges(row, column)
                .and_then(|range| self.table_cell_height(&range, revision))
                .unwrap_or_else(|| {
                    cell.last()
                        .map_or(minimum_height, |row| row.y + row.natural_height())
                });
            if row == row_index {
                row_heights.record(column, height, complete);
                measured_cells[column] = cell;
            } else if !view.wrap
                || span_width(&cell) + boxes.horizontal_insets(row, column, row_count, column_count)
                    <= widths.widths[column]
            {
                widths.record_height(row, column, height, complete);
            }

            if !complete {
                widths.measured.remove(row * column_count + column);
                widths.dirty.push_back((row, column));
                if self.table_cache.remaining_bytes == 0 {
                    break;
                }
            }
        }
        widths.remaining_cells = budget;
        widths.refresh_widths();
        let available = (view.width
            - x
            - right_inset
            - table_style.margin_left * view.scale
            - table_style.margin_right * view.scale)
            .max(0.);
        let mut tracks = widths.tracks.clone();
        for (column, track) in tracks.iter_mut().enumerate() {
            track.preferred = track.preferred.max(minimum_column(column));
            // Provisional columns retain an editable placeholder during discovery.
            if !track.origin && track.minimum == 0. {
                track.minimum = track.preferred;
            }
        }
        let column_widths =
            sizing::allocate(&mut tracks, available - table_left - table_right, view.wrap);
        if widths.widths != column_widths {
            widths.widths.clone_from(&column_widths);
            // A height measured without soft wrapping is independent of
            // column width. In wrapping views, each new assignment invalidates
            // offscreen heights as well as the currently visible columns.
            if view.wrap {
                widths.row_heights.clear();
                row_heights = RowHeights {
                    row: row_index,
                    ..Default::default()
                };
            }
        }
        for (column, cell) in measured_cells.iter_mut().enumerate() {
            if cell.is_empty() {
                continue;
            }
            let inset = boxes.horizontal_insets(row_index, column, row_count, column_count);
            let range = &table.rows[row_index].cells[column].range;
            if range.len() > progress::PROGRESS_FRAGMENT {
                self.wrap_long_cell(
                    context,
                    range,
                    document_id,
                    revision,
                    view,
                    control,
                    view.wrap.then_some((column_widths[column] - inset).max(1.)),
                    cell,
                )?;
            } else if view.wrap
                && sizing::needs_wrap(column_widths[column], span_width(cell) + inset)
            {
                *cell = self.shape_table_cell_piece(
                    context,
                    range.clone(),
                    document_id,
                    revision,
                    view,
                    control,
                    None,
                    Some(column_widths[column] - inset),
                )?;
            }
            let height = self
                .table_cell_height(range, revision)
                .unwrap_or_else(|| cell_content_height(cell, minimum_height));
            row_heights.record(
                column,
                height,
                self.table_cell_height_complete(range, revision),
            );
            if !materialize[column] {
                cell.clear();
            }
        }
        let exact =
            widths.measured.count == widths.total && row_heights.measured.count == column_count;
        let retained_row_height = row_heights.height();
        widths.row_heights.push_back(Arc::new(row_heights));
        while widths.row_heights.len() > 256 {
            widths.row_heights.pop_front();
        }
        let total_width = column_widths.iter().sum::<f32>() + table_left + table_right;
        let x = x
            + table_style.margin_left * view.scale
            + match table_style.alignment {
                ParagraphAlignment::Center => ((available - total_width) / 2.).max(0.),
                ParagraphAlignment::End => (available - total_width).max(0.),
                _ => 0.,
            };
        self.table_cache.entries.push_back(Arc::new(widths));
        while self.table_cache.entries.len() > CACHE_TABLES {
            self.table_cache.entries.pop_front();
        }
        if discover_only {
            return Ok(None);
        }
        let mut rows = {
            let edges = boxes.cell_edges(row_index, 0, row_count, column_count);
            let row_style = boxes.row_style(row_index);
            let padding_top = row_style.padding_top * view.scale;
            let padding_bottom = row_style.padding_bottom * view.scale;
            let height = measured_cells
                .iter()
                .enumerate()
                .map(|(column, rows)| {
                    self.table_cell_height(&table.rows[row_index].cells[column].range, revision)
                        .unwrap_or_else(|| {
                            rows.last()
                                .map_or(minimum_height, |row| row.y + row.natural_height())
                        })
                })
                .fold(minimum_height.max(retained_row_height), f32::max)
                + padding_top
                + padding_bottom
                + edges[0].width
                + edges[2].width;
            let container_top = if row_index == 0 { table_edges.top } else { 0. };
            let container_bottom = if row_index + 1 == row_count {
                table_edges.bottom
            } else {
                0.
            };
            let table_row_rect = LayoutRect {
                x,
                y,
                width: total_width,
                height: container_top + height + container_bottom,
            };
            let mut result = Vec::new();
            let mut left = table_left;
            for (column, cell_rows) in measured_cells.iter_mut().enumerate() {
                let width = column_widths[column];
                if cell_rows.is_empty() {
                    left += width;
                    continue;
                }
                let cell = &table.rows[row_index].cells[column];
                let edges = boxes.cell_edges(row_index, column, row_count, column_count);
                let inset_left = edges[3].width + row_style.padding_left * view.scale;
                let inset_right = edges[1].width + row_style.padding_right * view.scale;
                let content_width = (width - inset_left - inset_right).max(0.);
                complete_boundary_affinities(cell_rows, &cell.range);
                let cell_line = context
                    .projection
                    .hard_line_at_offset(cell.range.start)
                    .unwrap_or(0);
                let geometry = TableCellGeometry {
                    table_id: table.id,
                    row: row_index,
                    column,
                    row_span: 1,
                    line_span: 1,
                    span_tracks: None,
                    column_span: 1,
                    html: false,
                    parent: None,
                    cell_id: cell.id,
                    text_range: cell.range.clone(),
                    rect: LayoutRect {
                        x: left,
                        y: container_top,
                        width,
                        height,
                    },
                    columns: column_count,
                    rows: row_count,
                    table_x: 0.,
                    table_width: total_width,
                    table_row_rect: LayoutRect {
                        x: 0.,
                        y: 0.,
                        ..table_row_rect
                    },
                    exact,
                };
                for (fragment, row) in cell_rows.iter_mut().enumerate() {
                    row.fragment_index = row.fragment_index.max(fragment).max(
                        context
                            .projection
                            .hard_line_at_offset(row.text_range.start)
                            .unwrap_or(cell_line)
                            .saturating_sub(cell_line),
                    );
                    let extra =
                        alignment_extra(table.columns[column], (content_width - row.width).max(0.));
                    translate_x(row, left + inset_left + extra);
                    translate_row_vertically(row, container_top + edges[0].width + padding_top)
                        .map_err(LayoutError::from)?;
                    place_in_cell(row, &geometry, left + inset_left, content_width);
                }
                if let Some(row) = cell_rows.first_mut() {
                    decorate_cell(row, &geometry, 0., 0., row_style, edges);
                }
                result.append(cell_rows);
                left += width;
            }
            if let Some(row) = result.first_mut() {
                decorate_table(
                    row,
                    table.id,
                    row_index,
                    row_count,
                    LayoutRect {
                        x: 0.,
                        y: 0.,
                        ..table_row_rect
                    },
                    &boxes,
                );
            }
            result
        };
        let height =
            rows.first()
                .and_then(|row| row.table_cell.as_ref())
                .map_or(em * 1.12, |cell| {
                    let mut outer = cell;
                    while let Some(parent) = outer.parent.as_deref() {
                        outer = parent;
                    }
                    outer.table_row_rect.height
                });
        for row in &mut rows {
            translate_x(row, x);
            translate_row_vertically(row, y).map_err(LayoutError::from)?;
            row.table_widths_are_exact = Some(exact && row.table_widths_are_exact != Some(false));
            row.hard_line_index = line_index;
            row.hard_line_range = range.clone();
        }
        rows.sort_by(|a, b| {
            a.y.total_cmp(&b.y)
                .then(a.paragraph_content_x.total_cmp(&b.paragraph_content_x))
        });
        Ok(Some((rows, height)))
    }
}

#[derive(Clone, Copy, Debug)]
struct TableEdge {
    width: f32,
    color: Color,
    foreground_is_default: bool,
}

impl Default for TableEdge {
    fn default() -> Self {
        Self {
            width: 0.,
            color: Color {
                red: 0.,
                green: 0.,
                blue: 0.,
                alpha: 1.,
            },
            foreground_is_default: true,
        }
    }
}

/// Collapsed grid edges belong to the following row/column. That allocation
/// keeps top/left borders above/before the cell's padding and content, while
/// painting each shared edge exactly once.
struct TableBoxStyles<'a> {
    body: &'a crate::document::ResolvedParagraphStyle,
    header: &'a crate::document::ResolvedParagraphStyle,
    table: &'a crate::document::ResolvedParagraphStyle,
    scale: f32,
}
impl TableBoxStyles<'_> {
    fn row_style(&self, row: usize) -> &crate::document::ResolvedParagraphStyle {
        if row == 0 {
            self.header
        } else {
            self.body
        }
    }
    fn edges(&self, style: &crate::document::ResolvedParagraphStyle) -> [TableEdge; 4] {
        [
            (style.border_top_width, style.border_top_color),
            (style.border_right_width, style.border_right_color),
            (style.border_bottom_width, style.border_bottom_color),
            (style.border_left_width, style.border_left_color),
        ]
        .map(|(width, color)| TableEdge {
            width: width * self.scale,
            color: color.unwrap_or(style.character.foreground),
            foreground_is_default: color.is_none() && style.character.foreground_is_default,
        })
    }
    fn cell_edges(&self, row: usize, column: usize, rows: usize, columns: usize) -> [TableEdge; 4] {
        let mut edges = self.edges(self.row_style(row));
        if row != 0 {
            let previous = self.edges(self.row_style(row - 1))[2];
            // Equal widths prefer the header, then the upper cell.
            if previous.width >= edges[0].width {
                edges[0] = previous;
            }
        }
        if row + 1 != rows {
            edges[2] = TableEdge::default();
        }
        if column != 0 && edges[1].width >= edges[3].width {
            // Equal widths prefer the left cell's right edge.
            edges[3] = edges[1];
        }
        if column + 1 != columns {
            edges[1] = TableEdge::default();
        }
        edges
    }
    fn horizontal_insets(&self, row: usize, column: usize, rows: usize, columns: usize) -> f32 {
        let edges = self.cell_edges(row, column, rows, columns);
        let style = self.row_style(row);
        edges[3].width + edges[1].width + (style.padding_left + style.padding_right) * self.scale
    }
    fn container_edges(&self) -> EdgeInsets {
        EdgeInsets {
            top: (self.table.border_top_width + self.table.padding_top) * self.scale,
            right: (self.table.border_right_width + self.table.padding_right) * self.scale,
            bottom: (self.table.border_bottom_width + self.table.padding_bottom) * self.scale,
            left: (self.table.border_left_width + self.table.padding_left) * self.scale,
        }
    }
}

fn box_decoration(
    kind: DecorationKind,
    owner: DecorationOwner,
    bounds: LayoutRect,
    color: Color,
) -> PositionedDecoration {
    PositionedDecoration {
        kind,
        owner: Some(owner),
        text: String::new(),
        x: bounds.x,
        advance: bounds.width,
        typographic_bounds: bounds,
        ink_bounds: bounds,
        render_run: None,
        paint: ResolvedTextPaint {
            foreground: color,
            foreground_is_default: false,
            ..Default::default()
        },
        font_size: 0.,
        baseline: 0.,
    }
}

fn border_decoration(
    owner: DecorationOwner,
    rect: LayoutRect,
    edge: usize,
    border: TableEdge,
) -> Option<PositionedDecoration> {
    if border.width <= 0. {
        return None;
    }
    let bounds = match edge {
        0 => LayoutRect {
            height: border.width,
            ..rect
        },
        1 => LayoutRect {
            x: rect.x + rect.width - border.width,
            width: border.width,
            ..rect
        },
        2 => LayoutRect {
            y: rect.y + rect.height - border.width,
            height: border.width,
            ..rect
        },
        _ => LayoutRect {
            width: border.width,
            ..rect
        },
    };
    let mut decoration = box_decoration(DecorationKind::BlockBorder, owner, bounds, border.color);
    decoration.paint.foreground_is_default = border.foreground_is_default;
    Some(decoration)
}

fn decorate_cell(
    row: &mut VisualRow,
    cell: &TableCellGeometry,
    dx: f32,
    dy: f32,
    style: &crate::document::ResolvedParagraphStyle,
    edges: [TableEdge; 4],
) {
    let rect = LayoutRect {
        x: cell.rect.x + dx,
        y: cell.rect.y + dy,
        ..cell.rect
    };
    let owner = DecorationOwner::Paragraph(cell.cell_id);
    if let Some(color) = style.background {
        row.decorations.push(box_decoration(
            DecorationKind::BlockBackground,
            owner,
            rect,
            color,
        ));
    }
    row.decorations.extend(
        edges
            .into_iter()
            .enumerate()
            .filter_map(|(side, edge)| border_decoration(owner, rect, side, edge)),
    );
}

fn decorate_table(
    row: &mut VisualRow,
    table: u64,
    index: usize,
    rows: usize,
    rect: LayoutRect,
    boxes: &TableBoxStyles<'_>,
) {
    let owner = DecorationOwner::Table(table);
    let mut decorations = Vec::new();
    if let Some(color) = boxes.table.background {
        decorations.push(box_decoration(
            DecorationKind::BlockBackground,
            owner,
            rect,
            color,
        ));
    }
    let mut edges = boxes.edges(boxes.table);
    if index != 0 {
        edges[0] = TableEdge::default();
    }
    if index + 1 != rows {
        edges[2] = TableEdge::default();
    }
    decorations.extend(
        edges
            .into_iter()
            .enumerate()
            .filter_map(|(side, edge)| border_decoration(owner, rect, side, edge)),
    );
    // The table owner must precede every cell owner in compositing order.
    row.decorations.splice(0..0, decorations);
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct TableNavigationIndex {
    cells: BTreeMap<(u64, usize, usize), Vec<usize>>,
}
impl TableNavigationIndex {
    pub(super) fn new(rows: &[VisualRow]) -> Self {
        let mut cells: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (index, row) in rows.iter().enumerate() {
            for cell in
                std::iter::successors(row.table_cell.as_ref(), |cell| cell.parent.as_deref())
            {
                cells
                    .entry((cell.table_id, cell.row, cell.column))
                    .or_default()
                    .push(index);
            }
        }
        Self { cells }
    }
}
impl LayoutSnapshot {
    /// A neighboring table band can be present while this column is outside
    /// the horizontal materialization. It is not a document boundary.
    pub(crate) fn adjacent_table_column_is_missing(&self, index: usize, down: bool) -> bool {
        let Some(cell) = self.rows.get(index).and_then(|row| row.table_cell.as_ref()) else {
            return false;
        };
        let adjacent = if down {
            cell.row
                .checked_add(cell.row_span)
                .filter(|row| *row < cell.rows)
        } else {
            cell.row.checked_sub(1)
        };
        let Some(adjacent) = adjacent else {
            return false;
        };
        self.table_cells
            .iter()
            .any(|candidate| candidate.table_id == cell.table_id && candidate.row == adjacent)
            && !self.table_cells.iter().any(|candidate| {
                candidate.table_id == cell.table_id
                    && (candidate.row..candidate.row + candidate.row_span).contains(&adjacent)
                    && (candidate.column..candidate.column + candidate.column_span)
                        .contains(&cell.column)
            })
    }

    fn neighboring_html_cell(
        &self,
        cell: &TableCellGeometry,
        row: usize,
        x: f32,
    ) -> Option<&TableCellGeometry> {
        let first = self
            .table_cells
            .partition_point(|item| item.table_id < cell.table_id);
        let end = self
            .table_cells
            .partition_point(|item| item.table_id <= cell.table_id);
        self.table_cells[first..end]
            .iter()
            .filter(|candidate| (candidate.row..candidate.row + candidate.row_span).contains(&row))
            .min_by(|a, b| {
                let distance = |other: &TableCellGeometry| {
                    (other.rect.x - x).max(0.) + (x - other.rect.x - other.rect.width).max(0.)
                };
                distance(a)
                    .total_cmp(&distance(b))
                    .then_with(|| b.rect.x.total_cmp(&a.rect.x))
            })
    }

    /// Geometric vertical movement visits soft and explicit lines inside a cell, then
    /// the same column in the adjacent table row. Ordinary prose enters the
    /// cell beneath its desired x. Missing adjacent geometry returns None.
    pub fn adjacent_visual_row(&self, index: usize, down: bool, x: f32) -> Option<usize> {
        let current = self.rows.get(index)?;
        let mut child = None;
        for cell in
            std::iter::successors(current.table_cell.as_ref(), |owner| owner.parent.as_deref())
        {
            let lines = self
                .table_navigation
                .cells
                .get(&(cell.table_id, cell.row, cell.column))?;
            let local = lines.binary_search(&index).ok()?;
            let sibling = |index: &&usize| {
                child.is_none_or(|nested| {
                    !std::iter::successors(self.rows[**index].table_cell.as_ref(), |owner| {
                        owner.parent.as_deref()
                    })
                    .any(|candidate| candidate.table_id == nested)
                })
            };
            if down {
                if let Some(next) = lines[local + 1..].iter().find(sibling) {
                    return Some(*next);
                }
            } else if let Some(previous) = lines[..local].iter().rev().find(sibling) {
                return Some(*previous);
            }
            child = Some(cell.table_id);
            let adjacent = if down {
                cell.row
                    .checked_add(cell.row_span)
                    .filter(|row| *row < cell.rows)
            } else {
                cell.row.checked_sub(1)
            };
            if let Some(row) = adjacent {
                let key = if cell.html {
                    let x = x.clamp(cell.rect.x, cell.rect.x + cell.rect.width);
                    let target = self.neighboring_html_cell(cell, row, x)?;
                    (target.table_id, target.row, target.column)
                } else {
                    (cell.table_id, row, cell.column)
                };
                let lines = self.table_navigation.cells.get(&key)?;
                return if down {
                    lines.first().copied()
                } else {
                    lines.last().copied()
                };
            }
        }
        // Crossing the table perimeter skips every other cell at this y.
        let candidate = if let Some(cell) =
            std::iter::successors(current.table_cell.as_ref(), |owner| owner.parent.as_deref())
                .last()
        {
            if down {
                let last = current.hard_line_index + cell.line_span - 1;
                self.rows.partition_point(|row| row.hard_line_index <= last)
            } else {
                self.rows
                    .partition_point(|row| row.hard_line_index < current.hard_line_index)
                    .checked_sub(1)?
            }
        } else if down {
            index.checked_add(1)?
        } else {
            index.checked_sub(1)?
        };
        let row = self.rows.get(candidate)?;
        let Some(cell) =
            std::iter::successors(row.table_cell.as_ref(), |owner| owner.parent.as_deref()).last()
        else {
            return Some(candidate);
        };
        let first = self.table_cells.partition_point(|candidate| {
            (candidate.table_id, candidate.row) < (cell.table_id, cell.row)
        });
        let end = self.table_cells.partition_point(|candidate| {
            (candidate.table_id, candidate.row) <= (cell.table_id, cell.row)
        });
        let choices = &self.table_cells[first..end];
        let column = choices
            .partition_point(|candidate| candidate.rect.x + candidate.rect.width <= x)
            .min(choices.len().saturating_sub(1));
        let target = if cell.html {
            self.neighboring_html_cell(cell, if down { 0 } else { cell.rows - 1 }, x)?
        } else {
            choices.get(column)?
        };
        let lines =
            self.table_navigation
                .cells
                .get(&(target.table_id, target.row, target.column))?;
        if down {
            lines.first().copied()
        } else {
            lines.last().copied()
        }
    }
}

impl<P: TextMeasurementProvider> LayoutEngine<P> {
    /// A large table row shares its immutable rope with a worker. Capture never
    /// allocates the full row or sends cell separators through prose wrapping.
    pub(super) fn layout_table_region_from_tree(
        &mut self,
        document_id: DocumentId,
        document_revision: Revision,
        tree: &crate::document::FormattedTextTree,
        ranges: &[Range<usize>],
        first: usize,
        total: usize,
        following: Option<Range<usize>>,
        styles: &DocumentLayoutStyles,
        view: &LayoutJobViewConfiguration,
        cancellation: &dyn LayoutCancellationProbe,
    ) -> Result<RegionalLayoutSnapshot, LayoutComputationError> {
        let control = LayoutRunControl::cancellable(cancellation);
        let measurement_environment_id = self.provider.measurement_environment_id();
        let metrics_generation = self.provider.metrics_generation();
        let context = styles
            .table_context
            .as_ref()
            .ok_or(LayoutError::InvalidGeometry)?;
        let revision = LayoutRevision(
            self.next_layout_revision.max(
                view.latest_layout_revision
                    .map_or(1, |revision| revision.0 + 1),
            ),
        );
        let content_insets = add_insets(view.insets, styles.document_insets);
        let before = (
            self.table_cache.measured_cells,
            self.table_cache.measured_text_bytes,
        );
        for (index, range) in ranges.iter().enumerate() {
            control.checkpoint()?;
            if context.contains_line(range) {
                let paragraph = resolve_flow_line_paragraph(
                    range,
                    &styles.paragraphs,
                    &styles.default_shaping_style,
                    Some(context),
                )?;
                self.table_line(
                    context,
                    range,
                    document_id,
                    document_revision,
                    view,
                    first + index,
                    revision,
                    content_insets,
                    &paragraph.style,
                    0.,
                    true,
                    &control,
                )?;
            }
        }
        let mut lines = Vec::new();
        for (index, range) in ranges.iter().enumerate() {
            control.checkpoint()?;
            let line_index = first + index;
            let next = ranges.get(index + 1).cloned().or_else(|| following.clone());
            let paragraph = resolve_flow_line_paragraph(
                range,
                &styles.paragraphs,
                &styles.default_shaping_style,
                Some(context),
            )?;
            let next_paragraph = next
                .as_ref()
                .map(|range| {
                    resolve_flow_line_paragraph(
                        range,
                        &styles.paragraphs,
                        &styles.default_shaping_style,
                        Some(context),
                    )
                })
                .transpose()?;
            let origin = if line_index == 0 {
                (content_insets.top + block_box::before(&paragraph.style) * view.scale).max(0.)
            } else {
                0.
            };
            if let Some((mut rows, height)) = self.table_line(
                context,
                range,
                document_id,
                document_revision,
                view,
                line_index,
                revision,
                content_insets,
                &paragraph.style,
                origin,
                false,
                &control,
            )? {
                let (height, gap) = table_line_flow_height(
                    height + origin,
                    &rows,
                    &paragraph,
                    next_paragraph.as_ref(),
                    content_insets.bottom,
                    view.scale,
                );
                if let Some(row) = rows.first_mut().filter(|row| row.table_cell.is_some()) {
                    decorate_block_row(
                        row,
                        &paragraph.style,
                        gap,
                        content_insets.left,
                        usable_width(view.width, content_insets),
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
                lines.push(RegionalHardLineLayout {
                    layout_revision: revision,
                    hard_line_index: line_index,
                    hard_line_range: range.clone(),
                    text_coverage: range.clone(),
                    rows,
                    height: f64::from(height),
                    height_is_exact: true,
                    next_checkpoint: None,
                    diagnostics: Vec::new(),
                    render_run_policy: self.provider.render_run_policy(),
                    elided: 0,
                    inputs: line_layout_inputs(
                        range,
                        &paragraph,
                        next_paragraph.as_ref(),
                        &styles.shaping_runs,
                        styles,
                    ),
                });
            } else {
                let text = tree
                    .slice(range.clone())
                    .map_err(|_| LayoutError::InvalidTextOffset(range.start))?;
                let mut part = self.layout_hard_line_region_cancellable(
                    document_id,
                    document_revision,
                    &text,
                    range.start,
                    std::slice::from_ref(range),
                    line_index,
                    total,
                    tree.byte_len(),
                    next,
                    styles,
                    view,
                    cancellation,
                )?;
                part.rebind_revision(revision);
                lines.extend(part.lines.into_iter().map(Arc::unwrap_or_clone));
            }
        }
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
        if self.provider.measurement_environment_id() != measurement_environment_id {
            return Err(LayoutError::MeasurementEnvironmentChangedDuringShape.into());
        }
        if self.provider.metrics_generation() != metrics_generation {
            return Err(LayoutError::MetricsChangedDuringShape.into());
        }
        self.next_layout_revision = self.next_layout_revision.max(revision.0.saturating_add(1));
        Ok(RegionalLayoutSnapshot {
            whitespace_unit: styles.whitespace_shaping_style.size * view.scale * 0.5,
            default_row_advance,
            default_font_metrics: self.default_font_metrics.clone(),
            revision,
            document_id,
            document_revision,
            configuration_generation: view.configuration_generation,
            measurement_environment_id,
            metrics_generation,
            hard_lines: first..first + ranges.len(),
            document_hard_line_count: total,
            document_text_len: tree.byte_len(),
            viewport_width: view.width,
            viewport_height: view.height,
            usable_width: usable_width(view.width, content_insets),
            content_insets,
            document_insets: styles.document_insets,
            document_style_revision: Some(styles.style_sheet_revision),
            canvas_background: styles.canvas_background,
            canvas_background_is_default: styles.canvas_background_is_default,
            default_paint: styles.default_paint.clone(),
            paint_runs: styles.paint_runs.clone(),
            lines: lines
                .into_iter()
                .map(RegionalHardLineLayout::into_retained)
                .collect(),
            diagnostics: styles.recovery_diagnostic.iter().cloned().collect(),
            grapheme_boundaries: Vec::new(),
            work_statistics: LayoutWorkStatistics {
                table_measured_cells: self.table_cache.measured_cells.saturating_sub(before.0),
                table_measured_text_bytes: self
                    .table_cache
                    .measured_text_bytes
                    .saturating_sub(before.1),
                ..Default::default()
            },
            horizontal_materialization: Some(HorizontalMaterialization {
                text: tree.clone(),
                rows: Vec::new(),
            }),
        })
    }
}
