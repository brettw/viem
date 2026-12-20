//! Table ABI transactions, exact identities, buffer ownership and geometry.
use super::ffi_core_surface::{table_ffi_fixture, TableFfiFixture};
use std::ptr;
use viem_core::ffi::*;

const TABLE: &[u8] =
    b"| A | B | C |\n| :-- | :-: | --: |\n| one | two | three |\n| four | five | six |";
fn context(f: &TableFfiFixture) -> ViemTableContext {
    let mut out = ViemTableContext::default();
    assert_eq!(
        unsafe { viem_core_view_table_context(f.handle, f.view, &mut out) },
        ViemStatus::Ok
    );
    out
}

#[test]
fn quote_toggle_abi_checks_selection_identity_and_preserves_heading() {
    let f = table_ffi_fixture(b"# Heading", VIEM_FORMAT_MARKDOWN);
    let mut request = ViemSetBlockQuote {
        enabled: 1,
        expected_selection: context(&f).selection,
    };
    let mut outcome = ViemCoreOutcome::default();
    assert_eq!(unsafe { viem_core_view_set_block_quote(f.handle, f.view, &request, &mut outcome) }, ViemStatus::Ok);
    assert_eq!(source(&f), b"> # Heading");
    request.enabled = 0;
    assert_ne!(unsafe { viem_core_view_set_block_quote(f.handle, f.view, &request, &mut outcome) }, ViemStatus::Ok);
    assert_eq!(source(&f), b"> # Heading");
    request.expected_selection = context(&f).selection;
    request.enabled = 2;
    assert_eq!(unsafe { viem_core_view_set_block_quote(f.handle, f.view, &request, &mut outcome) }, ViemStatus::InvalidArgument);
    request.enabled = 0;
    assert_eq!(unsafe { viem_core_view_set_block_quote(f.handle, f.view, &request, &mut outcome) }, ViemStatus::Ok);
    assert_eq!(source(&f), b"# Heading");
}
fn state(f: &TableFfiFixture) -> ViemDocumentState {
    let mut out = ViemDocumentState::default();
    assert_eq!(
        unsafe { viem_core_document_state(f.handle, &mut out) },
        ViemStatus::Ok
    );
    out
}
fn source(f: &TableFfiFixture) -> Vec<u8> {
    let revision = state(f).document_revision;
    let mut count = 0;
    let result =
        unsafe { viem_core_copy_source_bytes(f.handle, revision, ptr::null_mut(), 0, &mut count) };
    assert!(matches!(
        result,
        ViemStatus::Ok | ViemStatus::BufferTooSmall
    ));
    let mut out = vec![0; count as usize];
    assert_eq!(
        unsafe {
            viem_core_copy_source_bytes(f.handle, revision, out.as_mut_ptr(), count, &mut count)
        },
        ViemStatus::Ok
    );
    out
}
fn info(f: &TableFfiFixture) -> ViemLayoutSnapshotInfo {
    let mut info = ViemLayoutSnapshotInfo::default();
    assert_eq!(
        unsafe { viem_core_view_layout_snapshot_info(f.handle, f.view, &mut info) },
        ViemStatus::Ok
    );
    info
}
fn cells(f: &TableFfiFixture) -> Vec<ViemTableCell> {
    let identity = info(f).identity;
    let mut count = 0;
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_cells(
                f.handle,
                f.view,
                &identity,
                ptr::null_mut(),
                0,
                &mut count,
            )
        },
        ViemStatus::BufferTooSmall
    );
    let mut cells = vec![ViemTableCell::default(); count as usize];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_cells(
                f.handle,
                f.view,
                &identity,
                cells.as_mut_ptr(),
                count,
                &mut count,
            )
        },
        ViemStatus::Ok
    );
    cells
}
fn headers(f: &TableFfiFixture, cell: &ViemTableCell) -> Vec<ViemTableCell> {
    let identity = info(f).identity;
    let mut count = 0;
    let status = unsafe {
        viem_core_view_copy_table_headers(
            f.handle, f.view, &identity, cell.table_id, cell.cell_id,
            ptr::null_mut(), 0, &mut count,
        )
    };
    if count == 0 {
        assert_eq!(status, ViemStatus::Ok);
        return Vec::new();
    }
    assert_eq!(status, ViemStatus::BufferTooSmall);
    let mut result = vec![ViemTableCell::default(); count as usize];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_headers(
                f.handle, f.view, &identity, cell.table_id, cell.cell_id,
                result.as_mut_ptr(), count, &mut count,
            )
        },
        ViemStatus::Ok
    );
    result
}

#[test]
fn header_scopes_respect_groups_and_do_not_infer_by_first_row_alone() {
    let f = table_ffi_fixture(
        br#"<table><colgroup span="2"></colgroup><colgroup></colgroup>
<thead><tr><th scope="colgroup">A</th><th scope="col">B</th><th scope="col">C</th></tr></thead>
<tbody><tr><th scope="rowgroup">D</th><td>1</td><td>2</td></tr>
<tr><th scope="row">E</th><td>3</td><td>4</td></tr></tbody>
<tbody><tr><td>5</td><td>6</td><td>7</td></tr></tbody></table>"#,
        VIEM_FORMAT_MARKDOWN,
    );
    let all = cells(&f);
    assert_eq!(all.len(), 12);
    assert_eq!(headers(&f, &all[7]), [all[0], all[1], all[3], all[6]]);
    assert_ne!(all[3].flags & VIEM_TABLE_ROW_HEADER, 0);
    assert_eq!(all[0].flags & VIEM_TABLE_ROW_HEADER, 0);
    assert_eq!(headers(&f, &all[11]), [all[2]]);
}

