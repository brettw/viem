use viem_core::command::{InputEvent, Key, Mode};
use viem_core::document::{BoundaryAffinity, Document, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, ViewId};

type Editor = Core<MockTextMeasurementProvider>;

fn editor(source: &str, at: usize) -> (Editor, ViewId) {
    let document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let mut core = Core::new(document);
    let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
    core.handle_with_layout(
        view,
        CoreEvent::PlaceCursor {
            document_revision: core.document().revision(),
            text_offset: at,
            affinity: BoundaryAffinity::Downstream,
            extend_selection: false,
        },
    )
    .unwrap();
    (core, view)
}

fn press(core: &mut Editor, view: ViewId, inputs: impl IntoIterator<Item = InputEvent>) {
    for input in inputs {
        core.handle_with_layout(view, CoreEvent::Input(input))
            .unwrap();
    }
}

fn source(core: &Editor) -> String {
    String::from_utf8(core.document().source_bytes()).unwrap()
}

fn undo(core: &mut Editor, view: ViewId) {
    core.handle(
        view,
        CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
    )
    .unwrap();
}

fn table_shape(source: &str) -> (usize, usize) {
    let document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let rows = &document.projection().tables()[0].rows;
    (rows.last().unwrap().range.start, rows.len())
}

/// Normal-mode Down from the last row opens the paragraph after a table
/// that ends the document; typing there keeps it. The exit and the typing
/// are separate undo units.
#[test]
fn normal_down_on_the_last_row_opens_a_paragraph_after_the_table() {
    for (original, expected) in [
        (
            "<table><tr><td>A</td></tr></table>",
            "<table><tr><td>A</td></tr></table>\n\nx\n",
        ),
        (
            "<p><table><tr><td>A</td></tr></table></p>\r\n",
            "<p><table><tr><td>A</td></tr></table></p>\r\n\r\nx\r\n",
        ),
        (
            "> <table><tr><td>A</td></tr></table>\n",
            "> <table><tr><td>A</td></tr></table>\n>\n> x\n",
        ),
        (
            "| a | b |\n| - | - |\n| c | d |\n",
            "| a | b |\n| - | - |\n| c | d |\n\nx\n",
        ),
        (
            "| a | b |\n| - | - |\n| c | d |",
            "| a | b |\n| - | - |\n| c | d |\n\nx\n",
        ),
        (
            "| a |\r\n| - |\r\n| c |\r\n",
            "| a |\r\n| - |\r\n| c |\r\n\r\nx\r\n",
        ),
        (
            "> | a |\n> | - |\n> | c |\n",
            "> | a |\n> | - |\n> | c |\n>\n> x\n",
        ),
        (
            "- i\n\n  | a |\n  | - |\n  | c |\n",
            "- i\n\n  | a |\n  | - |\n  | c |\n\n  x\n",
        ),
        ("| a | b |\n| - | - |\n", "| a | b |\n| - | - |\n\nx\n"),
    ] {
        for down in [Key::Down, Key::Char('j')] {
            let (row, rows) = table_shape(original);
            let (mut core, view) = editor(original, row);
            press(&mut core, view, [InputEvent::Key(down)]);
            assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
            assert!(core
                .document()
                .projection()
                .table_at(core.command_state(view).unwrap().cursor())
                .is_none());
            press(
                &mut core,
                view,
                [
                    InputEvent::key('i'),
                    InputEvent::text("x"),
                    InputEvent::Key(Key::Escape),
                ],
            );
            assert_eq!(source(&core), expected, "{original:?} {down:?}");
            assert_eq!(core.document().projection().tables()[0].rows.len(), rows);
            undo(&mut core, view);
            undo(&mut core, view);
            assert_eq!(source(&core), original, "{original:?} {down:?}");
            assert!(!core.document().is_dirty());
        }
    }
}

