//! Pure visual-row and viewport motions over an immutable layout snapshot.
//!
//! These helpers deliberately do not mutate [`crate::document::Document`] or
//! controller state. The command interpreter can use the returned position and
//! desired x in a revision-bound command plan, then let the coordinator publish
//! the result atomically.

use crate::document::{BoundaryAffinity, DocumentId, Revision};
use crate::layout::{
    nearest_caret, LayoutRevision, LayoutSnapshot, MetricsGeneration, PositionedCaret,
    ViewConfigurationGeneration, VisualRow,
};
use std::cmp::Ordering;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VisualPosition {
    pub text_offset: usize,
    pub affinity: BoundaryAffinity,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisualMotionResult {
    pub position: VisualPosition,
    /// The layout-unit x retained for subsequent vertical motions.
    pub desired_x: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub top: f32,
    pub height: f32,
}

impl Viewport {
    pub fn new(top: f32, height: f32) -> Result<Self, LayoutMotionError> {
        if !top.is_finite() || !height.is_finite() || height <= 0.0 {
            return Err(LayoutMotionError::InvalidViewport);
        }
        Ok(Self {
            top: top.max(0.0),
            height,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewportLine {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ViewportAlignment {
    Top,
    Middle,
    Bottom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenMotion {
    PageDown,
    PageUp,
    HalfPageDown,
    HalfPageUp,
    /// Vim Ctrl-E: move the viewport toward later text by visual rows.
    ScrollDown,
    /// Vim Ctrl-Y: move the viewport toward earlier text by visual rows.
    ScrollUp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenMotionResult {
    pub motion: VisualMotionResult,
    pub viewport: Viewport,
}

/// Which materialized edge prevented an exact visual-row command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutDemandEdge {
    Before,
    After,
    Both,
}

/// Revision-bound work requested by a visual command at a partial-layout edge.
///
/// `requested_hard_lines` includes the currently materialized interval plus a
/// conservative adjacent extension. Installing it as a viewport request makes
/// the command retryable without asking the frontend to invent an expansion
/// direction or size. A scheduler must still validate the identities through
/// the coordinator because a later edit, resize, or metrics change makes this
/// demand stale.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayoutDemand {
    document_id: DocumentId,
    document_revision: Revision,
    layout_revision: LayoutRevision,
    configuration_generation: ViewConfigurationGeneration,
    metrics_generation: MetricsGeneration,
    edge: LayoutDemandEdge,
    materialized_hard_lines: Range<usize>,
    requested_hard_lines: Range<usize>,
    minimum_additional_visual_rows: usize,
    horizontal_focus_offset: Option<usize>,
    horizontal_x_bits: Option<u32>,
    complete_horizontal_geometry: bool,
}

impl LayoutDemand {
    pub fn requires_complete_horizontal_geometry(&self) -> bool {
        self.complete_horizontal_geometry
    }
    pub fn horizontal_focus(&self) -> Option<(usize, Option<f32>)> {
        self.horizontal_focus_offset
            .map(|offset| (offset, self.horizontal_x_bits.map(f32::from_bits)))
    }
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub fn document_revision(&self) -> Revision {
        self.document_revision
    }

    pub fn layout_revision(&self) -> LayoutRevision {
        self.layout_revision
    }

    pub fn configuration_generation(&self) -> ViewConfigurationGeneration {
        self.configuration_generation
    }

    pub fn metrics_generation(&self) -> MetricsGeneration {
        self.metrics_generation
    }

    pub fn edge(&self) -> LayoutDemandEdge {
        self.edge
    }

    pub fn materialized_hard_lines(&self) -> Range<usize> {
        self.materialized_hard_lines.clone()
    }

    /// The complete hard-line interval to use for the replacement viewport
    /// snapshot, not merely a cache-only adjacent fill.
    pub fn requested_hard_lines(&self) -> Range<usize> {
        self.requested_hard_lines.clone()
    }

    pub fn minimum_additional_visual_rows(&self) -> usize {
        self.minimum_additional_visual_rows
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LayoutMotionError {
    EmptyLayout,
    PositionNotInLayout(VisualPosition),
    /// The requested destination may exist in the document, but its exact
    /// visual geometry is not present in this partial snapshot. The attached
    /// demand is sufficient to prepare the next bounded viewport request.
    OutsideMaterializedCoverage(LayoutDemand),
    InvalidViewport,
    TextDoesNotMatchLayout,
    /// A contiguous line command would cross independently owned table cells.
    TableCellBoundary,
}

/// `gj`: move down by visual rows, clamping only at the true document end.
/// A partial snapshot edge requests more layout instead.
pub fn gj(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    count: usize,
    desired_x: Option<f32>,
) -> Result<VisualMotionResult, LayoutMotionError> {
    move_visual_rows(snapshot, current, positive_count(count), desired_x)
}

/// `gk`: move up by visual rows, clamping only at the true document start.
/// A partial snapshot edge requests more layout instead.
pub fn gk(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    count: usize,
    desired_x: Option<f32>,
) -> Result<VisualMotionResult, LayoutMotionError> {
    move_visual_rows(snapshot, current, -positive_count(count), desired_x)
}

/// `g0`: logical start of the current visual row with downstream affinity.
pub fn g0(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
) -> Result<VisualPosition, LayoutMotionError> {
    let (row_index, _) = locate(snapshot, current)?;
    Ok(row_start(&snapshot.rows[row_index]))
}

/// `g^`: first non-blank grapheme on the current visual row.
pub fn g_caret(
    snapshot: &LayoutSnapshot,
    formatted_text: &str,
    current: VisualPosition,
) -> Result<VisualPosition, LayoutMotionError> {
    let (row_index, _) = locate(snapshot, current)?;
    first_non_blank(&snapshot.rows[row_index], formatted_text)
}

/// Document-backed `g^`/Home without a flat document or row-sized copy.
/// Sparse overflow rows can cover an entire giant word or whitespace run;
/// only the immutable leaves before the first nonblank scalar are visited.
pub(crate) fn g_caret_for_document(
    document: &crate::document::Document,
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
) -> Result<VisualPosition, LayoutMotionError> {
    if snapshot.document_id != document.id() || snapshot.document_revision != document.revision() {
        return Err(LayoutMotionError::TextDoesNotMatchLayout);
    }
    let (row_index, _) = locate(snapshot, current)?;
    first_non_blank_for_document(document, snapshot.rows[row_index].text_range.clone())
}

fn checked_row_lines(
    document: &crate::document::Document,
    range: &Range<usize>,
) -> Result<crate::document::HardLineSnapshot, LayoutMotionError> {
    let lines = document.hard_line_snapshot();
    if range.start > range.end
        || range.end > lines.text_length()
        || !lines.is_grapheme_boundary(range.start)
        || !lines.is_grapheme_boundary(range.end)
    {
        return Err(LayoutMotionError::TextDoesNotMatchLayout);
    }
    Ok(lines)
}

/// `|` counts graphemes from the visual row start. A column beyond the
/// row belongs to its upstream end even when the next row starts there.
pub(super) fn column_for_document(
    document: &crate::document::Document,
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    count: usize,
) -> Result<VisualPosition, LayoutMotionError> {
    if snapshot.document_id != document.id() || snapshot.document_revision != document.revision() {
        return Err(LayoutMotionError::TextDoesNotMatchLayout);
    }
    let rows = command_row_span(snapshot, current, 0)?;
    let range = &snapshot.rows[rows.start].text_range;
    let lines = checked_row_lines(document, range)?;
    let mut offset = range.start;
    let mut remaining = count.saturating_sub(1);
    if remaining > 0 {
        super::text::for_each_grapheme(&lines, range.clone(), |grapheme, _| {
            offset = grapheme.end;
            remaining -= 1;
            remaining > 0
        });
    }
    Ok(VisualPosition {
        text_offset: offset,
        affinity: if offset == range.end {
            BoundaryAffinity::Upstream
        } else {
            BoundaryAffinity::Downstream
        },
    })
}

pub(super) fn first_non_blank_for_document(
    document: &crate::document::Document,
    range: Range<usize>,
) -> Result<VisualPosition, LayoutMotionError> {
    let tree = document.projection().text_tree();
    let lines = checked_row_lines(document, &range)?;
    let mut at = range.start;
    while at < range.end {
        let chunk = tree.byte_chunk_at(at);
        let chunk = &chunk[..chunk.len().min(range.end - at)];
        let text =
            std::str::from_utf8(chunk).map_err(|_| LayoutMotionError::TextDoesNotMatchLayout)?;
        if let Some((local, _)) = text.char_indices().find(|(_, ch)| !ch.is_whitespace()) {
            let scalar = at + local;
            // A space followed by a combining mark is one nonblank grapheme.
            // Resolve only this local boundary rather than copying that cluster.
            let offset = if lines.is_grapheme_boundary(scalar) {
                scalar
            } else {
                lines
                    .previous_grapheme_boundary(scalar)
                    .filter(|offset| *offset >= range.start)
                    .ok_or(LayoutMotionError::TextDoesNotMatchLayout)?
            };
            return Ok(VisualPosition {
                text_offset: offset,
                affinity: BoundaryAffinity::Downstream,
            });
        }
        at += chunk.len();
    }
    Ok(VisualPosition {
        text_offset: range.start,
        affinity: BoundaryAffinity::Downstream,
    })
}

/// `g$`: logical end of the current visual row with upstream affinity.
pub fn g_dollar(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
) -> Result<VisualPosition, LayoutMotionError> {
    let (row_index, _) = locate(snapshot, current)?;
    Ok(row_end(&snapshot.rows[row_index]))
}

/// A flowed list's wrap separator belongs between words. Its space remains
/// logical content, but the visual end command addresses the last visible
/// grapheme rather than the whitespace consumed at the wrap.
pub(crate) fn g_dollar_for_document(
    document: &crate::document::Document,
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
) -> Result<VisualPosition, LayoutMotionError> {
    let (row_index, _) = locate(snapshot, current)?;
    let row = &snapshot.rows[row_index];
    if row.wraps_to_next
        && document
            .projection()
            .blocks_for_region(&(row.text_range.start..row.text_range.start))
            .iter()
            .any(|block| {
                !block.style.is_code_block()
                    && matches!(
                        block.kind,
                        crate::document::BlockKind::ListItem {
                            marker_is_decoration: true,
                            ..
                        }
                    )
            })
    {
        let text = document
            .projection()
            .text_tree()
            .slice(row.text_range.clone())
            .map_err(|_| LayoutMotionError::TextDoesNotMatchLayout)?;
        let end = row.text_range.start + text.trim_end_matches([' ', '\t']).len();
        if end > row.text_range.start {
            return Ok(VisualPosition {
                text_offset: end,
                affinity: BoundaryAffinity::Upstream,
            });
        }
    }
    Ok(row_end(row))
}

/// `zh`, `zl`, `zH`, `zL`, `zs` and `ze` in an unwrapped view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HorizontalScroll {
    /// Whitespace units; positive scrolls the text left (`zl`).
    Columns(isize),
    /// Half text widths; positive scrolls the text left (`zL`).
    HalfScreens(isize),
    /// `zs`: the cursor's grapheme at the left edge of the text area.
    CursorAtStart,
    /// `ze`: the cursor's grapheme at the right edge of the text area.
    CursorAtEnd,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HorizontalScrollResult {
    /// The new horizontal viewport origin in document layout coordinates.
    pub left: f32,
    /// A new Normal cursor when the old one would leave the text area.
    pub cursor: Option<VisualPosition>,
}

/// One grapheme of a row: its starting caret and horizontal extent.
struct RowCell {
    start: usize,
    left: f32,
    right: f32,
}

fn row_cells(row: &VisualRow) -> Vec<RowCell> {
    let mut stops: Vec<(usize, f32)> = Vec::with_capacity(row.carets.len());
    for caret in &row.carets {
        match stops
            .iter_mut()
            .find(|(offset, _)| *offset == caret.point.text_offset)
        {
            Some(stop) if caret.point.affinity == BoundaryAffinity::Downstream => stop.1 = caret.x,
            Some(_) => {}
            None => stops.push((caret.point.text_offset, caret.x)),
        }
    }
    stops.sort_by_key(|(offset, _)| *offset);
    stops
        .windows(2)
        .map(|pair| RowCell {
            start: pair[0].0,
            left: pair[0].1.min(pair[1].1),
            right: pair[0].1.max(pair[1].1),
        })
        .collect()
}

fn cell_position(cell: &RowCell) -> VisualPosition {
    VisualPosition {
        text_offset: cell.start,
        affinity: BoundaryAffinity::Downstream,
    }
}

/// Scroll an unwrapped view horizontally and keep the cursor's grapheme in
/// the text area, as Vim's `set_leftcol()` does: a cursor that would leave
/// it moves to the nearest visible grapheme, and a row too short to reach
/// the requested origin limits the scroll to its last grapheme.
pub fn scroll_horizontally(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    left: f32,
    scroll: HorizontalScroll,
) -> Result<HorizontalScrollResult, LayoutMotionError> {
    let (row_index, caret) = locate(snapshot, current)?;
    let cells = row_cells(&snapshot.rows[row_index]);
    let insets = snapshot.content_insets;
    let width = snapshot.viewport_width;
    let text_width = (width - insets.left - insets.right).max(1.0);
    let cursor = cells.iter().find(|cell| cell.start == current.text_offset);
    let (cursor_left, cursor_right) =
        cursor.map_or((caret.x, caret.x), |cell| (cell.left, cell.right));
    let requested = match scroll {
        HorizontalScroll::Columns(count) => left + count as f32 * snapshot.whitespace_unit.max(1.0),
        HorizontalScroll::HalfScreens(count) => left + count as f32 * text_width / 2.0,
        HorizontalScroll::CursorAtStart => cursor_left - insets.left,
        HorizontalScroll::CursorAtEnd => cursor_right - (width - insets.right),
    };
    let mut left = if requested.is_finite() {
        requested.max(0.0)
    } else {
        left
    };
    let Some(last) = cells.last() else {
        // An empty row cannot scroll its caret out of view.
        return Ok(HorizontalScrollResult {
            left: left.min((caret.x - insets.left).max(0.0)),
            cursor: None,
        });
    };
    let visible = left + insets.left..left + width - insets.right;
    const SLOP: f32 = 0.01;
    let cursor = if cursor_left < visible.start - SLOP {
        match cells.iter().find(|cell| cell.left >= visible.start - SLOP) {
            Some(cell) => Some(cell_position(cell)),
            None => {
                left = (last.left - insets.left).max(0.0);
                Some(cell_position(last))
            }
        }
    } else if cursor_right > visible.end + SLOP {
        cells
            .iter()
            .rev()
            .find(|cell| cell.right <= visible.end + SLOP)
            .or(cells.first())
            .map(cell_position)
    } else {
        None
    };
    Ok(HorizontalScrollResult {
        left,
        cursor: cursor.filter(|position| position.text_offset != current.text_offset),
    })
}

/// `gm`: the grapheme at the middle of the text area on the cursor's row, or
/// the row's last grapheme when the text ends sooner.
pub fn screen_middle(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    left: f32,
) -> Result<VisualPosition, LayoutMotionError> {
    let (row_index, _) = locate(snapshot, current)?;
    let row = &snapshot.rows[row_index];
    let cells = row_cells(row);
    let insets = snapshot.content_insets;
    let middle =
        left + insets.left + (snapshot.viewport_width - insets.left - insets.right).max(0.0) / 2.0;
    Ok(cells
        .iter()
        .find(|cell| cell.right > middle)
        .or(cells.last())
        .map_or_else(|| row_start(row), cell_position))
}

/// Shared desired-x implementation for visual vertical movement.
pub fn move_visual_rows(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    row_delta: isize,
    desired_x: Option<f32>,
) -> Result<VisualMotionResult, LayoutMotionError> {
    let (current_row, current_caret) = locate(snapshot, current)?;
    let x = match desired_x {
        Some(value) if value.is_finite() => value,
        _ => current_caret.x,
    };
    let target_row = if snapshot.table_cells().is_empty() {
        shift_row_index(snapshot, current_row, row_delta)?
    } else {
        let down = row_delta >= 0;
        let mut target = current_row;
        for _ in 0..row_delta.unsigned_abs() {
            if let Some(next) = snapshot.adjacent_visual_row(target, down, x) {
                target = next;
            } else if snapshot.adjacent_table_column_is_missing(target, down) {
                return Err(horizontal_demand(snapshot, current.text_offset, Some(x)));
            } else if if down {
                snapshot.contains_document_end()
            } else {
                snapshot.contains_document_start()
            } {
                break;
            } else {
                return Err(outside_materialized_coverage(
                    snapshot,
                    if down {
                        LayoutDemandEdge::After
                    } else {
                        LayoutDemandEdge::Before
                    },
                    1,
                ));
            }
        }
        target
    };
    let row = &snapshot.rows[target_row];
    if !snapshot.horizontal_geometry_is_materialized(target_row, x) {
        return Err(horizontal_demand(snapshot, current.text_offset, Some(x)));
    }
    let target = nearest_caret(row, x).ok_or(LayoutMotionError::EmptyLayout)?;
    let mut position = position_of(target);
    if position.text_offset == row.text_range.start && !row.text_range.is_empty() {
        // Some shapers expose both affinities at a paragraph start. An
        // upstream realization there must not associate the preceding
        // paragraph separator when Normal mode chooses its block cursor.
        position.affinity = BoundaryAffinity::Downstream;
    }
    Ok(VisualMotionResult {
        position,
        desired_x: x,
    })
}

/// Implements H/M/L over visual rows intersecting the supplied viewport.
/// H and L honor Vim's count as an inset from the corresponding edge; M ignores
/// it and uses the middle visible row.
pub fn viewport_line(
    snapshot: &LayoutSnapshot,
    document: &crate::document::Document,
    viewport: Viewport,
    target: ViewportLine,
    count: usize,
) -> Result<VisualPosition, LayoutMotionError> {
    if snapshot.document_id != document.id() || snapshot.document_revision != document.revision() {
        return Err(LayoutMotionError::TextDoesNotMatchLayout);
    }
    validate_viewport(viewport)?;
    let visible = visible_rows(snapshot, viewport)?;
    let count = count.max(1);
    let row_index = match target {
        ViewportLine::Top => visible[(count - 1).min(visible.len() - 1)],
        ViewportLine::Middle => visible[visible.len() / 2],
        ViewportLine::Bottom => visible[visible.len().saturating_sub(count)],
    };
    first_non_blank_for_document(document, snapshot.rows[row_index].text_range.clone())
}

/// Implements `zt`, `zz`, and `zb` without changing the caret.
pub fn align_viewport(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    viewport: Viewport,
    alignment: ViewportAlignment,
) -> Result<Viewport, LayoutMotionError> {
    validate_viewport(viewport)?;
    let (row_index, _) = locate(snapshot, current)?;
    let row = &snapshot.rows[row_index];
    let bounds = row.reveal_bounds();
    let visible = snapshot.reveal_vertical_range(row, viewport.height);
    let requested = match alignment {
        ViewportAlignment::Top => bounds.start - visible.start,
        ViewportAlignment::Middle => snapshot.centered_row_viewport_top(row, viewport.height),
        ViewportAlignment::Bottom => bounds.end - visible.end,
    };
    Ok(Viewport {
        top: clamped_viewport_top(snapshot, requested, viewport.height)?,
        height: viewport.height,
    })
}

/// Implements full-page, half-page, and Ctrl-E/Ctrl-Y screen motions.
///
/// Full pages move by the usable screen height with two default text rows of
/// overlap, independent of the visible content. They preserve the caret's
/// screen baseline and desired x as closely as the new rows permit. Half-page
/// operations move both viewport and caret by the same visual-row count.
/// Ctrl-E/Ctrl-Y retain the caret while it remains visible and otherwise
/// place it on the newly exposed nearest viewport edge at desired x.
pub fn screen_motion(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    viewport: Viewport,
    motion: ScreenMotion,
    count: usize,
    desired_x: Option<f32>,
) -> Result<ScreenMotionResult, LayoutMotionError> {
    validate_viewport(viewport)?;
    if matches!(motion, ScreenMotion::PageDown | ScreenMotion::PageUp) {
        return full_page_motion(snapshot, current, viewport, motion, count, desired_x);
    }
    let visible = visible_rows(snapshot, viewport)?;
    let located = if snapshot.coverage.contains_text_offset(current.text_offset) {
        Some(locate(snapshot, current)?)
    } else {
        None
    };
    let visible_count = visible.len();
    let direction = match motion {
        ScreenMotion::PageDown | ScreenMotion::HalfPageDown | ScreenMotion::ScrollDown => 1,
        ScreenMotion::PageUp | ScreenMotion::HalfPageUp | ScreenMotion::ScrollUp => -1,
    };
    let amount_rows = match motion {
        ScreenMotion::PageDown | ScreenMotion::PageUp => {
            unreachable!("full pages use screen geometry")
        }
        // A zero amount is the internal spelling for Vim's unset window-local
        // 'scroll' value: derive half of the current viewport. Once the user
        // supplies an explicit CTRL-D/CTRL-U count, the interpreter passes
        // that remembered exact visual-row amount instead.
        ScreenMotion::HalfPageDown | ScreenMotion::HalfPageUp if count == 0 => {
            (visible_count / 2).max(1)
        }
        ScreenMotion::HalfPageDown | ScreenMotion::HalfPageUp => count,
        ScreenMotion::ScrollDown | ScreenMotion::ScrollUp => count.max(1),
    };
    let amount = isize::try_from(amount_rows).unwrap_or(isize::MAX);
    let row_delta = amount * direction;
    let new_first = shift_row_index(snapshot, visible[0], row_delta)?;
    // Padding and paragraph spacing belong to the document, not its first or
    // last row. Saturate at the same endpoints as an absolute scrollbar move.
    let requested = if direction < 0 && new_first == 0 && snapshot.contains_document_start() {
        0.0
    } else if direction > 0
        && new_first == snapshot.rows.len() - 1
        && snapshot.contains_document_end()
    {
        snapshot
            .maximum_viewport_top(viewport.height)
            .expect("materialized document end")
    } else {
        // Preserve the within-row offset from continuous scrolling or a prior
        // margin reveal. Re-aligning to row.y can cancel a one-row step.
        snapshot.rows[new_first].y + (viewport.top - snapshot.rows[visible[0]].y)
    };
    let mut viewport = Viewport {
        top: clamped_viewport_top(snapshot, requested, viewport.height)?,
        height: viewport.height,
    };
    let new_visible = visible_rows(snapshot, viewport)?;
    let inside: Vec<_> = new_visible
        .iter()
        .copied()
        .filter(|index| {
            let row = &snapshot.rows[*index];
            let bounds = row.reveal_bounds();
            let visible = snapshot.reveal_vertical_range(row, viewport.height);
            bounds.start >= viewport.top + visible.start && bounds.end <= viewport.top + visible.end
        })
        .collect();
    let caret_rows = if inside.is_empty() {
        &new_visible
    } else {
        &inside
    };
    let x = match desired_x {
        Some(value) if value.is_finite() => value,
        _ => located.map_or(0.0, |(_, caret)| caret.x),
    };

    let nearest_visible = || {
        if current.text_offset < snapshot.rows[caret_rows[0]].text_range.start {
            caret_rows[0]
        } else {
            *caret_rows.last().expect("visible rows is non-empty")
        }
    };

    let target_row = match motion {
        ScreenMotion::PageDown
        | ScreenMotion::PageUp
        | ScreenMotion::HalfPageDown
        | ScreenMotion::HalfPageUp => {
            if let Some((current_row, _)) = located.filter(|(row, _)| visible.contains(row)) {
                shift_row_index(snapshot, current_row, row_delta)?
            } else {
                // A preceding wheel/scrollbar move can leave the caret off
                // screen. Paging follows the displayed viewport, rather than
                // revealing that old caret in the opposite scroll direction.
                nearest_visible()
            }
        }
        ScreenMotion::ScrollDown | ScreenMotion::ScrollUp => {
            // Row scrolling owns the viewport. Move an obscured caret into
            // its reserved area instead of moving the viewport back to it.
            if let Some((current_row, _)) = located.filter(|(row, _)| caret_rows.contains(row)) {
                current_row
            } else {
                nearest_visible()
            }
        }
    };
    if !snapshot.horizontal_geometry_is_materialized(target_row, x) {
        return Err(horizontal_demand(snapshot, current.text_offset, Some(x)));
    }
    let target =
        nearest_caret(&snapshot.rows[target_row], x).ok_or(LayoutMotionError::EmptyLayout)?;
    // Away from an explicit document endpoint, include the active row's full
    // ink and configured margins. Finalize this here even when its text point
    // is unchanged; the coordinator must not apply a second scroll policy.
    let at_start = viewport.top == 0.0 && snapshot.contains_document_start();
    let at_end = snapshot.maximum_viewport_top(viewport.height) == Some(viewport.top);
    if !at_start && !at_end && !matches!(motion, ScreenMotion::ScrollDown | ScreenMotion::ScrollUp)
    {
        viewport.top = clamped_viewport_top(
            snapshot,
            snapshot.reveal_viewport_top(&snapshot.rows[target_row], viewport.top, viewport.height),
            viewport.height,
        )?;
    }
    Ok(ScreenMotionResult {
        motion: VisualMotionResult {
            position: position_of(target),
            desired_x: x,
        },
        viewport,
    })
}

fn full_page_motion(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    viewport: Viewport,
    motion: ScreenMotion,
    count: usize,
    desired_x: Option<f32>,
) -> Result<ScreenMotionResult, LayoutMotionError> {
    let old_visible = visible_rows(snapshot, viewport)?;
    let located = if snapshot.coverage.contains_text_offset(current.text_offset) {
        Some(locate(snapshot, current)?)
    } else {
        None
    };
    let x = desired_x
        .filter(|value| value.is_finite())
        .unwrap_or_else(|| located.map_or(0., |(_, caret)| caret.x));
    // View chrome is reserved on every screen; document padding scrolls with
    // the content. Reduce excessive chrome so one ordinary row can still fit.
    let margins = (snapshot.content_insets.top - snapshot.document_insets.top).max(0.)
        + (snapshot.content_insets.bottom - snapshot.document_insets.bottom).max(0.);
    let advance = snapshot.default_row_advance;
    let usable =
        viewport.height - margins.min((viewport.height - advance.min(viewport.height)).max(0.));
    let distance = (usable - 2. * advance).max(usable / 2.);
    let down = motion == ScreenMotion::PageDown;
    let signed_distance = f64::from(distance) * count.max(1) as f64 * if down { 1. } else { -1. };
    let requested =
        (f64::from(viewport.top) + signed_distance).clamp(0., f64::from(f32::MAX)) as f32;
    let next = Viewport {
        top: clamped_viewport_top(snapshot, requested, viewport.height)?,
        height: viewport.height,
    };
    let visible = visible_rows(snapshot, next)?;
    let inside: Vec<_> = visible
        .iter()
        .copied()
        .filter(|index| {
            let row = &snapshot.rows[*index];
            let bounds = row.reveal_bounds();
            let area = snapshot.reveal_vertical_range(row, next.height);
            bounds.start >= next.top + area.start && bounds.end <= next.top + area.end
        })
        .collect();
    let baselines: Vec<_> = if inside.is_empty() {
        visible
            .iter()
            .copied()
            .filter(|index| {
                let row = &snapshot.rows[*index];
                let area = snapshot.reveal_vertical_range(row, next.height);
                row.baseline >= next.top + area.start && row.baseline <= next.top + area.end
            })
            .collect()
    } else {
        Vec::new()
    };
    // Oversized typography can leave no complete row on screen. Prefer a
    // usable baseline when one exists, while allowing continuous paging within
    // a single oversized object even if its text baseline is outside the view.
    let choices = if !inside.is_empty() {
        &inside
    } else if !baselines.is_empty() {
        &baselines
    } else {
        &visible
    };
    // Already resting at a proven document edge, a further page moves the
    // caret to the extreme row in its direction, as ordinary editors do.
    let at_edge = next.top == viewport.top
        && if down {
            snapshot.maximum_viewport_top(next.height) == Some(next.top)
        } else {
            next.top == 0. && snapshot.contains_document_start()
        };
    let y = if at_edge {
        if down {
            next.top + next.height * 4.
        } else {
            next.top - next.height * 4.
        }
    } else {
        located
            .filter(|(index, _)| old_visible.contains(index))
            .map_or_else(
                || {
                    if down {
                        next.top
                    } else {
                        next.top + next.height
                    }
                },
                |(index, _)| {
                    let baseline = next.top + snapshot.rows[index].baseline - viewport.top;
                    if next.top == viewport.top {
                        baseline + advance * count.max(1) as f32 * if down { 1. } else { -1. }
                    } else {
                        baseline
                    }
                },
            )
    };
    // A table's side-by-side cells share a vertical band. Choose the cell at
    // desired x before choosing its nearest text baseline, including padding
    // and explicit multiline cells. Array order is not vertical distance.
    let target_row = *choices
        .iter()
        .min_by(|left, right| {
            let distances = |index: usize| {
                let row = &snapshot.rows[index];
                let (vertical, horizontal) = row.table_cell.as_ref().map_or_else(
                    || ((row.baseline - y).abs(), 0.),
                    |cell| {
                        (
                            (cell.rect.y - y).max(0.)
                                + (y - cell.rect.y - cell.rect.height).max(0.),
                            (cell.rect.x - x).max(0.) + (x - cell.rect.x - cell.rect.width).max(0.),
                        )
                    },
                );
                (vertical, horizontal, (row.baseline - y).abs())
            };
            let left = distances(**left);
            let right = distances(**right);
            left.0
                .total_cmp(&right.0)
                .then(left.1.total_cmp(&right.1))
                .then(left.2.total_cmp(&right.2))
        })
        .ok_or(LayoutMotionError::EmptyLayout)?;
    let row = &snapshot.rows[target_row];
    if !snapshot.horizontal_geometry_is_materialized(target_row, x) {
        return Err(horizontal_demand(snapshot, row.text_range.start, Some(x)));
    }
    let caret = nearest_caret(row, x).ok_or(LayoutMotionError::EmptyLayout)?;
    Ok(ScreenMotionResult {
        motion: VisualMotionResult {
            position: position_of(caret),
            desired_x: x,
        },
        viewport: next,
    })
}

fn locate(
    snapshot: &LayoutSnapshot,
    position: VisualPosition,
) -> Result<(usize, &PositionedCaret), LayoutMotionError> {
    if !snapshot.coverage.contains_text_offset(position.text_offset) {
        let before = snapshot
            .rows
            .first()
            .is_some_and(|row| position.text_offset < row.hard_line_range.start);
        let after = snapshot
            .rows
            .last()
            .is_some_and(|row| position.text_offset > row.hard_line_range.end);
        return Err(outside_materialized_coverage(
            snapshot,
            match (before, after) {
                (true, false) => LayoutDemandEdge::Before,
                (false, true) => LayoutDemandEdge::After,
                _ => LayoutDemandEdge::Both,
            },
            1,
        ));
    }
    for (row_index, row) in snapshot.rows.iter().enumerate() {
        if let Some(caret) = row.carets.iter().find(|caret| {
            caret.point.text_offset == position.text_offset
                && caret.point.affinity == position.affinity
        }) {
            return Ok((row_index, caret));
        }
    }
    // Logical motions can leave the caret inside an indivisible shaping
    // cluster, or on the only surviving affinity at a line boundary. Resolve
    // its visual row without changing the logical editing position.
    let opposite = match position.affinity {
        BoundaryAffinity::Upstream => BoundaryAffinity::Downstream,
        BoundaryAffinity::Downstream => BoundaryAffinity::Upstream,
    };
    if let Ok(geometry) = snapshot
        .logical_endpoint_geometry(position.text_offset, position.affinity)
        .or_else(|_| snapshot.logical_endpoint_geometry(position.text_offset, opposite))
    {
        if let Some(caret) = nearest_caret(&snapshot.rows[geometry.row_index], geometry.rect.x) {
            return Ok((geometry.row_index, caret));
        }
    }
    if !snapshot.horizontal_text_is_materialized(position.text_offset) {
        return Err(horizontal_demand(snapshot, position.text_offset, None));
    }
    Err(if snapshot.rows.is_empty() {
        LayoutMotionError::EmptyLayout
    } else {
        LayoutMotionError::PositionNotInLayout(position)
    })
}

fn position_of(caret: &PositionedCaret) -> VisualPosition {
    VisualPosition {
        text_offset: caret.point.text_offset,
        affinity: caret.point.affinity,
    }
}

fn row_start(row: &VisualRow) -> VisualPosition {
    VisualPosition {
        text_offset: row.text_range.start,
        affinity: BoundaryAffinity::Downstream,
    }
}

fn row_end(row: &VisualRow) -> VisualPosition {
    VisualPosition {
        text_offset: row.text_range.end,
        affinity: BoundaryAffinity::Upstream,
    }
}

fn first_non_blank(
    row: &VisualRow,
    formatted_text: &str,
) -> Result<VisualPosition, LayoutMotionError> {
    let Some(slice) = formatted_text.get(row.text_range.clone()) else {
        return Err(LayoutMotionError::TextDoesNotMatchLayout);
    };
    let offset = slice
        .grapheme_indices(true)
        .find(|(_, grapheme)| !grapheme.chars().all(char::is_whitespace))
        .map_or(row.text_range.start, |(offset, _)| {
            row.text_range.start + offset
        });
    Ok(VisualPosition {
        text_offset: offset,
        affinity: BoundaryAffinity::Downstream,
    })
}

fn visible_rows(
    snapshot: &LayoutSnapshot,
    viewport: Viewport,
) -> Result<Vec<usize>, LayoutMotionError> {
    if snapshot.rows.is_empty() {
        return Err(LayoutMotionError::EmptyLayout);
    }
    ensure_viewport_covered(snapshot, viewport)?;
    let bottom = viewport.top + viewport.height;
    let mut rows: Vec<usize> = snapshot
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.y < bottom && row.y + row.height() > viewport.top)
        .map(|(index, _)| index)
        .collect();
    if rows.is_empty() {
        let nearest = snapshot
            .rows
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| {
                distance_to_row(viewport.top, left)
                    .partial_cmp(&distance_to_row(viewport.top, right))
                    .unwrap_or(Ordering::Equal)
            })
            .map(|(index, _)| index)
            .ok_or(LayoutMotionError::EmptyLayout)?;
        rows.push(nearest);
    }
    Ok(rows)
}

fn distance_to_row(y: f32, row: &VisualRow) -> f32 {
    if y < row.y {
        row.y - y
    } else if y > row.y + row.height() {
        y - (row.y + row.height())
    } else {
        0.0
    }
}

fn clamped_viewport_top(
    snapshot: &LayoutSnapshot,
    requested: f32,
    height: f32,
) -> Result<f32, LayoutMotionError> {
    let top = snapshot.clamp_viewport_top(requested, height);
    ensure_viewport_covered(snapshot, Viewport { top, height })?;
    Ok(top)
}

fn shift_row_index(
    snapshot: &LayoutSnapshot,
    index: usize,
    delta: isize,
) -> Result<usize, LayoutMotionError> {
    let length = snapshot.rows.len();
    if length == 0 {
        return Err(LayoutMotionError::EmptyLayout);
    }
    if delta < 0 {
        let amount = delta.unsigned_abs();
        if amount > index && !snapshot.contains_document_start() {
            Err(outside_materialized_coverage(
                snapshot,
                LayoutDemandEdge::Before,
                amount - index,
            ))
        } else {
            Ok(index.saturating_sub(amount))
        }
    } else {
        let target = index.saturating_add(delta as usize);
        if target >= length && !snapshot.contains_document_end() {
            Err(outside_materialized_coverage(
                snapshot,
                LayoutDemandEdge::After,
                target - (length - 1),
            ))
        } else {
            Ok(target.min(length - 1))
        }
    }
}

fn ensure_viewport_covered(
    snapshot: &LayoutSnapshot,
    viewport: Viewport,
) -> Result<(), LayoutMotionError> {
    let (before, after) = snapshot.missing_viewport_edges(viewport.top, viewport.height);
    if before || after {
        Err(outside_materialized_coverage(
            snapshot,
            match (before, after) {
                (true, true) => LayoutDemandEdge::Both,
                (true, false) => LayoutDemandEdge::Before,
                (false, true) => LayoutDemandEdge::After,
                (false, false) => unreachable!("the viewport is covered"),
            },
            1,
        ))
    } else {
        Ok(())
    }
}

fn outside_materialized_coverage(
    snapshot: &LayoutSnapshot,
    edge: LayoutDemandEdge,
    minimum_additional_visual_rows: usize,
) -> LayoutMotionError {
    const MAX_DEMAND_EXTENSION_HARD_LINES: usize = 4_096;

    let materialized = snapshot.coverage.hard_lines();
    let document_hard_line_count = snapshot.coverage.document_hard_line_count();
    let minimum_additional_visual_rows =
        minimum_additional_visual_rows.clamp(1, MAX_DEMAND_EXTENSION_HARD_LINES);
    // One hard line always contributes at least one visual row. Extending by
    // the missing row count is therefore conservative even when wrapping adds
    // more rows; using at least the current span also provides useful bounded
    // viewport overscan for one-row edge crossings.
    let extension = materialized
        .len()
        .max(minimum_additional_visual_rows)
        .clamp(1, MAX_DEMAND_EXTENSION_HARD_LINES);
    let requested_start = if matches!(edge, LayoutDemandEdge::Before | LayoutDemandEdge::Both) {
        materialized.start.saturating_sub(extension)
    } else {
        materialized.start
    };
    let requested_end = if matches!(edge, LayoutDemandEdge::After | LayoutDemandEdge::Both) {
        materialized
            .end
            .saturating_add(extension)
            .min(document_hard_line_count)
    } else {
        materialized.end
    };
    LayoutMotionError::OutsideMaterializedCoverage(LayoutDemand {
        document_id: snapshot.document_id,
        document_revision: snapshot.document_revision,
        layout_revision: snapshot.revision,
        configuration_generation: snapshot.configuration_generation,
        metrics_generation: snapshot.metrics_generation,
        edge,
        materialized_hard_lines: materialized,
        requested_hard_lines: requested_start..requested_end,
        minimum_additional_visual_rows,
        horizontal_focus_offset: None,
        horizontal_x_bits: None,
        complete_horizontal_geometry: false,
    })
}

fn horizontal_demand(
    snapshot: &LayoutSnapshot,
    offset: usize,
    x: Option<f32>,
) -> LayoutMotionError {
    let materialized = snapshot.coverage.hard_lines();
    LayoutMotionError::OutsideMaterializedCoverage(LayoutDemand {
        document_id: snapshot.document_id,
        document_revision: snapshot.document_revision,
        layout_revision: snapshot.revision,
        configuration_generation: snapshot.configuration_generation,
        metrics_generation: snapshot.metrics_generation,
        edge: LayoutDemandEdge::Both,
        materialized_hard_lines: materialized.clone(),
        requested_hard_lines: materialized,
        minimum_additional_visual_rows: 0,
        horizontal_focus_offset: Some(offset),
        horizontal_x_bits: x.map(f32::to_bits),
        complete_horizontal_geometry: false,
    })
}

pub(crate) fn complete_horizontal_demand(
    snapshot: &LayoutSnapshot,
    offset: usize,
) -> LayoutMotionError {
    let LayoutMotionError::OutsideMaterializedCoverage(mut demand) =
        horizontal_demand(snapshot, offset, None)
    else {
        unreachable!()
    };
    demand.complete_horizontal_geometry = true;
    LayoutMotionError::OutsideMaterializedCoverage(demand)
}

/// Resolve an explicit Ex endpoint in its own bounded presentation band.
/// The focus makes input retry acquire the target directly, without shaping
/// every preceding line to manufacture a global visual ordinal.
pub(crate) fn exact_ex_address_demand(
    snapshot: &LayoutSnapshot,
    requested_hard_lines: Range<usize>,
    offset: usize,
) -> LayoutMotionError {
    LayoutMotionError::OutsideMaterializedCoverage(LayoutDemand {
        document_id: snapshot.document_id,
        document_revision: snapshot.document_revision,
        layout_revision: snapshot.revision,
        configuration_generation: snapshot.configuration_generation,
        metrics_generation: snapshot.metrics_generation,
        edge: LayoutDemandEdge::Both,
        materialized_hard_lines: snapshot.coverage.hard_lines(),
        requested_hard_lines,
        minimum_additional_visual_rows: 0,
        horizontal_focus_offset: Some(offset),
        horizontal_x_bits: None,
        complete_horizontal_geometry: true,
    })
}

fn validate_viewport(viewport: Viewport) -> Result<(), LayoutMotionError> {
    if !viewport.top.is_finite()
        || !viewport.height.is_finite()
        || viewport.height <= 0.0
        || !(viewport.top + viewport.height).is_finite()
    {
        return Err(LayoutMotionError::InvalidViewport);
    }
    Ok(())
}

fn positive_count(count: usize) -> isize {
    isize::try_from(count.max(1)).unwrap_or(isize::MAX)
}

pub(crate) fn command_row_span(
    snapshot: &LayoutSnapshot,
    current: VisualPosition,
    delta: isize,
) -> Result<Range<usize>, LayoutMotionError> {
    let (index, _) = locate(snapshot, current)?;
    let target = if snapshot.rows[index].table_cell.is_some() {
        let moved = move_visual_rows(snapshot, current, delta, None)?;
        locate(snapshot, moved.position)?.0
    } else {
        shift_row_index(snapshot, index, delta)?
    };
    let range = index.min(target)..index.max(target) + 1;
    if let Some(cell) = &snapshot.rows[index].table_cell {
        // The endpoints define the logical edit. A vertically centered
        // neighbor can be painted between two lines of this same cell.
        // Exclude only real boundary crossings, including nested grids.
        let same_cell = |row: &VisualRow| {
            row.table_cell.as_ref().is_some_and(|other| {
                other.table_id == cell.table_id && other.cell_id == cell.cell_id
            })
        };
        if !same_cell(&snapshot.rows[target])
            || snapshot.rows[range.clone()]
                .iter()
                .any(|row| !same_cell(row) && cell.text_range.contains(&row.text_range.start))
        {
            return Err(LayoutMotionError::TableCellBoundary);
        }
    }
    Ok(range)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::layout::{
        compute_layout_job, inspect_layout_provider, install_layout_job, prepare_layout_job,
        LayoutCancellationToken, LayoutEngine, LayoutExecutionContext, LayoutInstallTarget,
        LayoutJobId, LayoutJobPriority, LayoutJobRegion, MockTextMeasurementProvider, ViewLayout,
        ViewportLayoutRegion,
    };

    fn snapshot_for(text: &str, width: f32) -> (Document, LayoutSnapshot) {
        let document = Document::new(text);
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let mut view = ViewLayout::new(width, 500.0);
        engine.relayout(&document, &mut view).unwrap();
        (document, view.snapshot().unwrap().clone())
    }

    fn partial_snapshot_for(
        text: &str,
        hard_lines: std::ops::Range<usize>,
    ) -> (Document, LayoutSnapshot) {
        let document = Document::new(text);
        let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
        let requirements = inspect_layout_provider(&engine);
        let mut view = ViewLayout::new(500.0, 10.0);
        let request = prepare_layout_job(
            &document,
            &mut view,
            requirements,
            LayoutJobId(1),
            LayoutJobPriority::ChangedVisibleRows,
            LayoutJobRegion::Viewport(ViewportLayoutRegion::new(hard_lines, 16.0, 10.0).unwrap()),
            LayoutCancellationToken::new(),
        )
        .unwrap();
        let candidate =
            compute_layout_job(&mut engine, &request, LayoutExecutionContext::WorkerPool).unwrap();
        install_layout_job(
            &mut view,
            LayoutInstallTarget {
                document_id: document.id(),
                document_revision: document.revision(),
                measurement_environment_id: requirements.measurement_environment_id,
                metrics_generation: requirements.metrics_generation,
            },
            candidate,
        )
        .unwrap();
        (document, view.snapshot().unwrap().clone())
    }

    #[test]
    fn g_motions_address_visual_rows() {
        let (document, snapshot) = snapshot_for("one two three", 55.0);
        assert_eq!(
            snapshot
                .rows
                .iter()
                .map(|row| row.text_range.clone())
                .collect::<Vec<_>>(),
            vec![0..4, 4..8, 8..13]
        );
        let start = VisualPosition {
            text_offset: 0,
            affinity: BoundaryAffinity::Downstream,
        };
        let down = gj(&snapshot, start, 1, None).unwrap();
        assert_eq!(down.position.text_offset, 4);
        assert_eq!(g0(&snapshot, down.position).unwrap().text_offset, 4);
        assert_eq!(
            g_dollar(&snapshot, down.position).unwrap(),
            VisualPosition {
                text_offset: 8,
                affinity: BoundaryAffinity::Upstream,
            }
        );
        assert_eq!(
            gk(&snapshot, down.position, 1, Some(down.desired_x))
                .unwrap()
                .position,
            start
        );
        assert_eq!(document.owned_text(), "one two three");
    }

    #[test]
    fn visual_column_stops_at_the_wrapped_row_end() {
        let (document, snapshot) = snapshot_for("one two three", 55.0);
        let current = row_start(&snapshot.rows[1]);
        let column = |count| column_for_document(&document, &snapshot, current, count).unwrap();
        assert_eq!(column(1), current);
        assert_eq!(column(3).text_offset, 6);
        assert_eq!(column(usize::MAX), row_end(&snapshot.rows[1]));
    }

    #[test]
    fn visual_column_rejects_stale_or_split_grapheme_ranges() {
        let (document, mut snapshot) = snapshot_for("e\u{301}x", 500.0);
        let current = row_start(&snapshot.rows[0]);
        let stale = Document::new("e\u{301}x");
        assert_eq!(
            column_for_document(&stale, &snapshot, current, 1),
            Err(LayoutMotionError::TextDoesNotMatchLayout)
        );
        assert_eq!(
            column_for_document(&document, &snapshot, current, 2)
                .unwrap()
                .text_offset,
            "e\u{301}".len()
        );
        std::sync::Arc::make_mut(&mut snapshot.rows)[0]
            .text_range
            .end = 1;
        assert_eq!(
            column_for_document(&document, &snapshot, current, 1),
            Err(LayoutMotionError::TextDoesNotMatchLayout)
        );
    }

    #[test]
    fn g_caret_uses_first_nonblank_grapheme() {
        let (document, snapshot) = snapshot_for("   e\u{301}x", 500.0);
        let end = VisualPosition {
            text_offset: document.text_len(),
            affinity: BoundaryAffinity::Upstream,
        };
        assert_eq!(
            g_caret(&snapshot, &document.owned_text(), end).unwrap(),
            VisualPosition {
                text_offset: 3,
                affinity: BoundaryAffinity::Downstream,
            }
        );
    }

    #[test]
    fn document_home_scan_matches_grapheme_whitespace_semantics() {
        for text in ["", " \t", "\u{2003}\u{a0}x", " \u{301}x", " \t e\u{301}x"] {
            let document = Document::new(text);
            let expected = text
                .grapheme_indices(true)
                .find(|(_, grapheme)| !grapheme.chars().all(char::is_whitespace))
                .map_or(0, |(offset, _)| offset);
            let work = crate::document::WorkMeasurement::start();
            assert_eq!(
                first_non_blank_for_document(&document, 0..text.len()).unwrap(),
                VisualPosition {
                    text_offset: expected,
                    affinity: BoundaryAffinity::Downstream
                }
            );
            work.assert_no_text_flattening();
        }
        let document = Document::new("prefix \u{301}suffix");
        assert_eq!(
            first_non_blank_for_document(&document, 6..15)
                .unwrap()
                .text_offset,
            6
        );
        assert_eq!(
            first_non_blank_for_document(&document, 7..15),
            Err(LayoutMotionError::TextDoesNotMatchLayout),
            "ranges cannot split graphemes"
        );
    }

    #[test]
    fn document_home_giant_whitespace_and_combining_runs_keep_flat_text_unmaterialized() {
        let bytes = 2 * 1024 * 1024;
        for (text, expected) in [
            (" ".repeat(bytes), 0),
            (format!("{}\u{301}x", " ".repeat(bytes)), bytes - 1),
            (format!(" {}x", "\u{301}".repeat(bytes / 2)), 0),
        ] {
            let document = Document::new(&text);
            let work = crate::document::WorkMeasurement::start();
            assert_eq!(
                first_non_blank_for_document(&document, 0..text.len())
                    .unwrap()
                    .text_offset,
                expected
            );
            work.assert_no_text_flattening();
        }
    }

    #[test]
    fn document_home_insert_and_replace_keep_large_literal_documents_unflattened() {
        use crate::command::{CommandStatus, InputEvent, Key, Mode};
        use crate::document::{Encoding, Format};
        use crate::{Core, CoreEvent};

        // Above the full-prelayout size and the long-line slice size.
        let bytes = 256 * 1024;
        let ordinary = "   ordinary words on a logical line with enough text to wrap\n";
        for (text, wrap, focus, sparse) in [
            (
                ordinary.repeat(4_000),
                true,
                ordinary.len() * 2_000 + 15,
                false,
            ),
            ("a".repeat(bytes), true, bytes / 2, true),
            (format!("{}tail", " ".repeat(bytes)), false, 12, true),
        ] {
            for format in [Format::PlainText, Format::Code] {
                for (key, mode) in [
                    (Key::Char('i'), Mode::Insert),
                    (Key::Char('R'), Mode::Replace),
                ] {
                    let document =
                        Document::from_bytes(text.as_bytes().to_vec(), Encoding::Utf8, format)
                            .unwrap();
                    let mut core = Core::new(document);
                    let work = crate::document::WorkMeasurement::start();
                    let view = core.add_view(MockTextMeasurementProvider::new(), 180.0, 100.0);
                    core.handle(view, CoreEvent::SetWrap(wrap)).unwrap();
                    core.handle(
                        view,
                        CoreEvent::PlaceCursor {
                            document_revision: core.document().revision(),
                            text_offset: focus,
                            affinity: BoundaryAffinity::Downstream,
                            extend_selection: false,
                        },
                    )
                    .unwrap();
                    core.handle(view, CoreEvent::Input(InputEvent::Key(key)))
                        .unwrap();
                    let commands = core.command_state(view).unwrap();
                    assert_eq!(commands.mode(), mode);
                    let current = VisualPosition {
                        text_offset: commands.cursor(),
                        affinity: commands.boundary_affinity(),
                    };
                    let snapshot = core.layout(view).unwrap().snapshot().unwrap();
                    assert_eq!(snapshot.has_horizontal_materialization(), sparse);
                    let expected = g_caret(snapshot, &text, current).unwrap();
                    let result = core
                        .handle(view, CoreEvent::Input(InputEvent::Key(Key::Home)))
                        .unwrap();
                    assert_eq!(result.command.unwrap().status, CommandStatus::Complete);
                    let commands = core.command_state(view).unwrap();
                    assert_eq!(
                        commands.cursor(),
                        expected.text_offset,
                        "{format:?} {mode:?}"
                    );
                    assert_eq!(commands.boundary_affinity(), expected.affinity);
                    assert_eq!(commands.mode(), mode);
                    work.assert_no_text_flattening();
                    assert!(!core.document().history_status().is_dirty);
                }
            }
        }
    }

    #[test]
    fn vertical_motion_retains_layout_x_across_mixed_advances() {
        let (_document, snapshot) = snapshot_for("iiii\nWWWW", 500.0);
        let initial = VisualPosition {
            text_offset: 3,
            affinity: BoundaryAffinity::Downstream,
        };
        let down = gj(&snapshot, initial, 1, None).unwrap();
        assert_eq!(down.position.text_offset, 6);
        let back = gk(&snapshot, down.position, 1, Some(down.desired_x)).unwrap();
        assert_eq!(back.position, initial);
        assert_eq!(back.desired_x, down.desired_x);
    }

    #[test]
    fn viewport_h_m_l_use_visible_rows_and_counts() {
        let (document, snapshot) = snapshot_for("  a\n  b\n  c\n  d\n  e", 500.0);
        let row_height = snapshot.rows[0].height();
        let viewport = Viewport::new(snapshot.rows[1].y, row_height * 3.0).unwrap();
        assert_eq!(
            viewport_line(&snapshot, &document, viewport, ViewportLine::Top, 1)
                .unwrap()
                .text_offset,
            6
        );
        assert_eq!(
            viewport_line(&snapshot, &document, viewport, ViewportLine::Middle, 1)
                .unwrap()
                .text_offset,
            10
        );
        assert_eq!(
            viewport_line(&snapshot, &document, viewport, ViewportLine::Bottom, 2)
                .unwrap()
                .text_offset,
            10
        );
    }

    #[test]
    fn page_and_scroll_motions_update_viewport_and_cursor() {
        let text = (0..10)
            .map(|index| index.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let (_document, snapshot) = snapshot_for(&text, 500.0);
        let row_height = snapshot.rows[0].height();
        let viewport = Viewport::new(0.0, row_height * 5.0).unwrap();
        let first = VisualPosition {
            text_offset: 0,
            affinity: BoundaryAffinity::Downstream,
        };

        let page =
            screen_motion(&snapshot, first, viewport, ScreenMotion::PageDown, 1, None).unwrap();
        assert_eq!(page.motion.position.text_offset, 6);
        assert_eq!(page.viewport.top, snapshot.rows[3].y);

        let scroll = screen_motion(
            &snapshot,
            first,
            viewport,
            ScreenMotion::ScrollDown,
            1,
            None,
        )
        .unwrap();
        assert_eq!(scroll.motion.position.text_offset, 2);
        assert_eq!(scroll.viewport.top, snapshot.rows[1].y);
    }

    #[test]
    fn half_page_motion_distinguishes_dynamic_default_from_exact_row_amount() {
        let text = (0..10)
            .map(|index| index.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let (_document, snapshot) = snapshot_for(&text, 500.0);
        let row_height = snapshot.rows[0].height();
        let viewport = Viewport::new(0.0, row_height * 5.0).unwrap();
        let first = VisualPosition {
            text_offset: 0,
            affinity: BoundaryAffinity::Downstream,
        };

        let default_half = screen_motion(
            &snapshot,
            first,
            viewport,
            ScreenMotion::HalfPageDown,
            0,
            None,
        )
        .unwrap();
        assert_eq!(default_half.motion.position.text_offset, 4);
        assert!((default_half.viewport.top - snapshot.rows[2].y).abs() < 0.001);

        let exact_one = screen_motion(
            &snapshot,
            first,
            viewport,
            ScreenMotion::HalfPageDown,
            1,
            None,
        )
        .unwrap();
        assert_eq!(exact_one.motion.position.text_offset, 2);
        assert!((exact_one.viewport.top - snapshot.rows[1].y).abs() < 0.001);
    }

    #[test]
    fn z_commands_align_the_current_visual_row() {
        let text = (0..10)
            .map(|index| index.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let (_document, snapshot) = snapshot_for(&text, 500.0);
        let row_height = snapshot.rows[0].height();
        let viewport = Viewport::new(0.0, row_height * 5.0).unwrap();
        let current = VisualPosition {
            text_offset: 10,
            affinity: BoundaryAffinity::Downstream,
        };

        let top = align_viewport(&snapshot, current, viewport, ViewportAlignment::Top).unwrap();
        let middle =
            align_viewport(&snapshot, current, viewport, ViewportAlignment::Middle).unwrap();
        let bottom =
            align_viewport(&snapshot, current, viewport, ViewportAlignment::Bottom).unwrap();
        assert!((top.top - snapshot.rows[5].y).abs() < 0.001);
        assert!((middle.top - snapshot.rows[3].y).abs() < 0.001);
        assert!((bottom.top - snapshot.rows[1].y).abs() < 0.001);
    }

    #[test]
    fn visually_indivisible_position_uses_its_cluster_row() {
        let (_document, snapshot) = snapshot_for("office\nnext line", 500.0);
        let inside_ligature = VisualPosition {
            text_offset: 2,
            affinity: BoundaryAffinity::Downstream,
        };
        let moved = gj(&snapshot, inside_ligature, 1, None).unwrap();
        assert!(moved.position.text_offset >= "office\n".len());
        assert_eq!(g0(&snapshot, inside_ligature).unwrap().text_offset, 0);
    }

    #[test]
    fn partial_snapshot_edges_request_more_layout_instead_of_clamping() {
        let (document, snapshot) = partial_snapshot_for("zero\none\ntwo", 1..2);
        let current = VisualPosition {
            text_offset: document.line_start(1).unwrap(),
            affinity: BoundaryAffinity::Downstream,
        };
        let before = match gk(&snapshot, current, 1, None).unwrap_err() {
            LayoutMotionError::OutsideMaterializedCoverage(demand) => demand,
            error => panic!("unexpected layout error: {error:?}"),
        };
        assert_eq!(before.edge(), LayoutDemandEdge::Before);
        assert_eq!(before.materialized_hard_lines(), 1..2);
        assert_eq!(before.requested_hard_lines(), 0..2);

        let after = match gj(&snapshot, current, 1, None).unwrap_err() {
            LayoutMotionError::OutsideMaterializedCoverage(demand) => demand,
            error => panic!("unexpected layout error: {error:?}"),
        };
        assert_eq!(after.edge(), LayoutDemandEdge::After);
        assert_eq!(after.requested_hard_lines(), 1..3);

        let outside_position = match g0(
            &snapshot,
            VisualPosition {
                text_offset: 0,
                affinity: BoundaryAffinity::Downstream,
            },
        )
        .unwrap_err()
        {
            LayoutMotionError::OutsideMaterializedCoverage(demand) => demand,
            error => panic!("unexpected layout error: {error:?}"),
        };
        assert_eq!(outside_position.edge(), LayoutDemandEdge::Before);

        let coverage = snapshot.coverage.vertical_range().unwrap();
        let outside = Viewport::new(coverage.end, 10.0).unwrap();
        let outside_viewport =
            match viewport_line(&snapshot, &document, outside, ViewportLine::Top, 1).unwrap_err() {
                LayoutMotionError::OutsideMaterializedCoverage(demand) => demand,
                error => panic!("unexpected layout error: {error:?}"),
            };
        assert_eq!(outside_viewport.edge(), LayoutDemandEdge::After);
    }
}
