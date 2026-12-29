//! Exercise actual Preview key handling with a neighbor on each side of the
//! edited cell. Each edit must preserve the surrounding source and undo once.
use viem_core::command::{CommandStatus, InputEvent, Key};
use viem_core::document::{BoundaryAffinity, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, Document};

fn table(body: &str) -> String {
    format!("<table><tr><td>left</td><td align='right'>{body}</td></tr>\n<tr><td>lower</td><td>last</td></tr></table>")
}

fn check(body: &str, offset: usize, keys: &[Key], expected: &str) {
    check_source(&table(body), offset, keys, &table(expected));
}

fn check_source(source: &str, offset: usize, keys: &[Key], expected: &str) {
    let original =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let at = original.projection().tables()[0].rows[0].cells[1]
        .range
        .start
        + offset;
    let mut core = Core::new(original);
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
    let revision = core.document().revision();
    for &key in keys {
        let out = core
            .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key)))
            .unwrap_or_else(|error| panic!("{source:?} {keys:?} at {key:?}: {error:?}"));
        if let Some(command) = out.command {
            assert!(
                matches!(
                    command.status,
                    CommandStatus::Pending | CommandStatus::Complete
                ) || key == Key::Escape && matches!(command.status, CommandStatus::Cancelled),
                "{source:?} {keys:?} at {key:?}: {:?}",
                command.status
            );
        }
    }
    if keys == [C('d'), C('d')] || keys == [C('V'), C('d')] {
        // Each fixture leaves a following character or empty cell
        // at the original line start, including after the cell's last line.
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            at,
            "{source:?} {keys:?}"
        );
    }
    let saved = core.document().source_bytes();
    assert_eq!(
        std::str::from_utf8(&saved).unwrap(),
        expected,
        "{source:?} {keys:?}"
    );
    let fresh = Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(core.document().owned_text(), fresh.owned_text(), "{source:?} {keys:?}");
    let grid = &fresh.projection().tables()[0];
    assert_eq!((grid.rows.len(), grid.columns.len()), (2, 2));
    if expected == source {
        if !keys.contains(&Enter) && !keys.contains(&ShiftEnter) {
            assert_eq!(core.document().revision(), revision, "{source:?} {keys:?}");
        }
        return;
    }
    core.handle_with_layout(
        view,
        CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
    )
    .unwrap();
    assert_eq!(
        core.document().source_bytes(),
        source.as_bytes(),
        "undo {source:?} {keys:?}"
    );
    core.handle_with_layout(
        view,
        CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
    )
    .unwrap();
    assert_eq!(
        core.document().source_bytes(),
        saved,
        "redo {source:?} {keys:?}"
    );
}

use Key::{BackTab, Backspace, Char as C, Delete, Enter, Escape, ShiftEnter, Tab};

#[test]
fn insert_and_append_follow_cell_line_edges_in_raw_and_markdown_text() {
    for gap in ["", "\n\n"] {
        let before = format!("{gap}onetwo{gap}");
        check(
            &before,
            3,
            &[C('I'), C('A'), Escape],
            &format!("{gap}Aonetwo{gap}"),
        );
        check(
            &before,
            1,
            &[C('A'), C('!'), Escape],
            &format!("{gap}onetwo!{gap}"),
        );
    }
}

#[test]
fn delete_and_replace_target_one_grapheme_or_decoded_entity() {
    check("é👩‍💻x", "é".len(), &[C('x')], "éx");
    check("a&amp;b", 1, &[C('r'), C('X')], "aXb");
    check("abc", 1, &[C('R'), C('X'), C('Y'), Escape], "aXY");
}

#[test]
fn change_word_and_put_keep_other_words_in_the_same_cell() {
    check(
        "one two",
        0,
        &[C('c'), C('i'), C('w'), C('X'), Escape],
        "X two",
    );
    check(
        "one two",
        0,
        &[C('y'), C('i'), C('w'), C('e'), C('p')],
        "oneone two",
    );
}