#[test]
fn o_on_the_last_row_adds_a_line_in_its_cell() {
    for (original, expected) in [
        (
            "| a | b |\n| - | - |\n| c | d |\n",
            "| a | b |\n| - | - |\n| c<br>x | d |\n",
        ),
        (
            "| a | b |\n| - | - |\n| c | d |",
            "| a | b |\n| - | - |\n| c<br>x | d |",
        ),
        (
            "<table><tr><td>A</td></tr></table>",
            "<table><tr><td>A<br>x</td></tr></table>",
        ),
        (
            "<table><tr><td>A</td></tr><tr><td>B</td></tr></table>\n\nnext\n",
            "<table><tr><td>A</td></tr><tr><td>B<br>x</td></tr></table>\n\nnext\n",
        ),
    ] {
        let (row, rows) = table_shape(original);
        let (mut core, view) = editor(original, row);
        press(
            &mut core,
            view,
            [
                InputEvent::key('o'),
                InputEvent::text("x"),
                InputEvent::Key(Key::Escape),
            ],
        );
        assert_eq!(source(&core), expected, "{original:?}");
        assert_eq!(core.document().projection().tables()[0].rows.len(), rows);
        undo(&mut core, view);
        assert_eq!(source(&core), original, "{original:?}");
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(source(&core), expected, "{original:?}");
    }
}

#[test]
fn o_above_the_last_row_still_adds_a_line_in_its_cell() {
    let (mut core, view) = editor("| a | b |\n| - | - |\n| c | d |\n", 0);
    press(
        &mut core,
        view,
        [
            InputEvent::key('o'),
            InputEvent::text("x"),
            InputEvent::Key(Key::Escape),
        ],
    );
    assert_eq!(source(&core), "| a<br>x | b |\n| - | - |\n| c | d |\n");
}

#[test]
fn enter_on_an_empty_last_row_replaces_it_with_a_paragraph_after_the_table() {
    for (original, expected) in [
        (
            "<table><tr><td>A</td></tr><tr><td></td></tr></table>",
            "<table><tr><td>A</td></tr></table>\n\nx\n",
        ),
        (
            "| a | b |\n| - | - |\n|  |  |\n",
            "| a | b |\n| - | - |\n\nx\n",
        ),
        ("| a |\n| - |\n| c |\n|  |\n", "| a |\n| - |\n| c |\n\nx\n"),
        ("| a |\n| - |\n|  |\n", "| a |\n| - |\n\nx\n"),
        ("> | a |\n> | - |\n> |  |\n", "> | a |\n> | - |\n>\n> x\n"),
    ] {
        let (mut core, view) = editor(original, table_shape(original).0);
        press(
            &mut core,
            view,
            [
                InputEvent::key('i'),
                InputEvent::Key(Key::Enter),
                InputEvent::text("x"),
            ],
        );
        assert_eq!(source(&core), expected, "{original:?}");
        assert_eq!(core.command_state(view).unwrap().mode(), Mode::Insert);
        press(&mut core, view, [InputEvent::Key(Key::Escape)]);
        undo(&mut core, view);
        assert_eq!(source(&core), original, "{original:?}");
    }
}

#[test]
fn enter_in_a_nonempty_or_earlier_row_adds_a_line_in_its_cell() {
    for (original, at, expected) in [
        (
            "| a | b |\n| - | - |\n| c |  |\n",
            4,
            "| a | b |\n| - | - |\n| <br>c |  |\n",
        ),
        (
            "| a |\n| - |\n|  |\n| c |\n",
            2,
            "| a |\n| - |\n| <br> |\n| c |\n",
        ),
    ] {
        let (mut core, view) = editor(original, at);
        press(
            &mut core,
            view,
            [InputEvent::key('i'), InputEvent::Key(Key::Enter)],
        );
        assert_eq!(source(&core), expected, "{original:?}");
    }
}

#[test]
fn down_from_a_final_table_row_opens_a_paragraph_that_typing_keeps() {
    let original = "| a | b |\n| - | - |\n| c | d |\n";
    let (mut core, view) = editor(original, 6);
    press(
        &mut core,
        view,
        [
            InputEvent::key('A'),
            InputEvent::Key(Key::Down),
            InputEvent::text("x"),
        ],
    );
    assert_eq!(source(&core), "| a | b |\n| - | - |\n| c | d |\n\nx\n");
    press(&mut core, view, [InputEvent::Key(Key::Escape)]);
    undo(&mut core, view);
    assert_eq!(source(&core), original);
}