#[test]
fn explicit_headers_resolve_once_in_their_grid_and_reject_stale_geometry() {
    let f = table_ffi_fixture(
        br#"<table><tr><th id="a" colspan="2">A</th><th id="dup">B</th><th id="dup">C</th></tr>
<tr><th id="r" scope="row">D</th><td headers="r unknown a dup r">E</td>
<td headers="dup missing">F</td><td headers="">G</td></tr></table>"#,
        VIEM_FORMAT_MARKDOWN,
    );
    let all = cells(&f);
    assert_eq!(all.len(), 7);
    assert_eq!(headers(&f, &all[4]), [all[3], all[0]]);
    assert!(headers(&f, &all[5]).is_empty());
    assert!(headers(&f, &all[6]).is_empty());
    let mut stale = info(&f).identity;
    stale.layout_revision += 1;
    let mut count = 123;
    let mut sentinel = all[4];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_headers(
                f.handle, f.view, &stale, all[4].table_id, all[4].cell_id,
                &mut sentinel, 1, &mut count,
            )
        },
        ViemStatus::StaleRevision
    );
    assert_eq!(count, 0);
    assert_eq!(sentinel, all[4]);
}

#[test]
fn nested_headers_do_not_resolve_ids_from_their_parent_grid() {
    let f = table_ffi_fixture(
        br#"<table><tr><th id="outer">O</th><td><table><tr><th id="inner">I</th></tr>
<tr><td headers="outer inner">N</td></tr></table></td></tr></table>"#,
        VIEM_FORMAT_MARKDOWN,
    );
    let all = cells(&f);
    let inner = all.iter().find(|cell| cell.row == 1).unwrap();
    let header = all.iter().find(|cell| cell.row == 0 && cell.table_id == inner.table_id).unwrap();
    assert_eq!(headers(&f, inner), [*header]);
    assert_eq!(inner.flags & VIEM_TABLE_READ_ONLY, 0);
}

fn select(f: &TableFfiFixture) -> ViemTableSelection {
    let c = context(f);
    ViemTableSelection {
        active: 1,
        document_id: c.selection.document_id,
        document_revision: c.selection.document_revision,
        table_id: c.table_id,
        anchor_row: 2,
        anchor_column: 2,
        active_row: 0,
        active_column: 1,
    }
}
fn action(c: ViemTableContext, action: u32) -> ViemTableAction {
    ViemTableAction {
        action,
        expected: c,
        ..Default::default()
    }
}

#[test]
fn insertion_rejects_invalid_sizes_and_stale_picker_without_changes() {
    for format in [VIEM_FORMAT_MARKDOWN] {
        let f = table_ffi_fixture(b"alpha beta", format);
        let original = context(&f);
        assert_eq!(original.flags, VIEM_TABLE_CAN_INSERT);
        let valid = ViemInsertTable {
            expected_selection: original.selection,
            columns: 3,
            include_header: 1, body_rows: 4,
        };
        for invalid in [
            ViemInsertTable {
                columns: 0,
                ..valid
            },
            ViemInsertTable {
                columns: 21,
                ..valid
            },
            ViemInsertTable {
                body_rows: 0,
                ..valid
            },
            ViemInsertTable {
                body_rows: 51,
                ..valid
            },
        ] {
            let mut out = ViemCoreOutcome::default();
            assert_eq!(
                unsafe { viem_core_view_insert_table(f.handle, f.view, &invalid, &mut out) },
                ViemStatus::InvalidArgument
            );
            assert_eq!(context(&f), original);
            assert_eq!(source(&f), b"alpha beta");
        }
        let mut out = ViemCoreOutcome::default();
        let place = ViemPlaceCursor {
            document_revision: original.selection.document_revision,
            text_offset: 3,
            affinity: VIEM_BOUNDARY_AFFINITY_DOWNSTREAM,
            ..Default::default()
        };
        assert_eq!(
            unsafe { viem_core_view_place_cursor(f.handle, f.view, &place, &mut out) },
            ViemStatus::Ok
        );
        let moved = context(&f);
        assert_eq!(
            unsafe { viem_core_view_insert_table(f.handle, f.view, &valid, &mut out) },
            ViemStatus::StaleRevision
        );
        assert_eq!(context(&f), moved);
        assert_eq!(source(&f), b"alpha beta");
        let current = ViemInsertTable {
            expected_selection: moved.selection,
            ..valid
        };
        assert_eq!(
            unsafe { viem_core_view_insert_table(f.handle, f.view, &current, &mut out) },
            ViemStatus::Ok
        );
        assert_ne!(source(&f), b"alpha beta");
    }
}

