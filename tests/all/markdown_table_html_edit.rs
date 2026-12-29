use viem_core::document::{Document, Encoding, Format, TableAlignment, TableEditIntent};
fn doc(src: &str) -> Document {
    Document::from_bytes(src.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap()
}
fn edit(d: &mut Document, f: impl FnOnce(u64) -> TableEditIntent) -> usize {
    let table = d.projection().tables()[0].id;
    let intent = f(table);
    let (prepared, caret) = d
        .prepare_table_edit(d.id(), d.revision(), intent.clone())
        .unwrap_or_else(|err| panic!("{intent:?} failed with {err:?}"));
    d.commit_model_transaction(prepared).unwrap();
    let reopened =
        Document::from_bytes(d.source_bytes(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(reopened.owned_text(), d.owned_text());
    caret
}
const SIMPLE: &str =
    "<table><tbody><tr><td>A</td><td>B</td></tr><tr><td>C</td><td>D</td></tr></tbody></table>";
#[test]
fn first_input_creates_markdown_and_keeps_neighbors() {
    let src = "<table><tr><td align='right'></td><td>B</td></tr></table>";
    let mut d = doc(src);
    let start = d.projection().tables()[0].rows[0].cells[0].range.start;
    d.insert(start, "Hello").unwrap();
    assert_eq!(
        d.source_bytes(),
        src.replace("></td>", ">\n\nHello\n\n</td>").as_bytes()
    );
    d.insert(start + 5, "!").unwrap();
    assert_eq!(d.owned_text(), "Hello!\nB");
    assert!(d.undo());
    assert!(d.undo());
    assert_eq!(d.source_bytes(), src.as_bytes());
}
#[test]
fn raw_cell_text_is_escaped_locally() {
    let mut d = doc(SIMPLE);
    d.insert(1, "<&").unwrap();
    assert_eq!(
        d.source_bytes(),
        SIMPLE.replace("A</td>", "A&lt;&amp;</td>").as_bytes()
    );
    d.replace(0..1, "hi").unwrap();
    assert_eq!(d.owned_text(), "hi<&\nB\nC\nD");
}
#[test]
fn merge_retains_paragraphs_and_row_elements() {
    let mut d = doc(SIMPLE);
    edit(&mut d, |table| TableEditIntent::Merge {
        table,
        rows: 0..2,
        columns: 0..2,
    });
    assert_eq!(d.source_bytes(),b"<table><tbody><tr><td colspan=\"2\" rowspan=\"2\"><p>A</p><p>B</p><p>C</p><p>D</p></td></tr><tr></tr></tbody></table>");
    assert!(d.undo());
    assert_eq!(d.source_bytes(), SIMPLE.as_bytes());
    assert!(d.redo());
    edit(&mut d, |table| TableEditIntent::Split {
        table,
        row: 0,
        column: 0,
        horizontal: true,
    });
    let t = &d.projection().tables()[0];
    assert_eq!(t.rows.len(), 2);
    assert_eq!(&d.owned_text()[t.rows[0].cells[0].range.clone()], "A\nB\nC\nD");
    assert_eq!(t.rows[1].cells[0].html.as_ref().unwrap().colspan, 2);
}
#[test]
fn split_only_divides_target_and_reuses_boundary() {
    for horizontal in [false, true] {
        let mut d = doc(SIMPLE);
        edit(&mut d, |table| TableEditIntent::Split {
            table,
            row: 0,
            column: 0,
            horizontal,
        });
        let t = &d.projection().tables()[0];
        let (r, c) = if horizontal { (0, 1) } else { (1, 0) };
        let neighbor = t.rows[r].cells[c].html.as_ref().unwrap();
        assert_eq!(
            if horizontal {
                neighbor.rowspan
            } else {
                neighbor.colspan
            },
            2
        );
        edit(&mut d, |table| TableEditIntent::Split {
            table,
            row: r,
            column: c,
            horizontal,
        });
        let t = &d.projection().tables()[0];
        assert_eq!(
            (t.rows.len(), t.columns.len()),
            if horizontal { (3, 2) } else { (2, 3) }
        );
        assert!(t.rows.iter().all(|r| r.cells.iter().all(|c| !c.missing)));
    }
}
#[test]
fn splitting_a_terminated_pipe_table_keeps_the_reopened_row_and_table_boundaries() {
    for (body, horizontal) in [("| C | D |\n", true), ("| C | D |\n", false), ("", false)] {
        let source = format!("before\n\n| A | B |\n| --- | --- |\n{body}\nafter");
        let mut d = doc(&source);
        edit(&mut d, |table| TableEditIntent::Split {
            table, row: 0, column: 0, horizontal,
        });
        let edited = d.source_bytes();
        let fresh = Document::from_bytes(edited.clone(), Encoding::Utf8, Format::Markdown).unwrap();
        let table = &d.projection().tables()[0];
        let reopened = &fresh.projection().tables()[0];
        assert_eq!(table.html.is_some(), !body.is_empty());
        assert_eq!(table.source_range, reopened.source_range);
        assert_eq!(table.rows.last().unwrap().source_range, reopened.rows.last().unwrap().source_range);
        assert_eq!(table.source_rows.last(), reopened.source_rows.last());
        assert!(d.undo());
        assert_eq!(d.source_bytes(), source.as_bytes());
        assert!(d.redo());
        assert_eq!(d.source_bytes(), edited);
    }
}

#[test]
fn promotion_preserves_inline_spelling_and_prose() {
    let src =
        "before\n\n| A | B |\n| --- | ---: |\n| **one** | two |\n| # Title | `a\\|b` |\n\nafter";
    let mut d = doc(src);
    edit(&mut d, |table| TableEditIntent::Merge {
        table,
        rows: 1..2,
        columns: 0..2,
    });
    let bytes = d.source_bytes();
    let html = std::str::from_utf8(&bytes).unwrap();
    assert!(html.contains("\n\n**one**\n\ntwo\n\n"));
    assert!(html.contains("\\# Title"));
    assert!(html.contains("`a|b`"));
    assert!(html.starts_with("before\n\n<table>") && html.ends_with("</table>\n\nafter"));
    assert!(d.undo());
    assert_eq!(d.source_bytes(), src.as_bytes());
}
#[test]
fn row_spans_grow_then_move_with_their_content() {
    let mut d = doc("<table><tr><td rowspan='2'>A</td><td>B</td></tr><tr><td>C</td></tr></table>");
    edit(&mut d, |table| TableEditIntent::InsertRow {
        table,
        row: 0,
        after: true,
    });
    assert_eq!(
        d.projection().tables()[0].rows[0].cells[0]
            .html
            .as_ref()
            .unwrap()
            .rowspan,
        3
    );
    edit(&mut d, |table| TableEditIntent::DeleteRows {
        table,
        rows: 0..1,
    });
    assert!(d.owned_text().starts_with("A\n"));
    assert_eq!(
        d.projection().tables()[0].rows[0].cells[0]
            .html
            .as_ref()
            .unwrap()
            .rowspan,
        2
    );
    edit(&mut d, |table| TableEditIntent::SetAlignment {
        table,
        columns: 1..2,
        alignment: TableAlignment::Right,
    });
    assert_eq!(d.projection().tables()[0].columns[1], TableAlignment::Right);
}

#[test]
fn resetting_alignment_removes_only_explicit_single_column_overrides() {
    let source = concat!(
        "<table><tbody align='right'><tr><th colspan=2 align=center>Head</th></tr>",
        "<tr><td id=a ALIGN = 'center' width=80>A</td><td align=left>B</td></tr></tbody></table>"
    );
    let expected = source.replace(" ALIGN = 'center'", "").replace(" align=left", "");
    let mut d = doc(source);
    edit(&mut d, |table| TableEditIntent::SetAlignment {
        table, columns: 0..2, alignment: TableAlignment::Unspecified,
    });
    assert_eq!(d.source_bytes(), expected.as_bytes());
    let t = &d.projection().tables()[0];
    assert_eq!(t.rows[0].cells[0].html.as_ref().unwrap().alignment, TableAlignment::Center);
    assert_eq!(t.columns, [TableAlignment::Right, TableAlignment::Right]);
    assert!(d.undo());
    assert_eq!(d.source_bytes(), source.as_bytes());
    assert!(d.redo());
    assert_eq!(d.source_bytes(), expected.as_bytes());
}

#[test]
fn split_and_insert_copy_authored_alignment_but_keep_header_inference_live() {
    for (data, split_data, inserted_data) in [
        (
            "<tr><td align='center'>B</td></tr>",
            r#"<tr><td align='center' colspan="2">B</td></tr>"#,
            r#"<tr><td align='center'>B</td><td align="center"></td></tr>"#,
        ),
        (
            "<tr align=center><td>B</td></tr>",
            r#"<tr align=center><td colspan="2">B</td></tr>"#,
            "<tr align=center><td>B</td><td></td></tr>",
        ),
    ] {
        let source = format!("<table><tr><th>A</th></tr>{data}</table>");
        for (split, body) in [(true, split_data), (false, inserted_data)] {
            let mut d = doc(&source);
            edit(&mut d, |table| if split {
                TableEditIntent::Split { table, row: 0, column: 0, horizontal: false }
            } else {
                TableEditIntent::InsertColumn { table, column: 0, after: true }
            });
            let expected = format!("<table><tr><th>A</th><th></th></tr>{body}</table>");
            assert_eq!(d.source_bytes(), expected.as_bytes());
            for cell in &d.projection().tables()[0].rows[0].cells {
                assert_eq!(cell.html.as_ref().unwrap().alignment, TableAlignment::Center);
            }
            assert!(d.undo());
            assert_eq!(d.source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn standalone_row_edits_keep_indentation_quote_prefixes_and_line_endings() {
    for (prefix, eol) in [("", "\n"), ("> ", "\n"), ("  ", "\r\n")] {
        let table = |values: &[&str]| {
            let mut text = format!("{prefix}<table>{eol}");
            for value in values {
                text.push_str(&format!("{prefix}<tr><td>{value}</td></tr>{eol}"));
            }
            format!("{text}{prefix}</table>")
        };
        let source = table(&["a", "b", "c"]);
        let mut d = doc(&source);
        edit(&mut d, |table| TableEditIntent::DeleteRows { table, rows: 1..2 });
        assert_eq!(d.source_bytes(), table(&["a", "c"]).as_bytes());
        assert!(d.undo());
        for (row, after) in [(0, true), (1, false)] {
            edit(&mut d, |table| TableEditIntent::InsertRow { table, row, after });
            assert_eq!(d.source_bytes(), table(&["a", "", "b", "c"]).as_bytes());
            assert!(d.undo());
            assert_eq!(d.source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn explicit_row_insertion_stays_in_the_footer() {
    let source = "<table><tbody><tr><td>A</td></tr></tbody><tfoot><tr><td>sum</td></tr></tfoot></table>";
    let mut d = doc(source);
    edit(&mut d, |table| TableEditIntent::InsertRow { table, row: 1, after: true });
    assert_eq!(d.source_bytes(), source.replace("</tfoot>", "<tr><td></td></tr></tfoot>").as_bytes());
    assert!(d.projection().tables()[0].rows[2].html.as_ref().unwrap().foot);
    assert!(d.undo());
    assert_eq!(d.source_bytes(), source.as_bytes());
}

#[test]
fn tab_from_the_footer_appends_to_the_final_body_and_focuses_the_new_cell() {
    use viem_core::{
        command::{InputEvent, Key},
        document::{BoundaryAffinity, HistoryNavigationRequest},
        layout::MockTextMeasurementProvider,
        Core, CoreEvent,
    };
    let footer = "<tfoot><tr><th>total</th></tr></tfoot>";
    let first = "<tbody><tr><td>A</td></tr></tbody>";
    let head = "<thead><tr><th>H</th></tr></thead>";
    for (before, body, after) in [
        (first, "<tbody><tr><td>B</td></tr></tbody>", footer),
        (footer, first, ""),
        (head, "", footer),
        ("", "", footer),
        (first, "<tbody></tbody>", footer),
    ] {
        let source = format!("<table>{before}{body}{after}</table>");
        let mut core = Core::new(doc(&source));
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        let at = core.document().owned_text().find("total").unwrap();
        core.handle_with_layout(view, CoreEvent::PlaceCursor {
            document_revision: core.document().revision(),
            text_offset: at,
            affinity: BoundaryAffinity::Downstream,
            extend_selection: false,
        }).unwrap();
        for input in [InputEvent::key('i'), InputEvent::Key(Key::Tab)] {
            core.handle_with_layout(view, CoreEvent::Input(input)).unwrap();
        }
        let body = if body.is_empty() { "<tbody></tbody>" } else { body };
        let body = body.replace("</tbody>", "<tr><td></td></tr></tbody>");
        let expected = format!("<table>{before}{body}{after}</table>");
        assert_eq!(core.document().source_bytes(), expected.as_bytes(), "{source}");
        let rows = &core.document().projection().tables()[0].rows;
        let added = &rows[rows.len() - 2];
        assert!(!added.html.as_ref().unwrap().foot);
        assert_eq!(core.command_state(view).unwrap().cursor(), added.cells[0].range.start);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape))).unwrap();
        core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn html_cell_dimensions_accept_pixel_units_and_fractional_percentages() {
    use viem_core::document::TableWidth;
    let source = "<table><tr><td width='80px' height='32px'>a</td><td width='12.5%'>b</td><td width='1em'>c</td></tr></table>";
    let d = doc(source);
    let cells = &d.projection().tables()[0].rows[0].cells;
    assert_eq!(cells[0].html.as_ref().unwrap().width, Some(TableWidth::Pixels(80)));
    assert_eq!(cells[0].html.as_ref().unwrap().height, Some(32));
    assert_eq!(cells[1].html.as_ref().unwrap().width, Some(TableWidth::PercentMillionths(12_500_000)));
    assert_eq!(cells[2].html.as_ref().unwrap().width, None);
    let html = String::from_utf8(d.prepare_html_export().render().unwrap()).unwrap();
    assert!(html.contains("width:80px"));
    assert!(html.contains("width:12.5%"));
    assert_eq!(d.source_bytes(), source.as_bytes());
}

#[test]
fn raw_inline_formatting_preserves_markup_and_undo() {
    use viem_core::document::SemanticInlineStyle::*;
    for (style, tag) in [(Strong, "strong"), (Emphasis, "em"), (Code, "code")] {
        let mut d = doc(SIMPLE);
        edit(&mut d, |table| TableEditIntent::SetCellsSemanticStyle {
            table,
            rows: 0..1,
            columns: 0..2,
            style,
            enabled: true,
        });
        let expected = SIMPLE
            .replace(">A<", &format!("><{tag}>A</{tag}><"))
            .replace(">B<", &format!("><{tag}>B</{tag}><"));
        assert_eq!(String::from_utf8(d.source_bytes()).unwrap(), expected);
        assert!(d.undo());
        assert_eq!(d.source_bytes(), SIMPLE.as_bytes());
    }
}

#[test]
fn removing_part_of_a_raw_html_style_keeps_balanced_original_tags() {
    use viem_core::document::{ModelRequest, SemanticInlineStyle::*};
    for (tag, style) in [
        ("strong", Some(Strong)),
        ("b", Some(Strong)),
        ("em", Some(Emphasis)),
        ("i", Some(Emphasis)),
        ("code", Some(Code)),
        ("del", None),
        ("s", None),
    ] {
        let wrap = |text: &str| format!("<{tag}>{text}</{tag}>");
        let table = |body: &str| format!("<table><tr><td>{body}</td><td>z</td></tr></table>");
        let source = table(&wrap("abc"));
        for (range, body) in [
            (0..1, format!("a{}", wrap("bc"))),
            (1..2, format!("{}b{}", wrap("a"), wrap("c"))),
            (2..3, format!("{}c", wrap("ab"))),
        ] {
            let mut d = doc(&source);
            let original = d.projection().style_spans().to_vec();
            assert!(!original.is_empty(), "{source}");
            if let Some(style) = style {
                d.set_semantic_style(range.clone(), style, false).unwrap();
            } else {
                d.apply_model_request(ModelRequest::SetStrikethrough {
                    document: d.id(),
                    revision: d.revision(),
                    range: range.clone(),
                    enabled: false,
                })
                .unwrap();
            }
            let expected = table(&body);
            assert_eq!(d.source_bytes(), expected.as_bytes(), "{expected}");
            let reopened = doc(&expected);
            for current in [&d, &reopened] {
                assert_eq!(current.owned_text(), "abc\nz");
                for before in &original {
                    for at in 0..3 {
                        let styled = current.projection().style_spans().iter().any(|span| {
                            span.application == before.application && span.range.contains(&at)
                        });
                        assert_eq!(styled, !range.contains(&at), "{expected} at {at}");
                    }
                }
            }
            assert!(d.undo());
            assert_eq!(d.source_bytes(), source.as_bytes());
            assert!(d.redo());
            assert_eq!(d.source_bytes(), expected.as_bytes());
        }
    }
}

#[test]
fn raw_html_code_choice_preserves_named_style_for_selection_and_pending_input() {
    use viem_core::command::{InputEvent, Key};
    use viem_core::document::{
        BoundaryAffinity, HistoryNavigationRequest, SemanticInlineStyle, StyleApplication,
        StyleNamespace,
    };
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};

    let source = "<table><tr><td>cell</td></tr></table>";
    for (select, body) in [(false, "<code>x</code>cell"), (true, "<code>c</code>ell")] {
        let mut core = Core::new(doc(source));
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 300.);
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Char('i'))))
            .unwrap();
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: usize::from(select),
                affinity: BoundaryAffinity::Downstream,
                extend_selection: select,
            },
        )
        .unwrap();
        core.handle(
            view,
            CoreEvent::AssignNamedStyle {
                expected: core.list_selection_identity(view).unwrap(),
                style_sheet_revision: core.document().projection().style_sheet().revision,
                namespace: StyleNamespace::Character,
                style: "Code".into(),
            },
        )
        .unwrap();
        if !select {
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            core.handle(view, CoreEvent::Input(InputEvent::text("x")))
                .unwrap();
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
                .unwrap();
        }
        let expected = source.replace("cell", body);
        assert_eq!(core.document().source_bytes(), expected.as_bytes());
        let reopened = doc(&expected);
        for d in [core.document(), &reopened] {
            for application in [
                StyleApplication::Named("Code".into()),
                StyleApplication::Semantic(SemanticInlineStyle::Code),
            ] {
                assert!(d.projection().style_spans().iter().any(|span| {
                    span.range == (0..1) && span.application == application
                }));
            }
        }
        core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo))
            .unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn raw_inline_link_escapes_destination_and_label() {
    let mut d = doc(SIMPLE);
    let (p, _) = d
        .prepare_link_edit(
            d.id(),
            d.revision(),
            viem_core::document::LinkEditIntent::Insert {
                range: 0..1,
                text: "<hi>".into(),
                destination: "a?x=1&y=2".into(),
            },
        )
        .unwrap();
    d.commit_model_transaction(p).unwrap();
    assert_eq!(
        String::from_utf8(d.source_bytes()).unwrap(),
        SIMPLE.replace(">A<", r#"><a href="a?x=1&amp;y=2">&lt;hi&gt;</a><"#)
    );
}

#[test]
fn raw_autoformat_writes_html_but_opening_keeps_literal_markers() {
    use viem_core::command::{CommandInterpreter, InputEvent, Key};
    for (typed, expected) in [
        ("**hello**", "<strong>hello</strong>"),
        ("*hello*", "<em>hello</em>"),
        ("~~hello~~", "<del>hello</del>"),
        ("`hello`", "<code>hello</code>"),
        ("[hello](a)", r#"<a href="a">hello</a>"#),
    ] {
        let mut d = doc(SIMPLE);
        let mut c = CommandInterpreter::new();
        for ch in format!("i{typed}!").chars() {
            c.handle(&mut d, InputEvent::Key(Key::Char(ch))).unwrap();
        }
        assert_eq!(
            String::from_utf8(d.source_bytes()).unwrap(),
            SIMPLE.replace(">A<", &format!(">{expected}!A<"))
        );
        assert!(doc(&SIMPLE.replace(">A<", &format!(">{typed}<")))
            .owned_text()
            .starts_with(typed));
    }
}

#[test]
fn copy_spanning_cell_emits_one_origin_with_covered_fields() {
    let d = doc("<table><tr><th colspan=2>A</th></tr><tr><td>B</td><td>C</td></tr></table>");
    let (fragment, text) = d
        .table_clipboard_fragment(d.projection().tables()[0].id, 0..2, 0..2)
        .unwrap();
    assert_eq!(text, "A\t\nB\tC");
    let data: serde_json::Value = serde_json::from_str(fragment.json()).unwrap();
    let origin = &data["table_cells"][0][0]["table_cell"];
    assert_eq!(origin["columns"], 2);
    assert_eq!(origin["header"], true);
    assert!(viem_core::document::ClipboardFragment::from_json(fragment.json(), &text).is_ok());
}

#[test]
fn copy_nested_grid_is_one_quoted_field() {
    let d = doc("<table><tr><td><table><tr><td>A</td><td>B</td></tr><tr><td>C</td><td>D</td></tr></table></td><td>E</td></tr></table>");
    let outer = &d.projection().tables()[0];
    let (_, text) = d.table_clipboard_fragment(outer.id, 0..1, 0..2).unwrap();
    assert_eq!(text, "\"A\tB\nC\tD\"\tE");
    let inner = &outer.rows[0].cells[0].nested.as_ref().unwrap()[0];
    let (_, text) = d.table_clipboard_fragment(inner.id, 0..2, 0..2).unwrap();
    assert_eq!(text, "A\tB\nC\tD");
}

#[test]
fn zero_rowspan_follows_group_until_split() {
    let mut d = doc("<table><tbody><tr><td rowspan='0'>A</td><td>B</td></tr><tr><td>C</td></tr></tbody><tbody><tr><td>D</td><td>E</td></tr></tbody></table>");
    edit(&mut d, |table| TableEditIntent::InsertRow {
        table,
        row: 0,
        after: true,
    });
    assert!(String::from_utf8(d.source_bytes())
        .unwrap()
        .contains("rowspan='0'"));
    edit(&mut d, |table| TableEditIntent::Split {
        table,
        row: 0,
        column: 0,
        horizontal: true,
    });
    let t = &d.projection().tables()[0];
    assert_eq!(t.rows[0].cells[0].html.as_ref().unwrap().rowspan, 2);
    assert!(!t.rows[2].cells[0].missing && !t.rows[3].cells[0].missing);
    assert!(String::from_utf8(d.source_bytes())
        .unwrap()
        .contains("rowspan=\"2\""));
}

#[test]
fn nested_edits_target_the_inner_grid() {
    let mut d = doc(
        "<table><tr><td><table><tr><td>A</td><td>B</td></tr></table></td><td>C</td></tr></table>",
    );
    d.insert(1, "!").unwrap();
    let outer = &d.projection().tables()[0];
    let inner = &outer.rows[0].cells[0].nested.as_ref().unwrap()[0];
    let (p, _) = d
        .prepare_table_edit(
            d.id(),
            d.revision(),
            TableEditIntent::Merge {
                table: inner.id,
                rows: 0..1,
                columns: 0..2,
            },
        )
        .unwrap();
    d.commit_model_transaction(p).unwrap();
    assert_eq!(String::from_utf8(d.source_bytes()).unwrap(),"<table><tr><td><table><tr><td colspan=\"2\"><p>A!</p><p>B</p></td></tr></table></td><td>C</td></tr></table>");
}

#[test]
fn headerless_insertion_limits_preserve_containers_and_first_input() {
    for (src, columns, body_rows) in [("", 20, 50), ("> Start", 1, 1), ("- Start", 2, 2)] {
        let mut d = doc(src);
        let at = d.text_len();
        let (p, first) = d
            .prepare_table_edit(
                d.id(),
                d.revision(),
                TableEditIntent::InsertHeaderless {
                    range: at..at,
                    columns,
                    body_rows,
                },
            )
            .unwrap();
        d.commit_model_transaction(p).unwrap();
        let t = &d.projection().tables()[0];
        assert_eq!(t.rows.len(), body_rows);
        assert_eq!(t.columns.len(), columns);
        assert_eq!(t.rows[0].cells[0].range.start, first);
        assert!(t
            .rows
            .iter()
            .flat_map(|r| &r.cells)
            .all(|c| !c.html.as_ref().unwrap().header));
        d.insert(first, "hello").unwrap();
        let reopened = doc(std::str::from_utf8(&d.source_bytes()).unwrap());
        assert_eq!(reopened.owned_text(), d.owned_text());
        assert_eq!(reopened.projection().tables()[0].rows.len(), body_rows);
        assert!(d.undo() && d.undo());
        assert_eq!(d.source_bytes(), src.as_bytes());
    }
}

#[test]
fn single_column_body_split_and_header_only_vertical_split_keep_pipes() {
    for (src, row, horizontal) in [
        ("| A |\n| --- |\n| B |", 1, true),
        ("| A | B |\n| --- | --- |", 0, false),
    ] {
        let mut d = doc(src);
        edit(&mut d, |table| TableEditIntent::Split {
            table,
            row,
            column: 0,
            horizontal,
        });
        let t = &d.projection().tables()[0];
        assert!(t.html.is_none());
        assert_eq!(
            (t.rows.len(), t.columns.len()),
            if horizontal { (3, 1) } else { (1, 3) }
        );
        assert!(d.undo());
        assert_eq!(d.source_bytes(), src.as_bytes());
    }
}

#[test]
fn merge_transfers_one_cell_id_with_its_original_spelling() {
    for (source, rows, columns, id, expected) in [
        (
            "<table><tr><td>A</td><td id='key'>B</td></tr></table>",
            1, 2, "key",
            r#"<table><tr><td id='key' colspan="2"><p>A</p><p>B</p></td></tr></table>"#,
        ),
        (
            "<table><tr><td data-stay='x'>A</td><td colspan=2 ID  = 'a&amp;&quot;b'></td><td>C</td></tr></table>",
            1, 3, "a&\"b",
            r#"<table><tr><td ID  = 'a&amp;&quot;b' data-stay='x' colspan="3"><p>A</p></td><td>C</td></tr></table>"#,
        ),
        (
            "<table><tr><th>A</th><td>X</td></tr><tr><th id=key>B</th><td>Y</td></tr></table>",
            2, 1, "key",
            r#"<table><tr><th id=key rowspan="2"><p>A</p><p>B</p></th><td>X</td></tr><tr><td>Y</td></tr></table>"#,
        ),
    ] {
        let mut d = doc(source);
        edit(&mut d, |table| TableEditIntent::Merge {
            table,
            rows: 0..rows,
            columns: 0..columns,
        });
        assert_eq!(d.source_bytes(), expected.as_bytes(), "{source}");
        let merged = &d.projection().tables()[0].rows[0].cells[0];
        assert_eq!(merged.html.as_ref().unwrap().id.as_deref(), Some(id));
        assert!(d.undo());
        assert_eq!(d.source_bytes(), source.as_bytes());
        assert!(d.redo());
        assert_eq!(d.source_bytes(), expected.as_bytes());
    }
}

#[test]
fn unsafe_merge_is_atomic() {
    for src in [
        "<table><tr><th>A</th><td>B</td></tr></table>",
        "<table><tr><td id=a>A</td><td id=b>B</td></tr></table>",
        "<table><tr><td>A</td><td id=a ID=b>B</td></tr></table>",
        "<table><tr><td id=''>A</td><td id=b>B</td></tr></table>",
        "<table><tr><td>A</td><td id='two words'>B</td></tr></table>",
        "<table><tr><td>A</td><td id=b>B</td><td id='&#98;'>C</td></tr></table>",
        "<table><tr><td>A</td><td id=b data-note='keep'>B</td></tr></table>",
        "<table><tr><td>A</td><td id=b headers=h>B</td></tr></table>",
        "<table><tr><th>A</th><th id=b scope=col>B</th></tr></table>",
        "<table><tr><th>A</th><th id=b>B</th></tr><tr><td headers='a b'>C</td></tr></table>",
        "| A | B |\n| --- | --- |\n| 1 | 2 | surplus |",
    ] {
        let d = doc(src);
        let t = &d.projection().tables()[0];
        assert!(d
            .prepare_table_edit(
                d.id(),
                d.revision(),
                TableEditIntent::Merge {
                    table: t.id,
                    rows: 0..1,
                    columns: 0..2
                }
            )
            .is_err());
        assert_eq!(d.source_bytes(), src.as_bytes());
    }
}

#[test]
fn hole_replacement_and_partial_span_cannot_clear_a_neighbor() {
    let src = "<table><tr><td colspan=2>A</td></tr><tr><td>B</td><td>C</td><td>D</td></tr></table>";
    let d = doc(src);
    for column in [1, 2] {
        let intent = TableEditIntent::ReplaceCells {
            table: d.projection().tables()[0].id,
            rows: 0..2,
            columns: column..column + 1,
            text: "x".into(),
            anchor_row: 0,
            anchor_column: column,
        };
        assert!(d.prepare_table_edit(d.id(), d.revision(), intent).is_err());
        assert_eq!(d.source_bytes(), src.as_bytes());
    }
}

#[test]
fn visible_unicode_space_survives_a_merge() {
    let mut d = doc("<table><tr><td>A</td><td>\u{a0}</td></tr></table>");
    edit(&mut d, |table| TableEditIntent::Merge {
        table,
        rows: 0..1,
        columns: 0..2,
    });
    assert_eq!(d.owned_text(), "A\n\u{a0}");
}

#[test]
fn deleting_a_header_updates_only_explicit_references_to_removed_cells() {
    let deleted = "<tr><th id=group colspan=2>Group</th></tr>";
    let source = format!(concat!(
        "<table><thead>{}<tr><th id='a&amp;b'>A</th><th id=b>B</th></tr></thead>",
        "<tbody><tr><td headers='group a&amp;b' width=50>X</td><td headers=group>Y</td></tr>",
        "<tr><td headers='a&amp;b'>Z</td><td headers=b>W</td></tr></tbody></table>"
    ), deleted);
    let mut d = doc(&source);
    edit(&mut d, |table| TableEditIntent::DeleteRows { table, rows: 0..1 });
    let expected = source.replace(deleted, "")
        .replace("headers='group a&amp;b'", "headers=\"a&amp;b\"")
        .replace("headers=group", "headers=\"\"");
    assert_eq!(d.source_bytes(), expected.as_bytes());
    let data = &d.projection().tables()[0].rows[1];
    assert_eq!(data.cells[0].html.as_ref().unwrap().headers.as_deref(), Some("a&b"));
    assert_eq!(data.cells[1].html.as_ref().unwrap().headers.as_deref(), Some(""));
    assert!(d.undo());
    assert_eq!(d.source_bytes(), source.as_bytes());
    assert!(d.redo());
    assert_eq!(d.source_bytes(), expected.as_bytes());
}

#[test]
fn deleting_an_ambiguous_header_reference_is_atomic() {
    let source = "<table><thead><tr><th id=h>A</th></tr><tr><th id=h>B</th></tr></thead><tr><td headers=h>C</td></tr></table>";
    let mut d = doc(source);
    let table = d.projection().tables()[0].id;
    let intent = TableEditIntent::DeleteRows { table, rows: 0..1 };
    assert!(d.prepare_table_edit(d.id(), d.revision(), intent).is_err());
    assert_eq!(d.source_bytes(), source.as_bytes());
    assert!(!d.undo());
}

#[test]
fn deleting_the_widest_header_moves_surviving_spans_and_drops_empty_tracks() {
    let source = concat!(
        "<table><thead><tr><th rowspan=2>A</th><th colspan=2>B</th></tr>",
        "<tr><th>C</th></tr></thead><tr><td>X</td><td>Y</td></tr></table>"
    );
    let mut d = doc(source);
    edit(&mut d, |table| TableEditIntent::DeleteRows { table, rows: 0..1 });
    let grid = &d.projection().tables()[0];
    assert_eq!(grid.columns.len(), 2);
    assert_eq!(grid.rows.len(), 2);
    assert_eq!(grid.rows[0].cells[0].html.as_ref().unwrap().rowspan, 1);
    assert_eq!(d.owned_text(), "A\nC\nX\nY");
    assert!(d.undo());
    assert_eq!(d.source_bytes(), source.as_bytes());
}

#[test]
fn deleting_header_rows_preserves_the_other_rows_and_authored_sections() {
    let first = "<tr><th>Group</th></tr>\n";
    let second = "<tr><th>Label</th></tr>\n";
    let source = format!(
        "<table><thead align='left'>\n{first}{second}</thead><tbody><tr><td>B</td></tr></tbody></table>"
    );
    for rows in [0..1, 1..2, 0..2] {
        let mut d = doc(&source);
        let mut expected = source.clone();
        for r in rows.clone() {
            expected = expected.replace([first, second][r], "");
        }
        let caret = edit(&mut d, |table| TableEditIntent::DeleteRows { table, rows: rows.clone() });
        assert_eq!(d.source_bytes(), expected.as_bytes());
        let table = &d.projection().tables()[0];
        assert_eq!(table.rows.len(), 3 - rows.len());
        assert_eq!(caret, table.rows[rows.start].cells[0].range.start);
        assert!(!table.rows.last().unwrap().cells[0].html.as_ref().unwrap().header);
        assert!(d.undo());
        assert_eq!(d.source_bytes(), source.as_bytes());
        assert!(d.redo());
        assert_eq!(d.source_bytes(), expected.as_bytes());
    }
}