#[test]
fn leaving_the_paragraph_down_opened_without_typing_removes_it() {
    let original = "> | a | b |\n> | - | - |\n> | c | d |\n";
    for leave in [Key::Escape, Key::Up] {
        let (mut core, view) = editor(original, 6);
        press(
            &mut core,
            view,
            [InputEvent::key('A'), InputEvent::Key(Key::Down)],
        );
        assert_ne!(source(&core), original);
        assert_eq!(core.command_state(view).unwrap().cursor(), 8);
        press(&mut core, view, [InputEvent::Key(leave)]);
        assert_eq!(source(&core), original, "{leave:?}");
        assert!(!core.document().is_dirty());
        assert!(core
            .document()
            .projection()
            .table_at(core.command_state(view).unwrap().cursor())
            .is_some());
        // Down opens it again from the restored row.
        if leave == Key::Up {
            press(
                &mut core,
                view,
                [InputEvent::Key(Key::Down), InputEvent::text("y")],
            );
            assert_eq!(
                source(&core),
                "> | a | b |\n> | - | - |\n> | c | d |\n>\n> y\n"
            );
        }
    }
}

#[test]
fn down_does_not_edit_when_text_follows_the_table_or_in_visual() {
    let followed = "| a |\n| - |\n| c |\n\nnext\n";
    let (mut core, view) = editor(followed, 2);
    press(
        &mut core,
        view,
        [InputEvent::key('A'), InputEvent::Key(Key::Down)],
    );
    assert_eq!(source(&core), followed);
    assert!(core.command_state(view).unwrap().cursor() >= 4);
    for key in [Key::Down, Key::Char('j')] {
        let (mut core, view) = editor(followed, 2);
        press(&mut core, view, [InputEvent::Key(key)]);
        assert_eq!(source(&core), followed);
        assert!(core.command_state(view).unwrap().cursor() >= 4);
    }

    let last = "| a |\n| - |\n| c |\n";
    for key in [Key::Down, Key::Char('j')] {
        let (mut core, view) = editor(last, 2);
        press(
            &mut core,
            view,
            [InputEvent::key('v'), InputEvent::Key(key)],
        );
        assert_eq!(source(&core), last);
        assert_eq!(
            core.command_state(view).unwrap().mode(),
            Mode::VisualCharacter
        );
    }
}

/// A counted `j` that runs out of rows stops on the paragraph after the
/// table, but one that lands exactly on the last row stays there.
#[test]
fn counted_j_opens_the_paragraph_only_when_it_runs_out_of_rows() {
    let original = "| a |\n| - |\n| b |\n| c |\n";
    let (mut core, view) = editor(original, 0);
    press(
        &mut core,
        view,
        [InputEvent::key('2'), InputEvent::key('j')],
    );
    assert_eq!(source(&core), original);
    assert_eq!(core.command_state(view).unwrap().cursor(), 4);
    let (mut core, view) = editor(original, 0);
    press(
        &mut core,
        view,
        [InputEvent::key('5'), InputEvent::key('j')],
    );
    assert_eq!(core.document().owned_text(), "a\nb\nc\n");
    assert_eq!(core.command_state(view).unwrap().cursor(), 6);
}

/// Moving away from the paragraph Normal-mode Down opened, before anything
/// changes it, removes it again and leaves the history where it was.
#[test]
fn leaving_the_paragraph_normal_down_opened_removes_it() {
    for original in [
        "| a | b |\n| - | - |\n| c | d |\n",
        "| a | b |\n| - | - |\n| c | d |",
        "| a |\r\n| - |\r\n| c |\r\n",
        "<table><tr><td>A</td></tr></table>",
    ] {
        for leave in [
            vec![Key::Up],
            vec![Key::Char('k')],
            vec![Key::Char('g'), Key::Char('g')],
            vec![Key::Char('i'), Key::Escape, Key::Up],
        ] {
            let row = table_shape(original).0;
            let (mut core, view) = editor(original, row);
            let history = core.document().history_status().current;
            press(&mut core, view, [InputEvent::Key(Key::Char('j'))]);
            assert_ne!(source(&core), original);
            press(
                &mut core,
                view,
                leave.iter().map(|key| InputEvent::Key(*key)),
            );
            assert_eq!(source(&core), original, "{original:?} {leave:?}");
            assert!(!core.document().is_dirty());
            assert_eq!(core.document().history_status().current, history);
            let cursor = core.command_state(view).unwrap().cursor();
            assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
            if leave[0] == Key::Char('g') {
                // The jump from the removed paragraph returns to its row.
                assert_eq!(cursor, 0);
                press(
                    &mut core,
                    view,
                    [InputEvent::key('`'), InputEvent::key('`')],
                );
                assert_eq!(
                    core.command_state(view).unwrap().cursor(),
                    row,
                    "{original:?}"
                );
            } else {
                assert_eq!(cursor, row, "{original:?} {leave:?}");
            }
        }
    }
}