#[test]
fn exact_context_actions_validate_fields_and_header_constraints() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    let original = context(&f);
    assert_eq!(
        (
            original.rows,
            original.columns,
            original.row,
            original.column
        ),
        (3, 3, 0, 0)
    );
    assert_eq!(original.flags, VIEM_TABLE_IN_TABLE | VIEM_TABLE_HEADER | VIEM_TABLE_CAN_SPLIT_HORIZONTAL | VIEM_TABLE_CAN_SPLIT_VERTICAL);
    assert_eq!(original.alignment, VIEM_TABLE_ALIGN_LEFT);
    let mut out = ViemCoreOutcome::default();
    let valid = action(original, VIEM_TABLE_INSERT_ROW_BELOW);
    for invalid in [
        ViemTableAction {
            action: 99,
            ..valid
        },
        ViemTableAction {
            alignment: 1,
            ..valid
        },
        ViemTableAction {
            expected: ViemTableContext {
                flags: original.flags | 1024,
                ..original
            },
            ..valid
        },
    ] {
        assert_eq!(
            unsafe { viem_core_view_table_action(f.handle, f.view, &invalid, &mut out) },
            ViemStatus::InvalidArgument
        );
        assert_eq!(source(&f), TABLE);
        assert_eq!(context(&f), original);
    }
    for wrong in [
        ViemTableContext {
            rows: 9,
            ..original
        },
        ViemTableContext {
            table_id: u64::MAX,
            ..original
        },
        ViemTableContext {
            alignment: VIEM_TABLE_ALIGN_CENTER,
            ..original
        },
        ViemTableContext {
            flags: VIEM_TABLE_IN_TABLE,
            ..original
        },
    ] {
        assert_eq!(
            unsafe {
                viem_core_view_table_action(
                    f.handle,
                    f.view,
                    &action(wrong, VIEM_TABLE_CLEAR_CELL),
                    &mut out,
                )
            },
            ViemStatus::StaleRevision
        );
        assert_eq!(source(&f), TABLE);
    }
    assert_eq!(
        unsafe {
            viem_core_view_table_action(
                f.handle,
                f.view,
                &action(original, VIEM_TABLE_INSERT_ROW_ABOVE),
                &mut out,
            )
        },
        ViemStatus::UnsupportedOperation
    );
    assert_eq!(
        unsafe { viem_core_view_table_action(f.handle, f.view, &valid, &mut out) },
        ViemStatus::Ok
    );
    assert_eq!(context(&f).rows, 4);
    let after = source(&f);
    assert_eq!(
        unsafe { viem_core_view_table_action(f.handle, f.view, &valid, &mut out) },
        ViemStatus::StaleRevision
    );
    assert_eq!(source(&f), after);
}

#[test]
fn geometry_is_snapshot_bound_and_short_or_aliased_buffers_are_untouched() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    let identity = info(&f).identity;
    let all = cells(&f);
    assert_eq!(all.len(), 9);
    assert!(all
        .iter()
        .all(|c| c.rect.width > 0.0 && c.rect.height > 0.0));
    assert_eq!(all[0].rect.y, all[2].rect.y);
    assert_eq!(all[0].table_rect, all[8].table_rect);
    let sentinel = ViemTableCell {
        cell_id: u64::MAX,
        ..Default::default()
    };
    let mut small = [sentinel; 1];
    let mut required = 99;
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_cells(
                f.handle,
                f.view,
                &identity,
                small.as_mut_ptr(),
                1,
                &mut required,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(required, 9);
    assert_eq!(small, [sentinel]);
    let stale = ViemLayoutSnapshotIdentity {
        layout_revision: identity.layout_revision + 1,
        ..identity
    };
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_cells(
                f.handle,
                f.view,
                &stale,
                small.as_mut_ptr(),
                1,
                &mut required,
            )
        },
        ViemStatus::StaleRevision
    );
    assert_eq!(required, 0);
    assert_eq!(small, [sentinel]);
    let mut backing = [0u64; 128];
    let p = backing.as_mut_ptr();
    unsafe {
        (p as *mut ViemLayoutSnapshotIdentity).write(identity);
    }
    let saved = backing;
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_cells(f.handle, f.view, p.cast(), p.cast(), 9, &mut required)
        },
        ViemStatus::InvalidArgument
    );
    assert_eq!(backing, saved);
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_cells(f.handle, f.view, p.cast(), ptr::null_mut(), 0, p)
        },
        ViemStatus::InvalidArgument
    );
    assert_eq!(backing, saved);
    assert_eq!(
        unsafe { viem_core_view_copy_table_cells(f.handle, f.view, &identity, p.cast(), 9, p) },
        ViemStatus::InvalidArgument
    );
    assert_eq!(backing, saved);
}

#[test]
fn rectangle_selection_exports_exact_text_and_all_cell_ranges() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    let request = select(&f);
    let mut out = ViemCoreOutcome::default();
    assert_eq!(
        unsafe { viem_core_view_select_table_cells(f.handle, f.view, &request, &mut out) },
        ViemStatus::Ok
    );
    let mut actual = ViemTableSelection::default();
    assert_eq!(
        unsafe { viem_core_view_table_selection(f.handle, f.view, &mut actual) },
        ViemStatus::Ok
    );
    assert_eq!(actual, request);
    assert_eq!(
        context(&f).selection.kind,
        VIEM_LOGICAL_SELECTION_KIND_CELLS
    );
    let all = cells(&f);
    assert_eq!(
        all.iter()
            .filter(|c| c.flags & VIEM_TABLE_CELL_SELECTED != 0)
            .count(),
        6
    );
    let mut count = 0;
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_text(
                f.handle,
                f.view,
                &actual,
                ptr::null_mut(),
                0,
                &mut count,
            )
        },
        ViemStatus::BufferTooSmall
    );
    let mut text = vec![0; count as usize];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_text(
                f.handle,
                f.view,
                &actual,
                text.as_mut_ptr(),
                count,
                &mut count,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(text, b"B\tC\ntwo\tthree\nfive\tsix");
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_ranges(
                f.handle,
                f.view,
                &actual,
                ptr::null_mut(),
                0,
                &mut count,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(count, 6);
    let mut ranges = vec![ViemFormattedUtf8Range::default(); count as usize];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_ranges(
                f.handle,
                f.view,
                &actual,
                ranges.as_mut_ptr(),
                count,
                &mut count,
            )
        },
        ViemStatus::Ok
    );
    for (range, cell) in ranges.iter().zip(all.iter().filter(|c| c.column > 0)) {
        assert_eq!(
            (range.utf8_start, range.utf8_end),
            (cell.text_start, cell.text_end)
        );
    }
    for invalid in [
        ViemTableSelection {
            active: 2,
            ..actual
        },
    ] {
        assert_eq!(
            unsafe { viem_core_view_select_table_cells(f.handle, f.view, &invalid, &mut out) },
            ViemStatus::InvalidArgument
        );
    }
    let stale = ViemTableSelection {
        active_column: 0,
        ..actual
    };
    let mut sentinel = [0xff; 128];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_text(
                f.handle,
                f.view,
                &stale,
                sentinel.as_mut_ptr(),
                128,
                &mut count,
            )
        },
        ViemStatus::StaleRevision
    );
    assert!(sentinel.iter().all(|byte| *byte == 0xff));
    let invalid = ViemTableSelection {
        active_row: 999,
        ..actual
    };
    assert_ne!(
        unsafe { viem_core_view_select_table_cells(f.handle, f.view, &invalid, &mut out) },
        ViemStatus::Ok
    );
    assert_eq!(
        unsafe { viem_core_view_table_selection(f.handle, f.view, &mut actual) },
        ViemStatus::Ok
    );
    assert_eq!(actual, request);
    assert_eq!(source(&f), TABLE);
}

