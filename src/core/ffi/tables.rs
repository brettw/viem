//! Exact-revision table actions and snapshot-bound cell geometry.
use super::*;
use crate::document::{MarkdownTable, TableAlignment, TableEditIntent};
use crate::TableSelectionAction;

pub const VIEM_TABLE_CAN_INSERT: u32 = 1;
pub const VIEM_TABLE_IN_TABLE: u32 = 2;
pub const VIEM_TABLE_HEADER: u32 = 4;
pub const VIEM_TABLE_CELL_SELECTED: u32 = 8;
pub const VIEM_TABLE_ROW_SELECTION: u32 = 16;
pub const VIEM_TABLE_COLUMN_SELECTION: u32 = 32;
pub const VIEM_TABLE_CAN_MERGE: u32 = 64;
pub const VIEM_TABLE_CAN_SPLIT_HORIZONTAL: u32 = 128;
pub const VIEM_TABLE_CAN_SPLIT_VERTICAL: u32 = 256;
pub const VIEM_TABLE_HTML: u32 = 512;
pub const VIEM_TABLE_READ_ONLY: u32 = 1024;
pub const VIEM_TABLE_ROW_HEADER: u32 = 2048;
pub const VIEM_TABLE_ALIGN_UNSPECIFIED: u32 = 0;
pub const VIEM_TABLE_ALIGN_LEFT: u32 = 1;
pub const VIEM_TABLE_ALIGN_CENTER: u32 = 2;
pub const VIEM_TABLE_ALIGN_RIGHT: u32 = 3;
pub const VIEM_TABLE_ALIGN_MIXED: u32 = 4;
pub const VIEM_TABLE_INSERT_ROW_ABOVE: u32 = 1;
pub const VIEM_TABLE_INSERT_ROW_BELOW: u32 = 2;
pub const VIEM_TABLE_DELETE_ROW: u32 = 3;
pub const VIEM_TABLE_INSERT_COLUMN_LEFT: u32 = 4;
pub const VIEM_TABLE_INSERT_COLUMN_RIGHT: u32 = 5;
pub const VIEM_TABLE_DELETE_COLUMN: u32 = 6;
pub const VIEM_TABLE_SET_ALIGNMENT: u32 = 7;
pub const VIEM_TABLE_CLEAR_CELL: u32 = 8;
pub const VIEM_TABLE_MERGE: u32 = 9;
pub const VIEM_TABLE_SPLIT_HORIZONTAL: u32 = 10;
pub const VIEM_TABLE_SPLIT_VERTICAL: u32 = 11;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ViemTableContext {
    pub flags: u32,
    pub selection: ViemLogicalSelectionIdentity,
    pub table_id: u64,
    pub row: u64,
    pub column: u64,
    pub rows: u64,
    pub columns: u64,
    pub row_end: u64,
    pub column_end: u64,
    pub alignment: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ViemInsertTable {
    pub expected_selection: ViemLogicalSelectionIdentity,
    pub columns: u32,
    pub body_rows: u32,
    pub include_header: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ViemTableAction {
    pub action: u32,
    pub expected: ViemTableContext,
    pub alignment: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViemTableCell {
    pub table_id: u64,
    pub row: u64,
    pub column: u64,
    pub cell_id: u64,
    pub text_start: u64,
    pub text_end: u64,
    pub rect: ViemLayoutRect,
    pub table_rect: ViemLayoutRect,
    pub alignment: u32,
    pub flags: u32,
    pub row_span: u32,
    pub column_span: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ViemTableSelection {
    pub active: u32,
    pub document_id: u64,
    pub document_revision: u64,
    pub table_id: u64,
    pub anchor_row: u64,
    pub anchor_column: u64,
    pub active_row: u64,
    pub active_column: u64,
}

fn alignment_to_ffi(value: TableAlignment) -> u32 {
    match value {
        TableAlignment::Unspecified => 0,
        TableAlignment::Left => 1,
        TableAlignment::Center => 2,
        TableAlignment::Right => 3,
    }
}
/// The shared alignment of a column group. Unspecified and left alignment
/// look alike, so a group of only those two reports left.
fn group_alignment(columns: &[TableAlignment]) -> u32 {
    let first = columns.first().copied().unwrap_or(TableAlignment::Unspecified);
    if columns.iter().all(|value| *value == first) {
        alignment_to_ffi(first)
    } else if columns
        .iter()
        .all(|value| matches!(value, TableAlignment::Unspecified | TableAlignment::Left))
    {
        VIEM_TABLE_ALIGN_LEFT
    } else {
        VIEM_TABLE_ALIGN_MIXED
    }
}
fn alignment_from_ffi(value: u32) -> Result<TableAlignment, ViemStatus> {
    Ok(match value {
        0 => TableAlignment::Unspecified,
        1 => TableAlignment::Left,
        2 => TableAlignment::Center,
        3 => TableAlignment::Right,
        _ => return Err(ViemStatus::InvalidArgument),
    })
}

fn cell_capabilities(
    table: &crate::document::MarkdownTable,
    rows: std::ops::Range<usize>,
    columns: std::ops::Range<usize>,
) -> u32 {
    let mut flags = 0;
    if table.can_merge_cells(rows.clone(), columns.clone()) {
        flags |= VIEM_TABLE_CAN_MERGE;
    } else if table.single_origin(rows.clone(), columns.clone()) {
        if table.can_split_cell(rows.start, columns.start, true) {
            flags |= VIEM_TABLE_CAN_SPLIT_HORIZONTAL;
        }
        if table.can_split_cell(rows.start, columns.start, false) {
            flags |= VIEM_TABLE_CAN_SPLIT_VERTICAL;
        }
    }
    flags
}

fn table_flags(table: &MarkdownTable, editable: bool) -> u32 {
    let mut flags = if table.html.is_some() {
        VIEM_TABLE_HTML
    } else {
        0
    };
    if !editable {
        flags |= VIEM_TABLE_READ_ONLY;
    }
    flags
}

fn context_at(
    core: &Core<CTextMeasurementProvider>,
    view: ViewId,
    offset: usize,
    table_id: Option<u64>,
) -> Result<ViemTableContext, ViemStatus> {
    let selection = core.list_selection_identity(view).map_err(core_status)?;
    core.document()
        .text_point(offset)
        .map_err(document_status)?;
    let mut result = ViemTableContext {
        selection: logical_selection_identity_to_ffi(&selection)?,
        ..Default::default()
    };
    let outer = core.document().projection().table_at(offset);
    if let Some((table, row, cell, editable)) = outer
        .and_then(|table| table.at_offset_with_editability(offset, table_id))
        .and_then(|(table, editable)| {
            table
                .cell_at(offset)
                .map(|(row, cell)| (table, row, cell, editable))
        })
    {
        result.flags = VIEM_TABLE_IN_TABLE | table_flags(table, editable);
        result.table_id = table.id;
        if let Some(html) = &cell.html {
            result.row = html.row as u64;
            result.column = html.column as u64;
        } else {
            result.row = table
                .rows
                .partition_point(|value| value.range.start <= offset)
                .checked_sub(1)
                .ok_or(ViemStatus::CoreFailure)? as u64;
            result.column = row
                .cells
                .partition_point(|value| value.range.start <= offset)
                .checked_sub(1)
                .ok_or(ViemStatus::CoreFailure)? as u64;
        }
        result.rows = table.rows.len() as u64;
        result.columns = table.columns.len() as u64;
        result.row_end = result.row + 1;
        result.column_end = result.column + 1;
        let (r, c) = (result.row as usize, result.column as usize);
        result.alignment = alignment_to_ffi(table.cell_alignment(r, c));
        if selection.kind() == LogicalSelectionKind::None
            && result.flags & VIEM_TABLE_READ_ONLY == 0
        {
            result.flags |= cell_capabilities(table, r..r + 1, c..c + 1);
        }
        if table.cell_header(r, c) {
            result.flags |= VIEM_TABLE_HEADER;
        }
    } else if table_id.is_some() {
        return Err(ViemStatus::StaleRevision);
    } else if selection.kind() != LogicalSelectionKind::Cells
        && core.document().can_insert_table(selection.range())
    {
        result.flags = VIEM_TABLE_CAN_INSERT;
    }
    Ok(result)
}

/// # Safety
/// `output` must be writable and aligned for one context.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_table_context(
    handle: ViemCoreHandle,
    view: ViemViewId,
    output: *mut ViemTableContext,
) -> ViemStatus {
    ffi_boundary(|| {
        typed_pointer_region(output, 1)?;
        unsafe { output.write(ViemTableContext::default()) };
        let result = with_core(handle, |core| {
            let cursor = core
                .command_state(ViewId(view))
                .ok_or(ViemStatus::InvalidView)?
                .cursor();
            let mut result = context_at(core, ViewId(view), cursor, None)?;
            // A selection of complete rows or columns is the target itself.
            if let Some(extent) = core.table_selection(ViewId(view)).map_err(core_status)? {
                let (rows, columns) = (extent.rows(), extent.columns());
                let outer = core
                    .document()
                    .projection()
                    .table_at(cursor)
                    .ok_or(ViemStatus::CoreFailure)?;
                let (table, editable) = outer
                    .at_offset_with_editability(cursor, Some(extent.table))
                    .ok_or(ViemStatus::CoreFailure)?;
                let mut flags = VIEM_TABLE_CELL_SELECTED | table_flags(table, editable);
                if flags & VIEM_TABLE_READ_ONLY == 0 {
                    flags |= cell_capabilities(table, rows.clone(), columns.clone());
                }
                if columns == (0..table.columns.len()) {
                    flags |= VIEM_TABLE_ROW_SELECTION;
                }
                if rows == (0..table.rows.len()) {
                    flags |= VIEM_TABLE_COLUMN_SELECTION;
                }
                {
                    result.flags = VIEM_TABLE_IN_TABLE | flags;
                    if table.cell_header(rows.start, columns.start) {
                        result.flags |= VIEM_TABLE_HEADER;
                    }
                    result.table_id = table.id;
                    (result.row, result.row_end) = (rows.start as u64, rows.end as u64);
                    (result.column, result.column_end) = (columns.start as u64, columns.end as u64);
                    result.rows = table.rows.len() as u64;
                    result.columns = table.columns.len() as u64;
                    result.alignment = group_alignment(&table.columns[columns]);
                }
            }
            Ok(result)
        })?;
        unsafe { output.write(result) };
        Ok(())
    })
}
/// # Safety
/// `output` must be writable and aligned for one context.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_table_context_at(
    handle: ViemCoreHandle,
    view: ViemViewId,
    document: u64,
    revision: u64,
    offset: u64,
    table_id: u64,
    output: *mut ViemTableContext,
) -> ViemStatus {
    ffi_boundary(|| {
        typed_pointer_region(output, 1)?;
        unsafe { output.write(ViemTableContext::default()) };
        let result = with_core(handle, |core| {
            if core.document().id().0 != document || core.document().revision().0 != revision {
                return Err(ViemStatus::StaleRevision);
            }
            context_at(
                core,
                ViewId(view),
                usize::try_from(offset).map_err(|_| ViemStatus::LengthOverflow)?,
                (table_id != 0).then_some(table_id),
            )
        })?;
        unsafe { output.write(result) };
        Ok(())
    })
}
/// # Safety
/// Request and output must be valid, aligned, and disjoint.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_insert_table(
    handle: ViemCoreHandle,
    view: ViemViewId,
    request: *const ViemInsertTable,
    output: *mut ViemCoreOutcome,
) -> ViemStatus {
    ffi_boundary(|| {
        let request = unsafe { read_core_request(request, output)? };
        if !(1..=20).contains(&request.columns)
            || !(1..=50).contains(&request.body_rows)
            || request.include_header > 1
        {
            return Err(ViemStatus::InvalidArgument);
        }
        unsafe { clear_outcome(output)? };
        let result = with_core_mut(handle, |core| {
            let selection = core
                .list_selection_identity(ViewId(view))
                .map_err(core_status)?;
            validate_logical_selection_identity(
                request.expected_selection,
                logical_selection_identity_to_ffi(&selection)?,
            )?;
            dispatch_event(
                core,
                view,
                CoreEvent::TableEdit {
                    document: selection.document(),
                    revision: selection.revision(),
                    intent: {
                        let range = selection.range();
                        let columns = request.columns as usize;
                        let body_rows = request.body_rows as usize;
                        if request.include_header != 0 {
                            TableEditIntent::Insert {
                                range,
                                columns,
                                body_rows,
                            }
                        } else {
                            TableEditIntent::InsertHeaderless {
                                range,
                                columns,
                                body_rows,
                            }
                        }
                    },
                },
            )
        })?;
        unsafe { output.write(result) };
        Ok(())
    })
}
/// # Safety
/// Request and output must be valid, aligned, and disjoint.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_table_action(
    handle: ViemCoreHandle,
    view: ViemViewId,
    request: *const ViemTableAction,
    output: *mut ViemCoreOutcome,
) -> ViemStatus {
    ffi_boundary(|| {
        let request = unsafe { read_core_request(request, output)? };
        if request.expected.flags
                & !(VIEM_TABLE_IN_TABLE
                    | VIEM_TABLE_HEADER
                    | VIEM_TABLE_ROW_SELECTION
                    | VIEM_TABLE_COLUMN_SELECTION | VIEM_TABLE_CELL_SELECTED | VIEM_TABLE_HTML
                    | VIEM_TABLE_CAN_MERGE | VIEM_TABLE_CAN_SPLIT_HORIZONTAL | VIEM_TABLE_CAN_SPLIT_VERTICAL)
                != 0
            || request.expected.flags & VIEM_TABLE_IN_TABLE == 0
            || request.expected.alignment > VIEM_TABLE_ALIGN_MIXED
            || (request.action != VIEM_TABLE_SET_ALIGNMENT && request.alignment != 0)
            || request.alignment > VIEM_TABLE_ALIGN_RIGHT
        {
            return Err(ViemStatus::InvalidArgument);
        }
        unsafe { clear_outcome(output)? };
        let result = with_core_mut(handle, |core| {
            let selection = core
                .list_selection_identity(ViewId(view))
                .map_err(core_status)?;
            validate_logical_selection_identity(
                request.expected.selection,
                logical_selection_identity_to_ffi(&selection)?,
            )?;
            let projection = core.document().projection();
            let table = projection
                .table_by_id(request.expected.table_id)
                .ok_or(ViemStatus::StaleRevision)?;
            let (_, editable) = projection
                .table_at(table.range.start)
                .and_then(|root| root.at_offset_with_editability(table.range.start, Some(table.id)))
                .ok_or(ViemStatus::StaleRevision)?;
            if !editable {
                return Err(ViemStatus::UnsupportedOperation);
            }
            let checked = |value| usize::try_from(value).map_err(|_| ViemStatus::LengthOverflow);
            let row = checked(request.expected.row)?;
            let column = checked(request.expected.column)?;
            let rows = row..checked(request.expected.row_end)?;
            let columns = column..checked(request.expected.column_end)?;
            let selected = request.expected.flags & VIEM_TABLE_CELL_SELECTED != 0;
            let selection_flags =
                request.expected.flags & (VIEM_TABLE_ROW_SELECTION | VIEM_TABLE_COLUMN_SELECTION);
            if rows.is_empty()
                || columns.is_empty()
                || !selected && (rows.len() != 1 || columns.len() != 1)
            {
                return Err(ViemStatus::InvalidArgument);
            }
            if rows.end > table.rows.len()
                || columns.end > table.columns.len()
                || request.expected.rows != table.rows.len() as u64
                || request.expected.columns != table.columns.len() as u64
            {
                return Err(ViemStatus::StaleRevision);
            }
            if selected || selection_flags != 0 {
                let extent = core
                    .table_selection(ViewId(view))
                    .map_err(core_status)?
                    .ok_or(ViemStatus::StaleRevision)?;
                let mut actual = 0;
                if extent.columns() == (0..table.columns.len()) {
                    actual |= VIEM_TABLE_ROW_SELECTION;
                }
                if extent.rows() == (0..table.rows.len()) {
                    actual |= VIEM_TABLE_COLUMN_SELECTION;
                }
                if !selected
                    || extent.table != table.id
                    || extent.rows() != rows
                    || extent.columns() != columns
                    || actual != selection_flags
                {
                    return Err(ViemStatus::StaleRevision);
                }
            }
            let alignment = if selected {
                group_alignment(&table.columns[columns.clone()])
            } else {
                alignment_to_ffi(table.cell_alignment(row, column))
            };
            let available = if selected || selection.kind() == LogicalSelectionKind::None {
                cell_capabilities(table, rows.clone(), columns.clone())
            } else {
                0
            };
            if request.expected.alignment != alignment
                || (request.expected.flags & VIEM_TABLE_HEADER != 0)
                    != table.cell_header(row, column)
                || (request.expected.flags & VIEM_TABLE_HTML != 0) != table.html.is_some()
                || request.expected.flags
                    & (VIEM_TABLE_CAN_MERGE
                        | VIEM_TABLE_CAN_SPLIT_HORIZONTAL
                        | VIEM_TABLE_CAN_SPLIT_VERTICAL)
                    != available
            {
                return Err(ViemStatus::StaleRevision);
            }
            if request.action == VIEM_TABLE_MERGE
                && (!selected || available & VIEM_TABLE_CAN_MERGE == 0)
                || request.action == VIEM_TABLE_SPLIT_HORIZONTAL
                    && available & VIEM_TABLE_CAN_SPLIT_HORIZONTAL == 0
                || request.action == VIEM_TABLE_SPLIT_VERTICAL
                    && available & VIEM_TABLE_CAN_SPLIT_VERTICAL == 0
                || request.action == VIEM_TABLE_INSERT_ROW_ABOVE && row == 0 && table.html.is_none()
                || request.action == VIEM_TABLE_SET_ALIGNMENT
                    && selection_flags != 0
                    && selection_flags & VIEM_TABLE_COLUMN_SELECTION == 0
            {
                return Err(ViemStatus::UnsupportedOperation);
            }
            let group = match request.action {
                VIEM_TABLE_INSERT_ROW_ABOVE => Some((VIEM_TABLE_ROW_SELECTION, TableSelectionAction::InsertRowAbove)),
                VIEM_TABLE_INSERT_ROW_BELOW => Some((VIEM_TABLE_ROW_SELECTION, TableSelectionAction::InsertRowBelow)),
                VIEM_TABLE_DELETE_ROW => Some((VIEM_TABLE_ROW_SELECTION, TableSelectionAction::DeleteRows)),
                VIEM_TABLE_INSERT_COLUMN_LEFT => Some((VIEM_TABLE_COLUMN_SELECTION, TableSelectionAction::InsertColumnLeft)),
                VIEM_TABLE_INSERT_COLUMN_RIGHT => Some((VIEM_TABLE_COLUMN_SELECTION, TableSelectionAction::InsertColumnRight)),
                VIEM_TABLE_DELETE_COLUMN => Some((VIEM_TABLE_COLUMN_SELECTION, TableSelectionAction::DeleteColumns)),
                VIEM_TABLE_SET_ALIGNMENT => Some((
                    VIEM_TABLE_COLUMN_SELECTION,
                    TableSelectionAction::SetAlignment(alignment_from_ffi(request.alignment)?),
                )),
                _ => None,
            };
            if let Some((_, action)) = group.filter(|(flag, _)| selection_flags & flag != 0) {
                return dispatch_event(core, view, CoreEvent::TableSelectionEdit { expected: selection, action });
            }
            let rtl = table.html.as_ref().is_some_and(|html| html.rtl);
            let table = table.id;
            let intent = match request.action {
                VIEM_TABLE_INSERT_ROW_ABOVE => TableEditIntent::InsertRow {
                    table,
                    row,
                    after: false,
                },
                VIEM_TABLE_INSERT_ROW_BELOW => TableEditIntent::InsertRow {
                    table,
                    row,
                    after: true,
                },
                VIEM_TABLE_DELETE_ROW => TableEditIntent::DeleteRows {
                    table,
                    rows: row..row + 1,
                },
                VIEM_TABLE_INSERT_COLUMN_LEFT | VIEM_TABLE_INSERT_COLUMN_RIGHT => {
                    TableEditIntent::InsertColumn {
                        table,
                        column,
                        after: (request.action == VIEM_TABLE_INSERT_COLUMN_RIGHT) != rtl,
                    }
                }
                VIEM_TABLE_DELETE_COLUMN => TableEditIntent::DeleteColumns {
                    table,
                    columns: column..column + 1,
                },
                VIEM_TABLE_SET_ALIGNMENT => TableEditIntent::SetAlignment {
                    table,
                    columns,
                    alignment: alignment_from_ffi(request.alignment)?,
                },
                VIEM_TABLE_CLEAR_CELL => TableEditIntent::ClearCells { table, rows, columns },
                VIEM_TABLE_MERGE => TableEditIntent::Merge { table, rows, columns },
                VIEM_TABLE_SPLIT_HORIZONTAL | VIEM_TABLE_SPLIT_VERTICAL => TableEditIntent::Split {
                    table,
                    row,
                    column,
                    horizontal: request.action == VIEM_TABLE_SPLIT_HORIZONTAL,
                },
                _ => return Err(ViemStatus::InvalidArgument),
            };
            dispatch_event(
                core,
                view,
                CoreEvent::TableEdit {
                    document: selection.document(),
                    revision: selection.revision(),
                    intent,
                },
            )
        })?;
        unsafe { output.write(result) };
        Ok(())
    })
}
fn cell_rect(r: crate::layout::LayoutRect) -> ViemLayoutRect {
    ViemLayoutRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

fn export_cell(
    table: &MarkdownTable,
    editable: bool,
    row: usize,
    column: usize,
) -> Result<ViemTableCell, ViemStatus> {
    let model = table
        .rows
        .get(row)
        .and_then(|r| r.cells.get(column))
        .ok_or(ViemStatus::StaleRevision)?;
    let mut flags = table_flags(table, editable);
    if table.cell_header(row, column) {
        flags |= VIEM_TABLE_HEADER;
        if model.html.as_ref().is_some_and(|h| h.row_header) {
            flags |= VIEM_TABLE_ROW_HEADER;
        }
    }
    Ok(ViemTableCell {
        row_span: model.html.as_ref().map_or(1, |h| h.rowspan as u32),
        column_span: model.html.as_ref().map_or(1, |h| h.colspan as u32),
        table_id: table.id,
        row: row as u64,
        column: column as u64,
        cell_id: model.id,
        text_start: model.range.start as u64,
        text_end: model.range.end as u64,
        alignment: alignment_to_ffi(table.cell_alignment(row, column)),
        flags,
        ..Default::default()
    })
}

/// # Safety
/// All pointer regions must be valid, aligned, and pairwise disjoint. Null
/// output is allowed only with zero capacity; the required count is always set.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_copy_table_cells(
    handle: ViemCoreHandle,
    view: ViemViewId,
    expected: *const ViemLayoutSnapshotIdentity,
    output: *mut ViemTableCell,
    capacity: u64,
    required: *mut u64,
) -> ViemStatus {
    ffi_boundary(|| {
        validate_disjoint_regions(&[
            typed_pointer_region(expected, 1)?,
            typed_pointer_region(output, capacity)?,
            typed_pointer_region(required, 1)?,
        ])?;
        let expected = unsafe { expected.read() };
        unsafe { required.write(0) };
        with_core(handle, |core| {
            let snapshot = current_ffi_layout_snapshot(core, ViewId(view))?;
            validate_snapshot_identity(expected, snapshot, ViewId(view))?;
            let cells = snapshot.table_cells();
            unsafe { required.write(cells.len() as u64) };
            if capacity < cells.len() as u64 {
                return Err(ViemStatus::BufferTooSmall);
            }
            let selected = core.table_selection(ViewId(view)).map_err(core_status)?;
            let table_rects: std::collections::HashMap<_, _> = snapshot
                .tables()
                .iter()
                .map(|table| (table.table_id, table.rect))
                .collect();
            // Validate every dependency before touching caller cell storage. A
            // failed geometry export must not leave a partially current array.
            let mut export = Vec::new();
            export
                .try_reserve_exact(cells.len())
                .map_err(|_| ViemStatus::ResourceExhausted)?;
            for cell in cells {
                let outer = core
                    .document()
                    .projection()
                    .table_at(cell.text_range.start)
                    .ok_or(ViemStatus::StaleRevision)?;
                let (table, editable) = outer
                    .at_offset_with_editability(cell.text_range.start, Some(cell.table_id))
                    .ok_or(ViemStatus::StaleRevision)?;
                let table_rect = *table_rects
                    .get(&cell.table_id)
                    .ok_or(ViemStatus::StaleRevision)?;
                let mut item = export_cell(table, editable, cell.row, cell.column)?;
                if item.cell_id != cell.cell_id
                    || item.text_start != cell.text_range.start as u64
                    || item.text_end != cell.text_range.end as u64
                {
                    return Err(ViemStatus::StaleRevision);
                }
                item.rect = cell_rect(cell.rect);
                item.table_rect = cell_rect(table_rect);
                if selected.as_ref().is_some_and(|s| {
                    s.table == cell.table_id
                        && s.rows().contains(&cell.row)
                        && s.columns().contains(&cell.column)
                }) {
                    item.flags |= VIEM_TABLE_CELL_SELECTED;
                }
                export.push(item);
            }
            if !export.is_empty() {
                unsafe { std::ptr::copy_nonoverlapping(export.as_ptr(), output, export.len()) };
            }
            Ok(())
        })
    })
}
/// Resolve a visible origin's header references only when an accessibility
/// client asks. An offscreen header retains its logical identity and range
/// but does not acquire fabricated geometry.
///
/// # Safety
/// All pointer regions must be valid, aligned and pairwise disjoint. Null
/// output is allowed only with zero capacity.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_copy_table_headers(
    handle: ViemCoreHandle,
    view: ViemViewId,
    expected: *const ViemLayoutSnapshotIdentity,
    table_id: u64,
    cell_id: u64,
    output: *mut ViemTableCell,
    capacity: u64,
    required: *mut u64,
) -> ViemStatus {
    ffi_boundary(|| {
        validate_disjoint_regions(&[
            typed_pointer_region(expected, 1)?,
            typed_pointer_region(output, capacity)?,
            typed_pointer_region(required, 1)?,
        ])?;
        let expected = unsafe { expected.read() };
        unsafe { required.write(0) };
        with_core(handle, |core| {
            let snapshot = current_ffi_layout_snapshot(core, ViewId(view))?;
            validate_snapshot_identity(expected, snapshot, ViewId(view))?;
            let cells = snapshot.table_cells();
            let target = cells
                .iter()
                .find(|c| c.table_id == table_id && c.cell_id == cell_id)
                .ok_or(ViemStatus::StaleRevision)?;
            let outer = core
                .document()
                .projection()
                .table_at(target.text_range.start)
                .ok_or(ViemStatus::StaleRevision)?;
            let (table, editable) = outer
                .at_offset_with_editability(target.text_range.start, Some(table_id))
                .ok_or(ViemStatus::StaleRevision)?;
            let headers = table.associated_headers(target.row, target.column);
            unsafe { required.write(headers.len() as u64) };
            if capacity < headers.len() as u64 {
                return Err(ViemStatus::BufferTooSmall);
            }
            let table_rect = snapshot
                .tables()
                .iter()
                .find(|grid| grid.table_id == table_id)
                .ok_or(ViemStatus::StaleRevision)?;
            let mut export = Vec::new();
            export
                .try_reserve_exact(headers.len())
                .map_err(|_| ViemStatus::ResourceExhausted)?;
            for (row, column) in headers {
                let mut item = export_cell(table, editable, row, column)?;
                item.table_rect = cell_rect(table_rect.rect);
                // collect_cells orders materialized origins by table, row and column.
                if let Ok(index) = cells.binary_search_by_key(&(table_id, row, column), |cell| {
                    (cell.table_id, cell.row, cell.column)
                }) {
                    item.rect = cell_rect(cells[index].rect);
                }
                export.push(item);
            }
            if !export.is_empty() {
                unsafe { std::ptr::copy_nonoverlapping(export.as_ptr(), output, export.len()) };
            }
            Ok(())
        })
    })
}