#[test]
fn j_above_the_last_row_only_moves() {
    let original = "| a |\n| - |\n| b |\n| c |\n";
    let (mut core, view) = editor(original, 0);
    let history = core.document().history_status().current;
    press(&mut core, view, [InputEvent::key('j')]);
    assert_eq!(source(&core), original);
    assert_eq!(core.document().history_status().current, history);
    assert_eq!(core.command_state(view).unwrap().cursor(), 2);
}

#[test]
fn another_view_keeps_its_place_while_down_opens_and_removes_the_paragraph() {
    let original = "| a |\n| - |\n| c |\n";
    let (mut core, view) = editor(original, 2);
    let other = core.add_view(MockTextMeasurementProvider::new(), 300., 400.);
    press(&mut core, other, [InputEvent::key('l')]);
    let other_cursor = core.command_state(other).unwrap().cursor();
    press(
        &mut core,
        view,
        [InputEvent::key('A'), InputEvent::Key(Key::Down)],
    );
    assert_eq!(core.command_state(other).unwrap().cursor(), other_cursor);
    press(&mut core, view, [InputEvent::Key(Key::Escape)]);
    assert_eq!(source(&core), original);
    assert_eq!(core.command_state(other).unwrap().cursor(), other_cursor);
    assert_eq!(core.command_state(view).unwrap().mode(), Mode::Normal);
}

#[test]
fn nested_exit_opens_a_paragraph_in_the_parent_cell() {
    let original = "<table><tr><td><table><tr><td>A</td></tr></table></td></tr></table>";
    let (mut core, view) = editor(original, 0);
    press(
        &mut core,
        view,
        [
            InputEvent::key('A'),
            InputEvent::Key(Key::Down),
            InputEvent::text("x"),
            InputEvent::Key(Key::Escape),
        ],
    );
    assert_eq!(
        source(&core),
        "<table><tr><td><table><tr><td>A</td></tr></table><p>x</p></td></tr></table>"
    );
    undo(&mut core, view);
    assert_eq!(source(&core), original);
}

#[test]
fn wrapped_table_exits_follow_presentation_divs_but_stay_inside_details() {
    let table = "<table><tr><td>A</td></tr></table>";
    for (before, after, suffix) in [
        ("<p>", "</p>", "</p>\n\nx\n"),
        ("<P align='center'>\n", "\n</P>", "\n</P>\n\nx\n"),
        ("<div align=\"center\">", "</div>", "</div>\n\nx\n"),
        ("<div align=\"center\">\n", "\n</div>", "\n</div>\n\nx\n"),
        (
            "<div align=\"center\">\n\n",
            "\n\n</div>",
            "\n\n</div>\n\nx\n",
        ),
        (
            "<details><summary>Note</summary>",
            "</details>",
            "<p>x</p></details>",
        ),
        (
            "<details>\n<summary>Note</summary>\n",
            "\n</details>",
            "<p>x</p>\n</details>",
        ),
        (
            "<details><div>",
            "</div></details>",
            "</div><p>x</p></details>",
        ),
    ] {
        let original = format!("{before}{table}{after}");
        let (mut core, view) = editor(&original, table_shape(&original).0);
        assert!(core.document().owned_text().ends_with('A'), "{original}");
        press(
            &mut core,
            view,
            [
                InputEvent::key('A'),
                InputEvent::Key(Key::Down),
                InputEvent::text("x"),
                InputEvent::Key(Key::Escape),
            ],
        );
        assert_eq!(
            source(&core),
            format!("{before}{table}{suffix}"),
            "{original}"
        );
        assert!(core.document().owned_text().ends_with("A\nx"));
        undo(&mut core, view);
        assert_eq!(source(&core), original);
    }
}