#[test]
fn null_misaligned_and_overlapping_requests_fail_before_mutation() {
    let f = table_ffi_fixture(b"text", VIEM_FORMAT_MARKDOWN);
    let original = context(&f);
    assert_eq!(
        unsafe { viem_core_view_table_context(f.handle, f.view, ptr::null_mut()) },
        ViemStatus::NullPointer
    );
    let mut backing = [0u64; 128];
    let p = backing.as_mut_ptr();
    assert_eq!(
        unsafe { viem_core_view_table_context(f.handle, f.view, p.cast::<u8>().add(1).cast()) },
        ViemStatus::InvalidArgument
    );
    let request = ViemInsertTable {
        expected_selection: original.selection,
        columns: 3,
        include_header: 1, body_rows: 4,
        ..Default::default()
    };
    unsafe {
        (p as *mut ViemInsertTable).write(request);
    }
    let saved = backing;
    assert_eq!(
        unsafe { viem_core_view_insert_table(f.handle, f.view, p.cast(), p.cast()) },
        ViemStatus::InvalidArgument
    );
    assert_eq!(backing, saved);
    assert_eq!(context(&f), original);
    let mut out = original;
    assert_eq!(
        unsafe {
            viem_core_view_table_context_at(
                f.handle,
                f.view,
                original.selection.document_id,
                original.selection.document_revision + 1,
                0,
                0,
                &mut out,
            )
        },
        ViemStatus::StaleRevision
    );
    assert_eq!(out, ViemTableContext::default());
    assert_eq!(source(&f), b"text");
}

#[test]
fn selected_html_ranges_skip_covered_slots_and_holes_but_keep_authored_empty_cells() {
    let f = table_ffi_fixture(
        br#"<table><tr><td colspan="2">A</td></tr>
<tr><td>B</td></tr><tr><td>C</td><td></td></tr></table>"#,
        VIEM_FORMAT_MARKDOWN,
    );
    let all = cells(&f);
    select_cells(&f, (0, 0), (2, 1));
    let mut selection = ViemTableSelection::default();
    assert_eq!(
        unsafe { viem_core_view_table_selection(f.handle, f.view, &mut selection) },
        ViemStatus::Ok
    );
    let mut count = 0;
    let mut ranges = [ViemFormattedUtf8Range::default(); 4];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_ranges(
                f.handle, f.view, &selection, ranges.as_mut_ptr(), 4, &mut count,
            )
        },
        ViemStatus::Ok
    );
    assert_eq!(count, 4);
    assert_eq!(all.len(), 4);
    for (cell, range) in all.iter().zip(ranges) {
        assert_eq!((cell.text_start, cell.text_end), (range.utf8_start, range.utf8_end));
    }
}

#[test]
fn selected_ranges_include_offscreen_cells_and_failed_copies_do_not_write() {
    let mut text = String::from("| A | B |\n| --- | --- |\n");
    for row in 0..350 {
        text.push_str(&format!("| row {row} | value {row} |\n"));
    }
    let f = table_ffi_fixture(text.as_bytes(), VIEM_FORMAT_MARKDOWN);
    let c = context(&f);
    let selection = ViemTableSelection {
        active: 1,
        document_id: c.selection.document_id,
        document_revision: c.selection.document_revision,
        table_id: c.table_id,
        anchor_row: 0,
        anchor_column: 1,
        active_row: 350,
        active_column: 1,
    };
    let mut out = ViemCoreOutcome::default();
    assert_eq!(
        unsafe { viem_core_view_select_table_cells(f.handle, f.view, &selection, &mut out) },
        ViemStatus::Ok
    );
    let mut count = 0;
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_ranges(
                f.handle,
                f.view,
                &selection,
                ptr::null_mut(),
                0,
                &mut count,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(count, 351);
    let sentinel = ViemFormattedUtf8Range {
        utf8_start: u64::MAX,
        ..Default::default()
    };
    let mut short = [sentinel; 2];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_ranges(
                f.handle,
                f.view,
                &selection,
                short.as_mut_ptr(),
                2,
                &mut count,
            )
        },
        ViemStatus::BufferTooSmall
    );
    assert_eq!(short, [sentinel; 2]);
    let mut ranges = vec![ViemFormattedUtf8Range::default(); count as usize];
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_ranges(
                f.handle,
                f.view,
                &selection,
                ranges.as_mut_ptr(),
                count,
                &mut count,
            )
        },
        ViemStatus::Ok
    );
    assert!(ranges
        .windows(2)
        .all(|pair| pair[0].utf8_end < pair[1].utf8_start));
    let mut aliased = selection;
    let p = &mut aliased as *mut ViemTableSelection;
    assert_eq!(
        unsafe {
            viem_core_view_copy_table_selection_text(
                f.handle,
                f.view,
                p,
                ptr::null_mut(),
                0,
                p.cast(),
            )
        },
        ViemStatus::InvalidArgument
    );
    assert_eq!(aliased, selection);
    assert_eq!(source(&f), text.as_bytes());
}