/// # Safety
/// Output must be valid writable aligned storage.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_table_selection(
    handle: ViemCoreHandle,
    view: ViemViewId,
    output: *mut ViemTableSelection,
) -> ViemStatus {
    ffi_boundary(|| {
        typed_pointer_region(output, 1)?;
        unsafe { output.write(ViemTableSelection::default()) };
        let value = with_core(handle, |core| {
            let mut value = ViemTableSelection {
                document_id: core.document().id().0,
                document_revision: core.document().revision().0,
                ..Default::default()
            };
            if let Some(s) = core.table_selection(ViewId(view)).map_err(core_status)? {
                value.active = 1;
                value.table_id = s.table;
                value.anchor_row = s.anchor_row as u64;
                value.anchor_column = s.anchor_column as u64;
                value.active_row = s.active_row as u64;
                value.active_column = s.active_column as u64;
            }
            Ok(value)
        })?;
        unsafe { output.write(value) };
        Ok(())
    })
}
/// # Safety
/// Request and output must be valid, aligned, and disjoint.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_select_table_cells(
    handle: ViemCoreHandle,
    view: ViemViewId,
    request: *const ViemTableSelection,
    output: *mut ViemCoreOutcome,
) -> ViemStatus {
    ffi_boundary(|| {
        let request = unsafe { read_core_request(request, output)? };
        if request.active > 1 {
            return Err(ViemStatus::InvalidArgument);
        }
        unsafe { clear_outcome(output)? };
        let value = with_core_mut(handle, |core| {
            let checked = |value| usize::try_from(value).map_err(|_| ViemStatus::LengthOverflow);
            let selected = if request.active == 0 {
                None
            } else {
                Some(crate::command::TableSelectionExtent {
                    table: request.table_id,
                    anchor_row: checked(request.anchor_row)?,
                    anchor_column: checked(request.anchor_column)?,
                    active_row: checked(request.active_row)?,
                    active_column: checked(request.active_column)?,
                })
            };
            let outcome = core
                .select_table_cells(
                    ViewId(view),
                    DocumentId(request.document_id),
                    Revision(request.document_revision),
                    selected,
                )
                .map_err(core_status)?;
            summarize_core_outcome(core, ViewId(view), Some(&outcome))
        })?;
        unsafe { output.write(value) };
        Ok(())
    })
}