#[test]
fn enter_removes_the_full_empty_html_row_including_its_container_prefix() {
    for prefix in ["", "> "] {
        let before = format!("{prefix}<table>\n{prefix}<tr><td>A</td></tr>\n");
        let original = format!("{before}{prefix}<tr><td></td></tr>\n{prefix}</table>\n");
        let (mut core, view) = editor(&original, table_shape(&original).0);
        press(
            &mut core,
            view,
            [
                InputEvent::key('i'),
                InputEvent::Key(Key::Enter),
                InputEvent::text("x"),
            ],
        );
        assert_eq!(
            source(&core),
            format!("{before}{prefix}</table>\n{}\n{prefix}x\n", prefix.trim())
        );
        undo(&mut core, view);
        assert_eq!(source(&core), original);
    }
}

#[test]
fn down_at_a_wrapped_table_opens_and_cancels_the_temporary_paragraph() {
    for wrap in ["p", "div", "details"] {
        let original = format!("<{wrap}><table><tr><td>A</td></tr></table></{wrap}>");
        let (mut core, view) = editor(&original, 0);
        press(
            &mut core,
            view,
            [InputEvent::key('A'), InputEvent::Key(Key::Down)],
        );
        assert_eq!(core.document().owned_text(), "A\n");
        press(&mut core, view, [InputEvent::Key(Key::Escape)]);
        assert_eq!(source(&core), original);
        assert!(!core.document().is_dirty());
    }
}

#[test]
fn exiting_after_a_same_line_comment_keeps_the_comment_visible_and_anchored() {
    let comment = "<!-- café <em>note</em> -->";
    let table = "<table><tr><td>A</td></tr>";
    {
        let empty = "<tr><td></td><td></td></tr>";
        let original = format!("{table}{empty}</table>  {comment} \t\n\nnext\n");
        let (mut core, view) = editor(&original, table_shape(&original).0);
        let other = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        core.handle_with_layout(
            other,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: core.document().owned_text().find("note").unwrap(),
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        press(
            &mut core,
            view,
            [InputEvent::key('i'), InputEvent::Key(Key::Enter)],
        );
        assert_eq!(
            core.document().owned_text(),
            format!("A\n{comment}\n\nnext"),
            "{original}"
        );
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            "A\n".len() + comment.len() + 1
        );
        press(
            &mut core,
            view,
            [InputEvent::text("x"), InputEvent::Key(Key::Escape)],
        );
        let expected = format!("{table}</table>  {comment} \t\n\nx\n\nnext\n");
        assert_eq!(source(&core), expected);
        assert_eq!(core.document().owned_text(), format!("A\n{comment}\nx\nnext"));
        assert_eq!(
            core.command_state(other).unwrap().cursor(),
            core.document().owned_text().find("note").unwrap()
        );
        undo(&mut core, view);
        assert_eq!(source(&core), original);
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(source(&core), expected);
    }
}

#[test]
fn backward_deletion_stops_at_the_paragraph_opened_after_a_table_comment() {
    let original = "before\n\n<p><table><tr><td>solo</td></tr><tr><td></td></tr></table></p><!-- note -->\n\nafter";
    let (mut core, view) = editor(original, table_shape(original).0);
    press(
        &mut core,
        view,
        [InputEvent::key('i'), InputEvent::Key(Key::Enter)],
    );
    let opened = source(&core);
    let trimmed = original.replace("<tr><td></td></tr>", "");
    assert_eq!(opened, trimmed.replace("\n\nafter", "\n\n\n\nafter"));
    let at = core.command_state(view).unwrap().cursor();
    let revision = core.document().revision();
    for key in [Key::Ctrl('w'), Key::Ctrl('u'), Key::Backspace] {
        let result = core
            .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key)))
            .unwrap();
        assert_eq!(
            result.command.unwrap().status,
            viem_core::command::CommandStatus::Complete,
            "{key:?}"
        );
        assert_eq!(core.document().revision(), revision, "{key:?}");
        assert_eq!(core.command_state(view).unwrap().cursor(), at, "{key:?}");
        assert_eq!(source(&core), opened, "{key:?}");
    }
    press(
        &mut core,
        view,
        [InputEvent::text("x"), InputEvent::Key(Key::Escape)],
    );
    assert_eq!(
        source(&core),
        trimmed.replace("\n\nafter", "\n\nx\n\nafter")
    );
    undo(&mut core, view);
    assert_eq!(source(&core), original);
}