#[test]
fn line_deletion_removes_only_the_active_hard_line() {
    check("one<br>two", 0, &[C('d'), C('d')], "two");
    for keys in [[C('d'), C('d')], [C('V'), C('d')]] {
        check("one<br>two", 4, &keys, "one");
        check("one<br>two<br>three", 4, &keys, "one<br>three");
    }
    check("one", 0, &[C('d'), C('d')], "");
    let pipe = "| left | one<br>two |\n| --- | --- |\n| lower | last |";
    check_source(pipe, 4, &[C('d'), C('d')], &pipe.replace("<br>two", ""));
}

#[test]
fn open_lines_above_and_below_keep_the_html_grid() {
    check("one", 1, &[C('o'), C('X'), Escape], "one<br>X");
    check("one", 1, &[C('O'), C('X'), Escape], "X<br>one");
}

#[test]
fn enter_and_shift_enter_insert_a_break_in_raw_html() {
    for key in [Enter, ShiftEnter] {
        check("abcd", 2, &[C('i'), key, C('X'), Escape], "ab<br>Xcd");
    }
}

#[test]
fn markdown_cell_enter_splits_a_paragraph_or_continues_the_inner_block() {
    for (before, at, key, after) in [
        ("alpha", 4, Enter, "alph\n\nZa"),
        ("alpha", 4, ShiftEnter, "alph<br>Za"),
        ("**alpha**", 2, Enter, "**al**\n\n**Zpha**"),
        ("- alpha", 2, Enter, "- al\n- Zpha"),
        ("7. alpha", 2, Enter, "7. al\n8. Zpha"),
        ("```\nalpha\n```", 2, Enter, "```\nal\nZpha\n```"),
        ("```\nalpha\n```", 2, ShiftEnter, "```\nal\nZpha\n```"),
    ] {
        let body = format!("\n\n{before}\n\n");
        check(
            &body,
            at,
            &[C('i'), key, C('Z'), Escape],
            &format!("\n\n{after}\n\n"),
        );
        check(&body, at, &[C('i'), key, Backspace, Escape], &body);
    }
}

#[test]
fn markdown_cell_enter_keeps_the_quote_on_both_paragraphs() {
    check(
        "\n\n> alpha\n\n",
        2,
        &[C('i'), Enter, C('Z'), Escape],
        "\n\n> al\n>\n> Zpha\n\n",
    );
}

#[test]
fn markdown_cell_enter_preserves_edge_spaces() {
    check(
        "\n\nalpha beta\n\n",
        5,
        &[C('i'), Enter, Escape],
        "\n\nalpha\n\n&#32;beta\n\n",
    );
    check(
        "\n\nalpha beta\n\n",
        6,
        &[C('i'), Enter, Escape],
        "\n\nalpha&#32;\n\nbeta\n\n",
    );
}

#[test]
fn markdown_cell_enter_renumbers_following_siblings() {
    check(
        "\n\n7. alpha\n8. beta\n\n",
        2,
        &[C('i'), Enter, Escape],
        "\n\n7. al\n8. pha\n9. beta\n\n",
    );
}

#[test]
fn markdown_cell_enter_on_an_empty_item_leaves_the_list_inside_the_cell() {
    check(
        "\n\n- alpha\n\n",
        0,
        &[C('A'), Enter, Enter, C('Z'), Escape],
        "\n\n- alpha\n\nZ\n\n",
    );
}

#[test]
fn typing_in_the_empty_markdown_paragraph_after_enter_retires_its_placeholder() {
    for (before, after) in [("alpha", "alpha\n\nZ"), ("- alpha", "- alpha\n- Z")] {
        check(
            &format!("\n\n{before}\n\n"),
            0,
            &[C('A'), Enter, C('Z'), Escape],
            &format!("\n\n{after}\n\n"),
        );
    }
}

#[test]
fn joining_or_deleting_breaks_preserves_both_text_runs() {
    check("one<br>two", 0, &[C('J')], "one two");
    check("one<br>two", 0, &[C('g'), C('J')], "onetwo");
    check("one<br>two", 4, &[C('i'), Backspace, Escape], "onetwo");
    check("one<br>two", 2, &[C('a'), Delete, Escape], "onetwo");
}

