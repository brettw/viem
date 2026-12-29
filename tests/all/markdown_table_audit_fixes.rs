use viem_core::command::clipboard::{
    ClipboardCommandContext, ClipboardContent, ClipboardGeneration, ClipboardSnapshot,
    ClipboardTarget,
};
use viem_core::command::{InputEvent, Key, Mode, TableSelectionExtent};
use viem_core::document::{
    tabular_table_cells, BoundaryAffinity, Document, Encoding, Format, TableEditIntent,
};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, ViewId};
type Editor = Core<MockTextMeasurementProvider>;

fn document(source: &str) -> Document {
    Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap()
}
fn editor(source: &str) -> (Editor, ViewId) {
    let mut core = Core::new(document(source));
    let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
    (core, view)
}
fn place(core: &mut Editor, view: ViewId, at: usize) {
    let revision = core.document().revision();
    core.handle_with_layout(view, CoreEvent::PlaceCursor {
        document_revision: revision, text_offset: at,
        affinity: BoundaryAffinity::Downstream, extend_selection: false,
    }).unwrap();
}
fn key(core: &mut Editor, view: ViewId, key: Key) {
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key))).unwrap();
}
/// Apply one table action to `source` and return the resulting source.
fn edit(source: &str, intent: impl Fn(u64) -> TableEditIntent) -> String {
    let mut document = document(source);
    let table = document.projection().tables()[0].id;
    let (prepared, _) = document.prepare_table_edit(document.id(), document.revision(), intent(table)).unwrap();
    document.commit_model_transaction(prepared).unwrap();
    String::from_utf8(document.source_bytes()).unwrap()
}

#[test]
fn a_final_backslash_never_escapes_the_following_cell_pipe() {
    for (column, expected) in [(0, "|abc&#92;|y|\n"), (1, "|x|abc&#92;|\n")] {
        let source = edit("|a|b|\n|-|-|\n|x|y|\n", |table| TableEditIntent::ReplaceCells {
            table, rows: 1..2, columns: column..column + 1, text: "abc\\".into(),
            anchor_row: 1, anchor_column: column,
        });
        assert_eq!(source, format!("|a|b|\n|-|-|\n{expected}"));
        let document = document(&source);
        let table = &document.projection().tables()[0];
        assert!(table.rows[1].cells.iter().all(|cell| !cell.missing));
        assert!(document.owned_text().contains("abc\\"));
    }
    // Typing a backslash at the end of a compact cell is accepted too.
    let (mut core, view) = editor("|a|b|\n|-|-|\n|x|y|\n");
    key(&mut core, view, Key::Char('i'));
    let at = core.document().owned_text().find('x').unwrap() + 1;
    place(&mut core, view, at);
    key(&mut core, view, Key::Char('\\'));
    assert_eq!(core.document().owned_text(), "a\nb\nx\\\ny");
    assert_eq!(core.document().projection().tables()[0].rows[1].cells.len(), 2);
}

#[test]
fn backspace_at_a_cell_start_never_reaches_the_previous_cell() {
    let source = "| A | B |\n| - | - |\n| x | y |\n";
    let (mut core, view) = editor(source);
    key(&mut core, view, Key::Char('i'));
    let at = core.document().owned_text().find('y').unwrap();
    place(&mut core, view, at);
    for _ in 0..3 {
        key(&mut core, view, Key::Backspace);
    }
    assert_eq!(core.document().source_bytes(), source.as_bytes());
    assert_eq!(core.command_state(view).unwrap().cursor(), at);
}

#[test]
fn visual_put_over_cells_ends_in_normal_and_keeps_the_replaced_cells() {
    let (mut core, view) = editor("| A | B |\n| - | - |\n| x | y |\n");
    let at = core.document().owned_text().find('x').unwrap();
    place(&mut core, view, at);
    key(&mut core, view, Key::Char('y'));
    key(&mut core, view, Key::Char('l'));
    let table = core.document().projection().tables()[0].id;
    core.select_table_cells(view, core.document().id(), core.document().revision(),
        Some(TableSelectionExtent { table, anchor_row: 1, anchor_column: 1, active_row: 1, active_column: 1 }))
        .unwrap();
    key(&mut core, view, Key::Char('p'));
    assert_eq!(core.document().owned_text(), "A\nB\nx\nx");
    assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
    assert_eq!(core.command_state(view).unwrap().register('"').unwrap().text, "y");
}

#[test]
fn spreadsheet_text_fills_cells_and_grows_the_table() {
    let (mut core, view) = editor("| A | B |\n| - | - |\n| x | y |\n");
    let at = core.document().owned_text().find('x').unwrap();
    place(&mut core, view, at);
    let context = ClipboardCommandContext::new().with_read(ClipboardSnapshot::new(
        ClipboardTarget::Clipboard,
        ClipboardGeneration(1),
        ClipboardContent::from_plain_text("1\t2\t3\n\"4\n5\"\t6\t7\n"),
    ));
    for input in [InputEvent::key('"'), InputEvent::key('+'), InputEvent::key('P')] {
        core.handle(view, CoreEvent::InputWithClipboard { input, clipboard: context.clone() }).unwrap();
    }
    assert_eq!(
        String::from_utf8(core.document().source_bytes()).unwrap(),
        "| A | B |  |\n| - | - | --- |\n| 1 | 2 | 3 |\n| 4<br>5 | 6 | 7 |\n"
    );
}