fn checked_table_selection(
    core: &Core<CTextMeasurementProvider>,
    view: ViewId,
    expected: ViemTableSelection,
) -> Result<crate::command::TableSelectionExtent, ViemStatus> {
    if expected.active != 1 {
        return Err(ViemStatus::InvalidArgument);
    }
    if expected.document_id != core.document().id().0
        || expected.document_revision != core.document().revision().0
    {
        return Err(ViemStatus::StaleRevision);
    }
    let actual = core
        .table_selection(view)
        .map_err(core_status)?
        .ok_or(ViemStatus::StaleRevision)?;
    if actual.table != expected.table_id
        || actual.anchor_row as u64 != expected.anchor_row
        || actual.anchor_column as u64 != expected.anchor_column
        || actual.active_row as u64 != expected.active_row
        || actual.active_column as u64 != expected.active_column
    {
        return Err(ViemStatus::StaleRevision);
    }
    Ok(actual)
}

/// Read the complete selected matrix as TSV without changing clipboard/registers.
/// # Safety
/// Pointer regions must be valid, aligned, and pairwise disjoint. Null output
/// is valid only with zero capacity. No output bytes are written on failure.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_copy_table_selection_text(
    handle: ViemCoreHandle,
    view: ViemViewId,
    expected: *const ViemTableSelection,
    output: *mut u8,
    capacity: u64,
    required: *mut u64,
) -> ViemStatus {
    ffi_boundary(|| {
        validate_disjoint_regions(&[
            typed_pointer_region(expected, 1)?,
            typed_pointer_region(output, capacity)?,
            typed_pointer_region(required, 1)?,
        ])?;
        let expected = unsafe { expected.read() };
        unsafe { required.write(0) };
        with_core(handle, |core| {
            let selection = checked_table_selection(core, ViewId(view), expected)?;
            let (_, text) = core
                .document()
                .table_clipboard_fragment(selection.table, selection.rows(), selection.columns())
                .map_err(document_status)?;
            unsafe { required.write(text.len() as u64) };
            if capacity < text.len() as u64 {
                return Err(ViemStatus::BufferTooSmall);
            }
            if !text.is_empty() {
                unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), output, text.len()) };
            }
            Ok(())
        })
    })
}