#[test]
fn deletion_keys_cannot_cross_a_cell_edge() {
    for key in [Backspace, Key::Ctrl('w'), Key::Ctrl('u')] {
        check("abc", 0, &[C('i'), key, Escape], "abc");
    }
    check("abc", 1, &[C('A'), Delete, Escape], "abc");
}

#[test]
fn tab_then_backtab_replaces_the_whole_cell_even_with_a_break() {
    check(
        "one<br>two",
        0,
        &[C('i'), Tab, BackTab, C('X'), Escape],
        "\n\nX\n\n",
    );
}

#[test]
fn joining_paragraphs_keeps_the_cell() {
    for (before, after) in [
        ("<p>one</p><p>two</p>", "<p>one two</p>"),
        ("\n\none\n\ntwo\n\n", "\n\none two\n\n"),
        ("\n\n- one\n- two\n\n", "\n\n- one two\n\n"),
    ] {
        check(before, 0, &[C('J')], after);
        check(
            before,
            4,
            &[C('i'), Backspace, Escape],
            &after.replace("one two", "onetwo"),
        );
    }
}

#[test]
fn joins_keep_inline_styles_anchors_and_list_owners() {
    check(
        "one\n\n**two**\n\n",
        0,
        &[C('J')],
        "one <strong>two</strong>\n\n",
    );
    check(
        "\n\n**one**\n\n*two*\n\n",
        0,
        &[C('J')],
        "\n\n**one** *two*\n\n",
    );
    for (before, after) in [
        ("<p>one</p>\n  <p>two</p>", "<p>one two</p>"),
        (
            "<p><b>one</b></p><p><i>two</i></p>",
            "<p><b>one</b> <i>two</i></p>",
        ),
        (
            "<p>one</p><p id='target'>two</p>",
            "<p>one <span id='target'>two</span></p>",
        ),
        (
            "<ul><li>one</li><li>two</li></ul>",
            "<ul><li>one two</li></ul>",
        ),
        (
            "<ol start='4'><li>one</li>\n <li>two</li></ol>",
            "<ol start='4'><li>one two</li></ol>",
        ),
    ] {
        check(before, 0, &[C('J')], after);
        let no_space = after.replacen("e ", "e", 1).replace("</b> ", "</b>");
        check(before, 0, &[C('g'), C('J')], &no_space);
        check(before, 4, &[C('i'), Backspace, Escape], &no_space);
    }
}

#[test]
fn deleting_one_paragraph_of_a_merged_cell_keeps_the_others() {
    for (before, first, last) in [
        ("<p>one</p><p>two</p>", "<p>one</p>", "<p>two</p>"),
        ("\n\none\n\ntwo\n\n", "\n\none\n\n", "\n\ntwo\n\n"),
        ("\n\n- one\n- two\n\n", "\n\n- one\n\n", "\n\n- two\n\n"),
    ] {
        let merged = |body: &str| {
            format!("<table><tr><td>left</td><td rowspan='2'>{body}</td></tr><tr><td>lower</td></tr></table>")
        };
        check_source(&merged(before), 0, &[C('d'), C('d')], &merged(last));
        check_source(&merged(before), 4, &[C('d'), C('d')], &merged(first));
    }
}

#[test]
fn deleting_a_word_that_fills_one_cell_paragraph_keeps_its_caret() {
    let body = "\n\none\n\ntwo\n\n";
    check(body, 0, &[C('d'), C('i'), C('w')], "\n\n<span></span>\n\ntwo\n\n");
    check(body, 4, &[C('d'), C('w')], "\n\none\n\n<span></span>\n\n");
}