/// A selection reaching into a table from outside selects the whole table,
/// which the exported selection paints as complete cells, as a cell selection is.
#[test]
fn selection_reaching_into_a_table_exports_its_complete_cells() {
    let f = table_ffi_fixture(b"before\n\n| A | longer header |\n| - | - |\n| x | y |\n\nafter", VIEM_FORMAT_MARKDOWN);
    let mut outcome = ViemCoreOutcome::default();
    // From "fore" into "longer header" in the formatted text "before\nA\nlonger header\nx\ny\nafter".
    for (text_offset, flags) in [(2, 0), (12, VIEM_PLACE_CURSOR_EXTEND_SELECTION)] {
        let place = ViemPlaceCursor {
            document_revision: state(&f).document_revision,
            text_offset,
            affinity: VIEM_BOUNDARY_AFFINITY_DOWNSTREAM,
            flags,
            ..Default::default()
        };
        assert_eq!(unsafe { viem_core_view_place_cursor(f.handle, f.view, &place, &mut outcome) }, ViemStatus::Ok);
    }
    let mut info = ViemVisualSelectionInfo::default();
    assert_eq!(unsafe { viem_core_view_visual_selection_info(f.handle, f.view, &mut info) }, ViemStatus::Ok);
    let mut segments = vec![ViemVisualSelectionSegment::default(); info.segment_count as usize];
    let mut rectangles = vec![ViemVisualSelectionRectangle::default(); info.rectangle_count as usize];
    let mut copied = ViemVisualSelectionInfo::default();
    assert_eq!(
        unsafe {
            viem_core_view_copy_visual_selection(f.handle, f.view, &info.identity, segments.as_mut_ptr(),
                segments.len() as u64, rectangles.as_mut_ptr(), rectangles.len() as u64, &mut copied)
        },
        ViemStatus::Ok
    );
    assert_eq!((segments[0].text_start, segments[0].text_end), (2, 26), "the whole table is selected");
    let cells = cells(&f);
    assert_eq!(cells.len(), 4);
    let inside = |inner: &ViemLayoutRect, outer: &ViemLayoutRect| inner.x >= outer.x && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width && inner.y + inner.height <= outer.y + outer.height;
    for cell in &cells {
        let painted = rectangles.iter().filter(|rectangle| inside(&rectangle.rect, &cell.rect)).collect::<Vec<_>>();
        assert_eq!(painted.len(), 1, "cell {},{}: {painted:?}", cell.row, cell.column);
        assert_eq!(painted[0].rect, cell.rect, "cell {},{} is painted completely", cell.row, cell.column);
    }
    assert!(rectangles.len() > cells.len(), "the text before the table keeps its highlight");
}

fn select_cells(f: &TableFfiFixture, anchor: (u64, u64), active: (u64, u64)) {
    let c = context(f);
    let request = ViemTableSelection {
        active: 1,
        document_id: c.selection.document_id,
        document_revision: c.selection.document_revision,
        table_id: c.table_id,
        anchor_row: anchor.0,
        anchor_column: anchor.1,
        active_row: active.0,
        active_column: active.1,
    };
    let mut out = ViemCoreOutcome::default();
    assert_eq!(
        unsafe { viem_core_view_select_table_cells(f.handle, f.view, &request, &mut out) },
        ViemStatus::Ok
    );
}
fn selected_cells(f: &TableFfiFixture) -> Option<((u64, u64), (u64, u64))> {
    let mut value = ViemTableSelection::default();
    assert_eq!(
        unsafe { viem_core_view_table_selection(f.handle, f.view, &mut value) },
        ViemStatus::Ok
    );
    (value.active != 0).then_some((
        (value.anchor_row, value.anchor_column),
        (value.active_row, value.active_column),
    ))
}
fn perform(f: &TableFfiFixture, expected: ViemTableContext, kind: u32) -> ViemStatus {
    let mut out = ViemCoreOutcome::default();
    unsafe { viem_core_view_table_action(f.handle, f.view, &action(expected, kind), &mut out) }
}
fn span(c: &ViemTableContext) -> (u64, u64, u64, u64) {
    (c.row, c.row_end, c.column, c.column_end)
}