#[test]
fn insertions_at_a_trailing_comment_keep_the_table_and_literal_whitespace() {
    let table = "<p><table><tr><td>solo</td></tr></table></p>";
    let original = format!("{table}<!-- note -->");
    for (offset, input, inserted) in [
        (0, InputEvent::text(" | "), " | "),
        (1, InputEvent::Key(Key::Tab), "\t"),
        (2, InputEvent::Key(Key::BackTab), "\t"),
        (4, InputEvent::Key(Key::BackTab), "\t"),
        (8, InputEvent::text("  "), "  "),
    ] {
        let at = "solo\n".len() + offset;
        let (mut core, view) = editor(&original, at);
        let mut expected = core.document().owned_text();
        expected.insert_str(at, inserted);
        press(
            &mut core,
            view,
            [InputEvent::key('i'), input, InputEvent::Key(Key::Escape)],
        );
        let edited = source(&core);
        assert!(edited.starts_with(table), "{offset}: {edited}");
        assert_eq!(core.document().owned_text(), expected, "{offset}: {edited}");
        let fresh =
            Document::from_bytes(edited.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        assert_eq!(fresh.owned_text(), expected, "{offset}: {edited}");
        assert_eq!(fresh.projection().tables().len(), 1);
        undo(&mut core, view);
        assert_eq!(source(&core), original);
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(source(&core), edited);
    }
}

#[test]
fn empty_row_enter_exits_after_the_closing_paragraph() {
    let original = "<p><table><tr><td>A</td></tr><tr><td></td></tr></table></p>";
    let (mut core, view) = editor(original, table_shape(original).0);
    press(
        &mut core,
        view,
        [
            InputEvent::key('i'),
            InputEvent::Key(Key::Enter),
            InputEvent::text("x"),
        ],
    );
    assert_eq!(
        source(&core),
        "<p><table><tr><td>A</td></tr></table></p>\n\nx\n"
    );
    undo(&mut core, view);
    assert_eq!(source(&core), original);
}

#[test]
fn table_exits_preserve_invalid_source_bytes() {
    // Invalid bytes decode to U+FFFD, whose encoding is longer than the byte
    // it stands for. Exit points come from the physical source line, never
    // from re-encoding its decoded text.
    let cases: [(&[u8], &[InputEvent], &[u8]); 3] = [
        (
            b"\xef\xbb\xbf<table><tr><td>a\xff</td></tr></table>",
            &[InputEvent::key('A'), InputEvent::Key(Key::Down)],
            b"\xef\xbb\xbf<table><tr><td>a\xff</td></tr></table>\n\nx\n",
        ),
        (
            b"<table><tr><td>A</td></tr><tr><td></td></tr></table> <!-- \xff -->\n",
            &[InputEvent::key('i'), InputEvent::Key(Key::Enter)],
            b"<table><tr><td>A</td></tr></table> <!-- \xff -->\n\nx\n",
        ),
        (
            b"| a |\n| - |\n| c\xff |\n|  |\n",
            &[InputEvent::key('i'), InputEvent::Key(Key::Enter)],
            b"| a |\n| - |\n| c\xff |\n\nx\n",
        ),
    ];
    for (original, keys, expected) in cases {
        let document =
            Document::from_bytes_detect_encoding(original.to_vec(), Format::Markdown).unwrap();
        let rows = &document.projection().tables()[0].rows;
        let row = rows.last().unwrap().range.start;
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        core.handle_with_layout(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: row,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        press(&mut core, view, keys.iter().cloned());
        press(
            &mut core,
            view,
            [InputEvent::text("x"), InputEvent::Key(Key::Escape)],
        );
        assert_eq!(core.document().source_bytes(), expected, "{original:?}");
        undo(&mut core, view);
        assert_eq!(core.document().source_bytes(), original, "{original:?}");
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), expected, "{original:?}");
    }
}