#[test]
fn single_cell_commands_at_each_character_preserve_the_rest_of_the_grid() {
    use unicode_segmentation::UnicodeSegmentation;
    for source in [
        "| left | a🌱éb |\n| --- | --- |\n| lower | last |",
        &table("a🌱éb"),
        &table("\n\na🌱éb\n\n"),
    ] {
        let text = "a🌱éb";
        for (offset, grapheme) in text.grapheme_indices(true) {
            let end = offset + grapheme.len();
            for (keys, range, value) in [
                (&[C('i'), C(' '), Escape][..], offset..offset, " "),
                (&[C('a'), C('|'), Escape], end..end, "|"),
                (&[C('r'), C('Z')], offset..end, "Z"),
                (&[C('x')], offset..end, ""),
                (&[C('s'), C('Q'), Escape], offset..end, "Q"),
                (&[C('D')], offset..text.len(), ""),
                (&[C('y'), C('y'), C('p')], text.len()..text.len(), "\na🌱éb"),
                (&[C('y'), C('y'), C('P')], 0..0, "a🌱éb\n"),
            ] {
                let label = format!("{source:?} at {offset} {keys:?}");
                let mut expected = text.to_owned();
                expected.replace_range(range, value);
                let open = |bytes: Vec<u8>| Document::from_bytes(bytes, Encoding::Utf8, Format::Markdown).unwrap();
                let mut core = Core::new(open(source.as_bytes().to_vec()));
                let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
                let at = core.document().owned_text().find(text).unwrap() + offset;
                core.handle_with_layout(view, CoreEvent::PlaceCursor {
                    document_revision: core.document().revision(), text_offset: at,
                    affinity: BoundaryAffinity::Downstream, extend_selection: false,
                }).unwrap();
                for key in keys {
                    let result = core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(*key)))
                        .unwrap_or_else(|e| panic!("{label}: {e:?}")).command.unwrap();
                    assert!(matches!(result.status, CommandStatus::Complete | CommandStatus::Pending | CommandStatus::Cancelled),
                        "{label}: {:?}", result.status);
                }
                let saved = core.document().source_bytes();
                for doc in [core.document(), &open(saved.clone())] {
                    let grid = &doc.projection().tables()[0];
                    assert_eq!((grid.rows.len(), grid.columns.len()), (2, 2), "{label}");
                    assert_eq!(doc.owned_text(), format!("left\n{expected}\nlower\nlast"), "{label}");
                    assert_eq!(&doc.owned_text()[grid.rows[0].cells[1].range.clone()], expected, "{label}");
                }
                core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
                assert_eq!(core.document().source_bytes(), source.as_bytes(), "{label}");
                core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo)).unwrap();
                assert_eq!(core.document().source_bytes(), saved, "{label}");
            }
        }
    }
}

#[test]
fn deleting_the_last_word_of_a_quoted_markdown_cell_keeps_the_paragraph() {
    let quote = |s: &str| format!("> {}", table(s).replace('\n', "\r\n> "));
    check_source(&quote("\n\nfoo\n\nz\n\n"), 4, &[C('d'), C('w')],
        &quote("\n\nfoo\n\n<span></span>\n\n"));
}

#[test]
fn putting_yanked_lines_across_a_grid_boundary_uses_only_their_text_in_the_cell() {
    let source = "before\n\n<table><tr><td>one</td><td>two</td></tr></table>\n\nafter";
    let at = "before\none\n".len();
    for (key, expected) in [('P', "two<br>after<br>two"), ('p', "two<br>two<br>after")] {
        let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 480., 300.);
        let place = CoreEvent::PlaceCursor {
            document_revision: core.document().revision(), text_offset: at,
            affinity: BoundaryAffinity::Downstream, extend_selection: false,
        };
        core.handle_with_layout(view, place.clone()).unwrap();
        for k in [C('V'), C('j'), C('y'), Escape] {
            core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(k))).unwrap();
        }
        assert_eq!(core.command_state(view).unwrap().register('"').unwrap().text, "two\nafter\n");
        core.handle_with_layout(view, place).unwrap();
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::key(key))).unwrap();
        let saved = core.document().source_bytes();
        assert_eq!(saved, source.replace("two", expected).as_bytes(), "{key}");
        let fresh = Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
        assert_eq!(fresh.owned_text(), core.document().owned_text());
        core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo)).unwrap();
        assert_eq!(core.document().source_bytes(), saved);
    }
}