#[test]
fn tabular_text_parses_quoted_fields_and_pads_short_rows() {
    let cells = tabular_table_cells("a\t\"b\t\"\"c\"\"\"\r\nd\r\n").unwrap();
    let texts = cells.iter().map(|row| row.iter().map(|cell| cell.text.as_str()).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(texts, vec![vec!["a", "b\t\"c\""], vec!["d", ""]]);
    assert!(tabular_table_cells("no tabs\nhere").is_none());
}

#[test]
fn matrix_paste_grows_in_one_step_and_refuses_oversized_matrices() {
    let source = "> | A | B |\n> |---|---|\n> | x | y |";
    let mut document = document(source);
    let table = document.projection().tables()[0].id;
    let (prepared, _) = document.prepare_table_edit(document.id(), document.revision(),
        TableEditIntent::PasteCells { table, row: 1, column: 1, cells: tabular_table_cells("1\t2\n3\t4").unwrap() })
        .unwrap();
    document.commit_model_transaction(prepared).unwrap();
    assert_eq!(String::from_utf8(document.source_bytes()).unwrap(),
        "> | A | B |  |\n> |---|---| --- |\n> | x | 1 | 2 |\n> |  | 3 | 4 |");

    let wide = (0..60).map(|column| column.to_string()).collect::<Vec<_>>().join("\t");
    let document = self::document("| A | B |\n|---|---|\n| x | y |\n");
    let table = document.projection().tables()[0].id;
    assert!(document.prepare_table_edit(document.id(), document.revision(),
        TableEditIntent::PasteCells { table, row: 1, column: 0, cells: tabular_table_cells(&wide).unwrap() })
        .is_err());
    let tall = (0..10_001).map(|row| format!("{row}\t")).collect::<Vec<_>>().join("\n");
    assert!(document.prepare_table_edit(document.id(), document.revision(),
        TableEditIntent::PasteCells { table, row: 1, column: 0, cells: tabular_table_cells(&tall).unwrap() })
        .is_err());
}

#[test]
fn column_actions_work_on_tables_without_outer_pipes() {
    assert_eq!(edit("a | b\n--|--\n1 | 2\n", |table| TableEditIntent::DeleteColumns { table, columns: 1..2 }),
        "| a |\n| --|\n| 1 |\n");
    assert_eq!(edit("a | b\n--|--\n1 | 2\n", |table| TableEditIntent::DeleteColumns { table, columns: 0..1 }),
        "| b |\n|-- |\n| 2 |\n");
    let inserted = edit("- x\n\n  a | b\n  --|--\n  1 | 2\n",
        |table| TableEditIntent::InsertColumn { table, column: 0, after: false });
    let inserted_doc = document(&inserted);
    let table = &inserted_doc.projection().tables()[0];
    assert_eq!((table.columns.len(), table.rows.len()), (3, 2));
    assert!(inserted.starts_with("- x\n\n  | "));
}

#[test]
fn appended_cells_follow_the_trailing_pipe() {
    assert_eq!(edit("| a | b | c |\n|---|---|---|\n| 1 |\n", |table| TableEditIntent::ReplaceCells {
        table, rows: 1..2, columns: 2..3, text: "Z".into(), anchor_row: 1, anchor_column: 2,
    }), "| a | b | c |\n|---|---|---|\n| 1 |  | Z |\n");
    assert_eq!(edit("| a | b |\n|---|---|\n| 1 | 2 |\n",
        |table| TableEditIntent::InsertColumn { table, column: 1, after: true }),
        "| a | b |   |\n|---|---| --- |\n| 1 | 2 |   |\n");
}

#[test]
fn inserting_a_row_from_normal_mode_stays_in_normal() {
    let (mut core, view) = editor("| A | B |\n| - | - |\n| x | y |\n");
    let at = core.document().owned_text().find('x').unwrap();
    place(&mut core, view, at);
    let table = core.document().projection().tables()[0].id;
    core.handle(view, CoreEvent::TableEdit {
        document: core.document().id(), revision: core.document().revision(),
        intent: TableEditIntent::InsertRow { table, row: 1, after: true },
    }).unwrap();
    assert_eq!(core.document().projection().tables()[0].rows.len(), 3);
    assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);

    key(&mut core, view, Key::Char('i'));
    let table = core.document().projection().tables()[0].id;
    core.handle(view, CoreEvent::TableEdit {
        document: core.document().id(), revision: core.document().revision(),
        intent: TableEditIntent::InsertRow { table, row: 1, after: true },
    }).unwrap();
    assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);
}

#[test]
fn crlf_cell_text_becomes_one_line_break() {
    assert_eq!(edit("| a | b |\n|---|---|\n| 1 | 2 |\n", |table| TableEditIntent::ReplaceCells {
        table, rows: 1..2, columns: 0..1, text: "x\r\ny\rz".into(), anchor_row: 1, anchor_column: 0,
    }), "| a | b |\n|---|---|\n| x<br>y<br>z | 2 |\n");
}
