use viem_core::command::{CommandStatus, InputEvent, Key};
use viem_core::document::{BoundaryAffinity, Document, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, ViewId};

fn document(source: &str) -> Document {
    Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap()
}
fn table(body: &str) -> String {
    format!(
        "<table><tr><td rowspan='2'>left</td><td>{body}</td></tr><tr><td>safe</td></tr></table>"
    )
}

type Editor = Core<MockTextMeasurementProvider>;
fn input(core: &mut Editor, view: ViewId, event: InputEvent) {
    let escape = matches!(event, InputEvent::Key(Key::Escape));
    let out = core
        .handle_with_layout(view, CoreEvent::Input(event))
        .unwrap();
    if let Some(command) = out.command {
        assert!(
            matches!(
                command.status,
                CommandStatus::Complete | CommandStatus::Pending
            ) || escape && matches!(command.status, CommandStatus::Cancelled),
            "{:?}",
            command.status
        );
    }
}
fn check_source(core: &Editor, body: &str) {
    let saved = core.document().source_bytes();
    assert_eq!(std::str::from_utf8(&saved).unwrap(), table(body));
    let reopened = document(&table(body));
    assert_eq!(reopened.owned_text(), core.document().owned_text());
    assert_eq!(reopened.projection().tables()[0].rows.len(), 2);
}