#[test]
fn selected_complete_rows_are_one_target_and_insertions_keep_the_selection() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    let single = context(&f);
    assert_eq!(span(&single), (0, 1, 0, 1));
    // A partial rectangle is not a group target.
    select_cells(&f, (1, 0), (2, 1));
    assert_eq!(context(&f).flags & (VIEM_TABLE_ROW_SELECTION | VIEM_TABLE_COLUMN_SELECTION), 0);

    select_cells(&f, (1, 0), (2, 2));
    let rows = context(&f);
    assert_eq!(rows.flags, VIEM_TABLE_IN_TABLE | VIEM_TABLE_CELL_SELECTED | VIEM_TABLE_CAN_MERGE | VIEM_TABLE_ROW_SELECTION);
    assert_eq!(span(&rows), (1, 3, 0, 3));
    for stale in [
        ViemTableContext { row_end: 2, ..rows },
        ViemTableContext { flags: rows.flags | VIEM_TABLE_COLUMN_SELECTION, ..rows },
    ] {
        assert_eq!(perform(&f, stale, VIEM_TABLE_DELETE_ROW), ViemStatus::StaleRevision);
    }
    assert_eq!(perform(&f, rows, VIEM_TABLE_SET_ALIGNMENT), ViemStatus::UnsupportedOperation);
    assert_eq!(source(&f), TABLE);

    assert_eq!(perform(&f, rows, VIEM_TABLE_INSERT_ROW_ABOVE), ViemStatus::Ok);
    assert_eq!(
        source(&f),
        b"| A | B | C |\n| :-- | :-: | --: |\n|  |  |  |\n| one | two | three |\n| four | five | six |"
    );
    assert_eq!(selected_cells(&f), Some(((2, 0), (3, 2))));
    let rows = context(&f);
    assert_eq!((rows.rows, span(&rows)), (4, (2, 4, 0, 3)));
    assert_eq!(perform(&f, rows, VIEM_TABLE_INSERT_ROW_BELOW), ViemStatus::Ok);
    assert_eq!(selected_cells(&f), Some(((2, 0), (3, 2))));
    let rows = context(&f);
    assert_eq!(rows.rows, 5);
    assert_eq!(perform(&f, rows, VIEM_TABLE_DELETE_ROW), ViemStatus::Ok);
    assert_eq!(selected_cells(&f), None);
    let after = context(&f);
    assert_eq!((after.rows, after.row, after.selection.kind), (3, 2, VIEM_LOGICAL_SELECTION_KIND_NONE));
    assert_eq!(source(&f), b"| A | B | C |\n| :-- | :-: | --: |\n|  |  |  |\n|  |  |  |");
}

#[test]
fn deleting_a_selected_header_and_body_row_leaves_only_the_remaining_data_rows() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    select_cells(&f, (1, 2), (0, 0));
    let rows = context(&f);
    assert_eq!(rows.flags, VIEM_TABLE_IN_TABLE | VIEM_TABLE_CELL_SELECTED | VIEM_TABLE_HEADER | VIEM_TABLE_ROW_SELECTION);
    assert_eq!(perform(&f, rows, VIEM_TABLE_INSERT_ROW_ABOVE), ViemStatus::UnsupportedOperation);
    assert_eq!(perform(&f, rows, VIEM_TABLE_INSERT_ROW_BELOW), ViemStatus::Ok);
    assert_eq!(selected_cells(&f), Some(((1, 2), (0, 0))));
    assert_eq!(perform(&f, context(&f), VIEM_TABLE_DELETE_ROW), ViemStatus::Ok);
    assert_eq!(selected_cells(&f), None);
    let first = context(&f);
    assert_eq!((first.rows, first.row, first.column), (2, 0, 0));
    assert_eq!(first.flags & (VIEM_TABLE_HTML | VIEM_TABLE_HEADER), VIEM_TABLE_HTML);
    let remaining = cells(&f);
    assert_eq!(remaining.len(), 6);
    assert_eq!(remaining.iter().filter(|c| c.row == 0 && c.text_start == c.text_end).count(), 3);
    let html = String::from_utf8(source(&f)).unwrap();
    assert!(!html.contains("<th"));
    for word in ["four", "five", "six"] {
        assert!(html.contains(word));
    }
}

#[test]
fn deleting_all_selected_pipe_rows_removes_the_table() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    select_cells(&f, (0, 0), (2, 2));
    let all = context(&f);
    assert_eq!(
        all.flags,
        VIEM_TABLE_IN_TABLE | VIEM_TABLE_CELL_SELECTED | VIEM_TABLE_HEADER | VIEM_TABLE_ROW_SELECTION | VIEM_TABLE_COLUMN_SELECTION
    );
    assert_eq!(perform(&f, all, VIEM_TABLE_DELETE_ROW), ViemStatus::Ok);
    assert_eq!(source(&f), b"");
}

#[test]
fn selected_complete_columns_are_one_target_and_insertions_keep_the_selection() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    select_cells(&f, (2, 1), (0, 2));
    let columns = context(&f);
    assert_eq!(columns.flags, VIEM_TABLE_IN_TABLE | VIEM_TABLE_CELL_SELECTED | VIEM_TABLE_HEADER | VIEM_TABLE_COLUMN_SELECTION);
    assert_eq!(span(&columns), (0, 3, 1, 3));
    assert_eq!(columns.alignment, VIEM_TABLE_ALIGN_MIXED);
    // Row actions on a column group keep their single-row meaning.
    assert_eq!(perform(&f, columns, VIEM_TABLE_INSERT_ROW_ABOVE), ViemStatus::UnsupportedOperation);

    assert_eq!(perform(&f, columns, VIEM_TABLE_INSERT_COLUMN_LEFT), ViemStatus::Ok);
    assert_eq!(selected_cells(&f), Some(((2, 2), (0, 3))));
    let columns = context(&f);
    assert_eq!((columns.columns, span(&columns)), (4, (0, 3, 2, 4)));
    assert_eq!(perform(&f, columns, VIEM_TABLE_INSERT_COLUMN_RIGHT), ViemStatus::Ok);
    assert_eq!(selected_cells(&f), Some(((2, 2), (0, 3))));
    assert_eq!(context(&f).columns, 5);
    assert_eq!(perform(&f, context(&f), VIEM_TABLE_DELETE_COLUMN), ViemStatus::Ok);
    assert_eq!(selected_cells(&f), None);
    assert_eq!(context(&f).columns, 3);
    assert_eq!(
        source(&f),
        b"| A |   |   |\n| :-- | :---: | ---: |\n| one |   |   |\n| four |   |   |"
    );

    select_cells(&f, (0, 0), (2, 2));
    assert_eq!(perform(&f, context(&f), VIEM_TABLE_DELETE_COLUMN), ViemStatus::Ok);
    assert_eq!(source(&f), b"");
}