/// Read every selected cell's logical range, in row-major order. This includes
/// offscreen and empty cells and never expands the selection to a text hull.
/// # Safety
/// Pointer regions must be valid, aligned, and pairwise disjoint. Null output
/// is valid only with zero capacity. No output ranges are written on failure.
#[no_mangle]
pub unsafe extern "C" fn viem_core_view_copy_table_selection_ranges(
    handle: ViemCoreHandle,
    view: ViemViewId,
    expected: *const ViemTableSelection,
    output: *mut ViemFormattedUtf8Range,
    capacity: u64,
    required: *mut u64,
) -> ViemStatus {
    ffi_boundary(|| {
        validate_disjoint_regions(&[
            typed_pointer_region(expected, 1)?,
            typed_pointer_region(output, capacity)?,
            typed_pointer_region(required, 1)?,
        ])?;
        let expected = unsafe { expected.read() };
        unsafe { required.write(0) };
        with_core(handle, |core| {
            let selection = checked_table_selection(core, ViewId(view), expected)?;
            let table = core
                .document()
                .projection()
                .table_by_id(selection.table)
                .ok_or(ViemStatus::StaleRevision)?;
            // Expose one range per origin, including authored empty cells.
            // Unwritten trailing pipe cells are editable. HTML holes and
            // covered slots have no separate selection or accessibility stop.
            let origin =
                |cell: &crate::document::MarkdownTableCell| table.html.is_none() || !cell.missing;
            let count = if table.html.is_some() {
                selection
                    .rows()
                    .map(|row| {
                        table.rows[row].cells[selection.columns()]
                            .iter()
                            .filter(|cell| origin(cell))
                            .count()
                    })
                    .sum()
            } else {
                selection
                    .rows()
                    .len()
                    .checked_mul(selection.columns().len())
                    .ok_or(ViemStatus::LengthOverflow)?
            };
            unsafe { required.write(count as u64) };
            if capacity < count as u64 {
                return Err(ViemStatus::BufferTooSmall);
            }
            let identity = formatted_snapshot_identity(core.document());
            let mut index = 0;
            for row in selection.rows() {
                for column in selection.columns() {
                    let cell = &table.rows[row].cells[column];
                    if !origin(cell) {
                        continue;
                    }
                    let range = &cell.range;
                    unsafe {
                        output.add(index).write(ViemFormattedUtf8Range {
                            identity,
                            utf8_start: range.start as u64,
                            utf8_end: range.end as u64,
                        });
                    }
                    index += 1;
                }
            }
            Ok(())
        })
    })
}