#[test]
fn typing_a_space_at_the_end_of_an_html_cell_advances_the_caret_and_survives_reopening() {
    for (body, protected, continued) in [
        ("one", "one&#32;", "one two"),
        ("\n\none\n\n", "\n\none&#32;\n\n", "\n\none two\n\n"),
        ("<p>one</p>", "<p>one&#32;</p>", "<p>one two</p>"),
        ("\n\n- one\n\n", "\n\n- one&#32;\n\n", "\n\n- one two\n\n"),
    ] {
        let doc = document(&table(body));
        let start = doc.projection().tables()[0].rows[0].cells[1].range.start;
        let mut core = Core::new(doc);
        let view = core.add_view(MockTextMeasurementProvider::new(), 180., 400.);
        core.handle_with_layout(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: start,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        input(&mut core, view, InputEvent::key('A'));
        assert_eq!(core.command_state(view).unwrap().cursor(), start + 3);
        input(&mut core, view, InputEvent::text(" "));
        assert_eq!(core.command_state(view).unwrap().cursor(), start + 4);
        assert_eq!(core.document().owned_text(), "left\none \nsafe");
        check_source(&core, protected);
        input(&mut core, view, InputEvent::text("two"));
        input(&mut core, view, InputEvent::Key(Key::Escape));
        check_source(&core, continued);
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        check_source(&core, body);
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        check_source(&core, continued);
    }
}

#[test]
fn filling_an_empty_cell_preserves_multiple_spaces_and_backspace() {
    let mut core = Core::new(document(&table("")));
    let view = core.add_view(MockTextMeasurementProvider::new(), 300., 400.);
    let start = core.document().projection().tables()[0].rows[0].cells[1]
        .range
        .start;
    core.handle_with_layout(
        view,
        CoreEvent::PlaceCursor {
            document_revision: core.document().revision(),
            text_offset: start,
            affinity: BoundaryAffinity::Downstream,
            extend_selection: false,
        },
    )
    .unwrap();
    for key in "ione  ".chars() {
        input(&mut core, view, InputEvent::key(key));
    }
    assert_eq!(core.document().owned_text(), "left\none  \nsafe");
    check_source(&core, "\n\none&#32;&#32;\n\n");
    input(&mut core, view, InputEvent::Key(Key::Backspace));
    check_source(&core, "\n\none&#32;\n\n");
    input(&mut core, view, InputEvent::Key(Key::Backspace));
    check_source(&core, "\n\none\n\n");
}

#[test]
fn edges_of_each_html_cell_line_accept_spaces_including_before_and_after_breaks() {
    for body in [
        "one",
        "one two",
        "<em>one</em>",
        "one<br>two",
        "<p>one</p><p>two</p>",
        "one<br>",
        "",
        "\n\none\n\n",
        "\n\none two\n\n",
        "\n\n**one**\n\n",
        "\n\none<br>two\n\n",
        "\n\none\n\ntwo\n\n",
        "\n\n[one](url)\n\n",
        "<p></p>",
        "one  two",
        "one&#32;",
        "<pre>one</pre>",
        "\n\n- one\n- two\n\n",
    ] {
        let source = table(body);
        let original = document(&source);
        let range = original.projection().tables()[0].rows[0].cells[1]
            .range
            .clone();
        for at in range.start..=range.end {
            for spaces in [" ", "  "] {
                let mut doc = document(&source);
                let mut expected = original.owned_text();
                expected.insert_str(at, spaces);
                doc.insert(at, spaces)
                    .unwrap_or_else(|e| panic!("{body:?} at {at}: {e:?}"));
                assert_eq!(doc.owned_text(), expected);
                let result = doc.source_bytes();
                assert_eq!(
                    document(std::str::from_utf8(&result).unwrap()).owned_text(),
                    expected
                );
                assert!(doc.undo());
                assert_eq!(doc.source_bytes(), source.as_bytes());
                assert!(doc.redo());
                assert_eq!(doc.source_bytes(), result);
            }
        }
    }
}

#[test]
fn deleting_words_or_adding_breaks_keeps_adjacent_visible_spaces() {
    for (body, range, insert, expected) in [
        ("one two", 0..3, "", "&#32;two"),
        ("one two", 4..7, "", "one&#32;"),
        ("one two", 3..3, "\n", "one<br>&#32;two"),
        ("one two", 4..4, "\n", "one&#32;<br>two"),
        ("one  two", 4..7, "", "one&#32;"),
        ("one two<br>after", 4..7, "", "one&#32;<br>after"),
        ("<em>one</em> two", 3..3, "\n", "<em>one</em><br>&#32;two"),
        ("\n\none two\n\n", 4..7, "", "\n\none&#32;\n\n"),
        ("<pre>one</pre>", 0..0, "\n", "<pre>\n&#10;one</pre>"),
        ("<pre>\none</pre>", 0..0, "\n", "<pre>\n&#10;one</pre>"),
    ] {
        let source = table(body);
        let mut doc = document(&source);
        let start = doc.projection().tables()[0].rows[0].cells[1].range.start;
        let mut text = doc.owned_text();
        let edit = start + range.start..start + range.end;
        text.replace_range(edit.clone(), insert);
        doc.replace(edit, insert)
            .unwrap_or_else(|e| panic!("{body:?} {range:?}: {e:?}"));
        assert_eq!(
            std::str::from_utf8(&doc.source_bytes()).unwrap(),
            table(expected),
            "{body:?} {range:?}"
        );
        assert_eq!(document(&table(expected)).owned_text(), text);
        assert!(doc.undo());
        assert_eq!(doc.source_bytes(), source.as_bytes());
    }
}

#[test]
fn editing_across_inline_styles_preserves_tags_and_unselected_text() {
    for (before, after) in [
        ("<b>ab</b><i>cd</i>", "<b>aX</b><i>d</i>"),
        (
            "<b>ab</b><a href='url'>&amp;d</a>",
            "<b>aX</b><a href='url'>d</a>",
        ),
    ] {
        let mut doc = document(&table(before));
        let at = doc.projection().tables()[0].rows[0].cells[1].range.start + 1;
        doc.replace(at..at + 2, "X").unwrap();
        assert_eq!(doc.source_bytes(), table(after).as_bytes());
        assert_eq!(doc.owned_text(), "left\naXd\nsafe");
        assert!(doc.undo());
        assert_eq!(doc.source_bytes(), table(before).as_bytes());
    }
}

#[test]
fn replacing_text_across_cell_paragraphs_preserves_unselected_content_and_markup() {
    for (before, range, insert, after) in [
        ("<p>one</p><p>two</p>", 1..5, "X", "<p>oXwo</p>"),
        ("<p>one</p><p></p><p>two</p>", 3..5, "X", "<p>oneXtwo</p>"),
        ("\n\none\n\ntwo\n\n", 1..5, "X", "\n\noXwo\n\n"),
        (
            "<p><b>one</b></p><p><i>two</i></p>",
            1..5,
            "<&",
            "<p><b>o&lt;&amp;</b><i>wo</i></p>",
        ),
        (
            "<p>one</p><p>two</p><p>three</p><p>four</p>",
            1..10,
            "",
            "<p>oree</p><p>four</p>",
        ),
        (
            "\n\none\n\ntwo\n\nthree\n\nfour\n\n",
            1..10,
            "",
            "\n\noree\n\nfour\n\n",
        ),
        (
            "<ul><li>one</li><li>two</li></ul>",
            1..5,
            "X",
            "<ul><li>oXwo</li></ul>",
        ),
        (
            "<p>one</p><p id='a'>two</p><p id='b'><b>three</b></p>",
            1..10,
            "X",
            "<p>oX<span id='a'></span><span id='b'><b>ree</b></span></p>",
        ),
    ] {
        let source = table(before);
        let mut doc = document(&source);
        let start = doc.projection().tables()[0].rows[0].cells[1].range.start;
        let mut expected = doc.owned_text();
        let edit = start + range.start..start + range.end;
        expected.replace_range(edit.clone(), insert);
        doc.replace(edit, insert)
            .unwrap_or_else(|e| panic!("{before:?}: {e:?}"));
        assert_eq!(doc.owned_text(), expected);
        assert_eq!(doc.source_bytes(), table(after).as_bytes(), "{before:?}");
        assert_eq!(document(&table(after)).owned_text(), expected);
        assert!(doc.undo());
        assert_eq!(doc.source_bytes(), source.as_bytes());
        assert!(doc.redo());
        assert_eq!(doc.source_bytes(), table(after).as_bytes());
    }
}

#[test]
fn joining_styled_paragraphs_preserves_utf16_offsets_and_surrounding_line_endings() {
    let encode = |body: &str| {
        let source = format!("\u{feff}before\r\n\r\n{}\n\nafter", table(body));
        source
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    let original = encode("<p><b>一</b></p>\r\n  <p id='目'><i>二</i></p>");
    let mut doc =
        Document::from_bytes(original.clone(), Encoding::Utf16Le, Format::Markdown).unwrap();
    let at = doc.owned_text().find("\n二").unwrap();
    doc.replace(at..at + 1, " ").unwrap();
    let expected = encode("<p><b>一</b> <span id='目'><i>二</i></span></p>");
    assert_eq!(doc.source_bytes(), expected);
    let reopened =
        Document::from_bytes(expected.clone(), Encoding::Utf16Le, Format::Markdown).unwrap();
    assert_eq!(reopened.owned_text(), doc.owned_text());
    assert!(doc.undo());
    assert_eq!(doc.source_bytes(), original);
    assert!(doc.redo());
    assert_eq!(doc.source_bytes(), expected);
}

#[test]
fn paragraph_edits_cannot_consume_protected_markup_or_cross_list_owners() {
    for before in [
        "<p>one</p><p data-keep='yes'>two</p>",
        "<p>one</p><p id='a' class='b'>two</p>",
        "<p>one</p><span data-keep='yes'></span><p>two</p>",
        "<ul><li>one</li></ul><ul><li>two</li></ul>",
        "<p>one</p><p>two</p><p data-keep='yes'>three</p>",
    ] {
        let source = table(before);
        let mut doc = document(&source);
        let revision = doc.revision();
        let cell = doc.projection().tables()[0].rows[0].cells[1].range.clone();
        assert!(
            doc.replace(cell.start + 1..cell.end - 1, "X").is_err(),
            "{before:?}"
        );
        assert_eq!(doc.source_bytes(), source.as_bytes());
        assert_eq!(doc.revision(), revision);
        assert!(!doc.undo());
    }
}

#[test]
fn trailing_spaces_preserve_the_encoding_and_mixed_line_endings() {
    for encoding in [Encoding::Utf16Le, Encoding::Latin1] {
        let encode = |body: &str| -> Vec<u8> {
            let source = table(&format!("\r\n\r\n{body}\n\n"));
            if encoding == Encoding::Utf16Le {
                std::iter::once(0xfeff)
                    .chain(source.encode_utf16())
                    .flat_map(u16::to_le_bytes)
                    .collect()
            } else {
                source.chars().map(|c| c as u8).collect()
            }
        };
        let original = encode("café");
        let mut doc = Document::from_bytes(original.clone(), encoding, Format::Markdown).unwrap();
        let at = doc.projection().tables()[0].rows[0].cells[1].range.end;
        doc.insert(at, " ").unwrap();
        assert_eq!(doc.source_bytes(), encode("café&#32;"));
        assert_eq!(doc.owned_text(), "left\ncafé \nsafe");
        let saved = doc.source_bytes();
        assert_eq!(
            Document::from_bytes(saved.clone(), encoding, Format::Markdown)
                .unwrap()
                .owned_text(),
            doc.owned_text()
        );
        assert!(doc.undo());
        assert_eq!(doc.source_bytes(), original);
        assert!(doc.redo());
        assert_eq!(doc.source_bytes(), saved);
    }
}

#[test]
fn continuing_after_spaces_keeps_each_space_and_preserves_authored_entities() {
    for body in ["one", "\n\none\n\n", "one&#x20;", "\n\none&#x20;\n\n"] {
        let mut doc = document(&table(body));
        let at = doc.projection().tables()[0].rows[0].cells[1].range.end;
        doc.insert(at, "  ").unwrap();
        doc.insert(at + 2, "two").unwrap();
        let expected = if body.contains("&#x20;") {
            "one   two"
        } else {
            "one  two"
        };
        assert_eq!(doc.owned_text(), format!("left\n{expected}\nsafe"));
        let saved = doc.source_bytes();
        let source = std::str::from_utf8(&saved).unwrap();
        assert_eq!(source.contains("&#x20;"), body.contains("&#x20;"));
        assert_eq!(document(source).owned_text(), doc.owned_text());
    }
}

#[test]
fn raw_cell_prose_keeps_ordinary_spaces_and_backslashes_literal() {
    let text = r" de  f\g & <tag> z ";
    for bulk in [true, false] {
        let mut doc = document(&table("abc"));
        let mut at = doc.projection().tables()[0].rows[0].cells[1].range.end;
        if bulk {
            doc.insert(at, text).unwrap();
        } else {
            for ch in text.chars() {
                doc.insert(at, &ch.to_string()).unwrap();
                at += ch.len_utf8();
            }
        }
        let saved = table(r"abc de&#32;&#32;f\g &amp; &lt;tag&gt; z&#32;");
        assert_eq!(doc.source_bytes(), saved.as_bytes());
        assert_eq!(document(&saved).owned_text(), format!("left\nabc{text}\nsafe"));
    }
}

#[test]
fn optional_cell_and_row_closes_stay_omitted_when_editing_their_authored_contents() {
    let source = "<table><tr><td>one<td>two<tr><td>three<td>four</table>";
    for word in ["one", "two", "three", "four"] {
        let mut doc = document(source);
        let at = doc.owned_text().find(word).unwrap() + word.len();
        doc.insert(at, "!").unwrap();
        let saved = source.replace(word, &format!("{word}!"));
        assert_eq!(doc.source_bytes(), saved.as_bytes());
        assert_eq!(document(&saved).owned_text(), doc.owned_text());
        assert!(doc.undo());
        assert_eq!(doc.source_bytes(), source.as_bytes());
    }
}

#[test]
fn damaged_grids_show_each_origin_once_without_exposing_ambiguous_cell_edits() {
    for (source, expected) in [
        ("<table><tr><td>a</td><td>b</td></tr>\n\nnext", "a\nb\nnext"),
        ("<table><tr><td>a<td>b", "a\nb"),
        ("<table><tr><td>a</td><td rowspan=2>b</td></tr><tr><td colspan=2>c</td></tr></table>", "a\nb\nc"),
    ] {
        let mut doc = document(source);
        assert_eq!(doc.owned_text(), expected, "{source}");
        let grid = &doc.projection().tables()[0];
        assert!(!grid.html.as_ref().unwrap().editable);
        assert!(doc.insert(0, "x").is_err());
        assert_eq!(doc.source_bytes(), source.as_bytes());
    }
}