#[test]
fn single_cell_contexts_reject_group_spans() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    let single = context(&f);
    for invalid in [
        ViemTableContext { row_end: 2, ..single },
        ViemTableContext { column_end: 0, ..single },
    ] {
        assert_eq!(perform(&f, invalid, VIEM_TABLE_INSERT_ROW_BELOW), ViemStatus::InvalidArgument);
    }
    assert_eq!(
        perform(&f, ViemTableContext { flags: single.flags | VIEM_TABLE_ROW_SELECTION, ..single }, VIEM_TABLE_DELETE_ROW),
        ViemStatus::StaleRevision
    );
    assert_eq!(source(&f), TABLE);
}

fn align(f: &TableFfiFixture, expected: ViemTableContext, alignment: u32) -> ViemStatus {
    let mut out = ViemCoreOutcome::default();
    let request = ViemTableAction { alignment, ..action(expected, VIEM_TABLE_SET_ALIGNMENT) };
    unsafe { viem_core_view_table_action(f.handle, f.view, &request, &mut out) }
}

#[test]
fn selected_column_groups_share_one_alignment_and_keep_the_selection() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    select_cells(&f, (0, 1), (2, 2));
    let columns = context(&f);
    assert_eq!(columns.alignment, VIEM_TABLE_ALIGN_MIXED);
    assert_eq!(align(&f, columns, VIEM_TABLE_ALIGN_MIXED), ViemStatus::InvalidArgument);
    assert_eq!(align(&f, ViemTableContext { alignment: VIEM_TABLE_ALIGN_RIGHT, ..columns }, VIEM_TABLE_ALIGN_LEFT),
        ViemStatus::StaleRevision);
    assert_eq!(align(&f, columns, VIEM_TABLE_ALIGN_RIGHT), ViemStatus::Ok);
    assert_eq!(
        source(&f),
        b"| A | B | C |\n| :-- | -: | --: |\n| one | two | three |\n| four | five | six |"
    );
    assert_eq!(selected_cells(&f), Some(((0, 1), (2, 2))));
    let columns = context(&f);
    assert_eq!(columns.alignment, VIEM_TABLE_ALIGN_RIGHT);
    // Aligning columns that already share the alignment changes nothing.
    let revision = state(&f).document_revision;
    assert_eq!(align(&f, columns, VIEM_TABLE_ALIGN_RIGHT), ViemStatus::Ok);
    assert_eq!(state(&f).document_revision, revision);
    assert_eq!(align(&f, columns, VIEM_TABLE_ALIGN_UNSPECIFIED), ViemStatus::Ok);
    select_cells(&f, (0, 0), (2, 1));
    assert_eq!(context(&f).alignment, VIEM_TABLE_ALIGN_LEFT, "Unspecified and left look alike");
}

#[test]
fn deleting_the_pipe_header_removes_header_associations_and_keeps_column_alignment() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    let header = context(&f);
    assert_ne!(header.flags & VIEM_TABLE_HEADER, 0);
    assert_eq!(perform(&f, header, VIEM_TABLE_DELETE_ROW), ViemStatus::Ok);
    let first = context(&f);
    assert_eq!((first.rows, first.columns, first.row, first.column), (2, 3, 0, 0));
    let remaining = cells(&f);
    assert_eq!(remaining.len(), 6);
    let alignment = [VIEM_TABLE_ALIGN_LEFT, VIEM_TABLE_ALIGN_CENTER, VIEM_TABLE_ALIGN_RIGHT];
    for cell in &remaining {
        assert_eq!(cell.flags & (VIEM_TABLE_HTML | VIEM_TABLE_HEADER), VIEM_TABLE_HTML);
        assert_eq!(cell.alignment, alignment[cell.column as usize]);
        assert!(headers(&f, cell).is_empty());
    }
    assert_eq!(perform(&f, header, VIEM_TABLE_DELETE_ROW), ViemStatus::StaleRevision);
    assert_eq!(context(&f), first);
    assert_eq!(perform(&f, first, VIEM_TABLE_INSERT_ROW_ABOVE), ViemStatus::Ok);
}
#[test]
fn deleting_the_only_header_row_removes_a_table_without_body_rows() {
    for original in ["| H |\n| --- |", "<table><thead><tr><th>H</th></tr></thead></table>"] {
        let f = table_ffi_fixture(original.as_bytes(), VIEM_FORMAT_MARKDOWN);
        let header = context(&f);
        assert_ne!(header.flags & VIEM_TABLE_HEADER, 0);
        assert_eq!(perform(&f, header, VIEM_TABLE_DELETE_ROW), ViemStatus::Ok);
        assert_eq!(source(&f), b"");
        assert_eq!(context(&f).flags & VIEM_TABLE_IN_TABLE, 0);
    }
}
#[test]
fn headerless_insertion_starts_in_a_data_cell_and_allows_a_row_above() {
    let f = table_ffi_fixture(b"", VIEM_FORMAT_MARKDOWN);
    let mut out = ViemCoreOutcome::default();
    let request = ViemInsertTable {
        expected_selection: context(&f).selection,
        columns: 2,
        body_rows: 2,
        include_header: 0,
    };
    assert_eq!(
        unsafe { viem_core_view_insert_table(f.handle, f.view, &request, &mut out) },
        ViemStatus::Ok
    );
    let first = context(&f);
    assert_eq!(
        (first.rows, first.columns, first.row, first.column),
        (2, 2, 0, 0)
    );
    assert_eq!(
        first.flags & (VIEM_TABLE_HTML | VIEM_TABLE_HEADER),
        VIEM_TABLE_HTML
    );
    assert_eq!(
        perform(&f, first, VIEM_TABLE_INSERT_ROW_ABOVE),
        ViemStatus::Ok
    );
    assert_eq!(context(&f).rows, 3);
}

#[test]
fn merge_promotes_only_one_table_and_split_reuses_the_boundary() {
    let f = table_ffi_fixture(TABLE, VIEM_FORMAT_MARKDOWN);
    select_cells(&f, (1, 1), (1, 0));
    let selected = context(&f);
    assert_ne!(selected.flags & VIEM_TABLE_CAN_MERGE, 0);
    assert_eq!(selected.flags & VIEM_TABLE_CAN_SPLIT_VERTICAL, 0);
    assert_eq!(
        perform(&f, selected, VIEM_TABLE_SPLIT_VERTICAL),
        ViemStatus::UnsupportedOperation
    );
    assert_eq!(perform(&f, selected, VIEM_TABLE_MERGE), ViemStatus::Ok);
    let merged = context(&f);
    assert_ne!(merged.flags & VIEM_TABLE_HTML, 0);
    assert_ne!(merged.flags & VIEM_TABLE_CAN_SPLIT_VERTICAL, 0);
    assert_eq!(span(&merged), (1, 2, 0, 2));
    let html = String::from_utf8(source(&f)).unwrap();
    assert!(html.contains("colspan=\"2\""));
    assert!(html.contains("\n\none\n\ntwo\n\n"));
    assert_eq!(
        perform(&f, merged, VIEM_TABLE_SPLIT_VERTICAL),
        ViemStatus::Ok
    );
    assert_eq!(context(&f).columns, 3);
    assert_eq!(context(&f).flags & VIEM_TABLE_HTML, VIEM_TABLE_HTML);
    assert_ne!(perform(&f, selected, VIEM_TABLE_MERGE), ViemStatus::Ok);
}

#[test]
fn merge_menu_and_action_agree_on_transferring_a_cell_id() {
    for (cells, allowed) in [
        ("<td>A</td><td id='key'>B</td>", true),
        ("<td id=first>A</td><td id=key>B</td>", false),
        ("<td>A</td><td id=key ID=other>B</td>", false),
        ("<td>A</td><td id=key data-extra='keep'>B</td>", false),
        ("<th>A</th><th id=key>B</th><td headers=key>C</td>", false),
    ] {
        let original = format!("<table><tr>{cells}</tr></table>");
        let f = table_ffi_fixture(original.as_bytes(), VIEM_FORMAT_MARKDOWN);
        select_cells(&f, (0, 1), (0, 0));
        let selected = context(&f);
        assert_eq!(selected.flags & VIEM_TABLE_CAN_MERGE != 0, allowed, "{cells}");
        let status = perform(&f, selected, VIEM_TABLE_MERGE);
        if allowed {
            assert_eq!(status, ViemStatus::Ok);
            assert_eq!(source(&f), br#"<table><tr><td id='key' colspan="2"><p>A</p><p>B</p></td></tr></table>"#);
        } else {
            assert_eq!(status, ViemStatus::UnsupportedOperation, "{cells}");
            assert_eq!(source(&f), original.as_bytes());
        }
    }
}

#[test]
fn covered_selection_corners_retain_their_owning_span() {
    for (source, last) in [
        ("<table><tr><td rowspan='2' colspan='2'>A</td><td>B</td></tr><tr><td>C</td></tr></table>", (1,1)),
        ("<table><tr><td colspan='2'>A</td></tr><tr><td>B</td><td>C</td><td>D</td></tr></table>", (0,1)),
    ] {
        let f = table_ffi_fixture(source.as_bytes(), VIEM_FORMAT_MARKDOWN);
        select_cells(&f,(0,0),(0,0));
        assert_eq!(selected_cells(&f), Some(((0,0),last)));
        assert_ne!(context(&f).flags & VIEM_TABLE_CAN_SPLIT_VERTICAL,0);
        assert_eq!(context(&f).flags & VIEM_TABLE_CAN_MERGE,0);
    }
}

#[test]
fn rtl_column_insertion_is_on_the_requested_visual_side() {
    let f = table_ffi_fixture(b"<table dir=rtl><tr><td>A</td><td>B</td></tr></table>", VIEM_FORMAT_MARKDOWN);
    assert_eq!(perform(&f,context(&f),VIEM_TABLE_INSERT_COLUMN_LEFT),ViemStatus::Ok);
    assert_eq!(source(&f),b"<table dir=rtl><tr><td>A</td><td></td><td>B</td></tr></table>");
}

#[test]
fn merge_inside_nested_grid_reselects_the_child() {
    let f = table_ffi_fixture(b"<table><tr><td><table><tr><td>A</td><td>B</td></tr></table></td><td>C</td></tr></table>", VIEM_FORMAT_MARKDOWN);
    select_cells(&f,(0,0),(0,1));
    assert_eq!(perform(&f,context(&f),VIEM_TABLE_MERGE),ViemStatus::Ok);
    assert_ne!(context(&f).flags & VIEM_TABLE_CAN_SPLIT_VERTICAL,0);
    assert_eq!(context(&f).flags & VIEM_TABLE_CAN_MERGE,0);
    assert_eq!(selected_cells(&f),Some(((0,0),(0,1))));
}
