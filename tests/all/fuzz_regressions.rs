use viem_core::document::{Document, Encoding, Format};

#[test]
fn literal_formats_preserve_nul_bytes() {
    for format in [Format::PlainText, Format::Code] {
        let mut document = Document::from_bytes(b"a".to_vec(), Encoding::Utf8, format).unwrap();
        document.insert(1, "\0").unwrap();
        assert_eq!(document.source_bytes(), b"a\0");
        assert_eq!(document.owned_text(), "a\0");
    }
}

#[test]
fn replace_backspace_after_a_joining_combining_mark_stays_on_grapheme_boundaries() {
    use viem_core::command::{InputEvent, Key};
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    // Enter's autoindent space precedes the typed mark, which joins it.
    let mut core = Core::new(Document::from_bytes(b"  a".to_vec(), Encoding::Utf8, Format::PlainText).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 200.0);
    for input in [InputEvent::key('$'), InputEvent::key('R'), InputEvent::Key(Key::Enter), InputEvent::text("\u{301}"),
        InputEvent::Key(Key::Backspace), InputEvent::Key(Key::Backspace)]
    {
        core.handle_with_layout(view, CoreEvent::Input(input.clone())).unwrap_or_else(|error| panic!("{input:?}: {error:?}"));
        let cursor = core.command_state(view).unwrap().cursor();
        core.document().text_point(cursor).unwrap_or_else(|error| panic!("{input:?}: cursor {cursor}: {error:?}"));
    }
}

#[test]
fn resizing_after_splitting_a_giant_line_joins_regions_of_one_configuration() {
    use viem_core::command::{InputEvent, Key};
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    let source = "long wrapped words 👩‍💻 ".repeat(3500);
    let mut core = Core::new(Document::from_bytes(source.into_bytes(), Encoding::Utf8, Format::Code).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 112.0, 112.0);
    for input in [InputEvent::key('A'), InputEvent::Key(Key::Enter)] {
        core.handle_with_layout(view, CoreEvent::Input(input)).unwrap();
    }
    core.handle_with_layout(view, CoreEvent::Resize { width: 1600.0, height: 700.0 }).unwrap();
}

#[test]
fn repeating_an_append_of_a_joining_mark_stays_on_grapheme_boundaries() {
    use viem_core::command::{InputEvent, Key};
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    for split in [false, true] {
        let mut core = Core::new(Document::from_bytes(Vec::new(), Encoding::Utf8, Format::Code).unwrap());
        let first = core.add_view(MockTextMeasurementProvider::new(), 240.0, 200.0);
        let second = if split { core.add_view(MockTextMeasurementProvider::new(), 240.0, 200.0) } else { first };
        for input in [InputEvent::key('a'), InputEvent::text("\u{301}"), InputEvent::Key(Key::Escape)] {
            core.handle_with_layout(first, CoreEvent::Input(input)).unwrap();
        }
        core.handle_with_layout(second, CoreEvent::Input(InputEvent::key('.')))
            .unwrap_or_else(|error| panic!("split={split}: {error:?}"));
        assert_eq!(core.document().source_bytes(), "\u{301}\u{301}".as_bytes());
        // As when typed: the change starts with the grapheme it joined.
        for key in ['`', '['] { core.handle_with_layout(second, CoreEvent::Input(InputEvent::key(key))).unwrap(); }
        assert_eq!(core.command_state(second).unwrap().cursor(), 0, "split={split}");
    }
}

#[test]
fn joining_after_the_final_line_ending_changes_nothing() {
    use viem_core::command::{InputEvent, Key};
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent, DocumentMode};
    // Preview's terminal empty paragraph maps to the boundary after Code's
    // final line ending.
    let mut core = Core::new(Document::from_bytes(Vec::new(), Encoding::Utf8, Format::Markdown).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 200.0);
    for input in [InputEvent::key('a'), InputEvent::Key(Key::Enter), InputEvent::Key(Key::Escape)] {
        core.handle_with_layout(view, CoreEvent::Input(input)).unwrap();
    }
    let (document, revision) = (core.document().id(), core.view_document(view).revision());
    core.handle_with_layout(view, CoreEvent::SetDocumentMode { document, revision, mode: DocumentMode::Code("markdown".into()) }).unwrap();
    let source = core.document().source_bytes();
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('J'))).unwrap();
    assert_eq!(core.document().source_bytes(), source);
}

#[test]
fn typing_beside_an_empty_list_item_keeps_physical_source_lines_exact() {
    use viem_core::command::{CommandStatus, InputEvent, Key};
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    // The empty item's marker row has no provenance but lies in the
    // line-local region that the typed paragraph reprojects.
    let mut core = Core::new(Document::from_bytes(b"\n\n\n\n\n1. \nx".to_vec(), Encoding::Utf8, Format::Markdown).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 200.0);
    for input in [InputEvent::key('j'), InputEvent::key('i'), InputEvent::text("a"), InputEvent::Key(Key::Escape)] {
        core.handle_with_layout(view, CoreEvent::Input(input)).unwrap();
    }
    let document = core.document();
    assert_eq!(document.source_bytes(), b"\n\na\n\n\n1. \nx");
    let reopened = Document::from_bytes(document.source_bytes(), Encoding::Utf8, Format::Markdown).unwrap();
    let lines = |document: &Document| (0..=document.physical_source_line_number_count())
        .map(|line| document.physical_line_ranges(line).ok())
        .collect::<Vec<_>>();
    assert_eq!(lines(document), lines(&reopened));
    for key in ":sort".chars() {
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::key(key))).unwrap();
    }
    let outcome = core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Enter))).unwrap();
    assert_eq!(outcome.command.map(|command| command.status), Some(CommandStatus::Complete));
}

#[test]
fn typing_before_a_paragraph_that_begins_with_a_combining_mark_inserts_the_text_whole() {
    use viem_core::command::{InputEvent, Key};
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    // The typed text's last character combines with the accent after it.
    for (inputs, source, text) in [
        (vec![InputEvent::text(" ")], "x\n\n&#32;\u{301}", "x\n \u{301}"),
        (vec![InputEvent::text(" p")], "x\n\n&#32;p\u{301}", "x\n p\u{301}"),
        (vec![InputEvent::Key(Key::Ctrl('v')), InputEvent::text(" ")], "x\n\n&#x000020;\u{301}", "x\n \u{301}"),
    ] {
        let mut core = Core::new(Document::from_bytes("x\n\n\u{301}".as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap());
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 200.0);
        for input in [InputEvent::key('G'), InputEvent::key('i')].into_iter().chain(inputs) {
            core.handle_with_layout(view, CoreEvent::Input(input)).unwrap_or_else(|error| panic!("{text:?}: {error:?}"));
        }
        assert_eq!(String::from_utf8(core.document().source_bytes()).unwrap(), source);
        assert_eq!(core.document().owned_text(), text);
    }
}

#[test]
fn joining_onto_a_line_that_begins_with_a_combining_mark_marks_whole_graphemes() {
    use viem_core::command::InputEvent;
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    for (format, source, keys, joined, mark) in [
        (Format::PlainText, "r\n\u{301}x", "gJ", "r\u{301}x", 0),
        (Format::PlainText, "r  \n\u{301}x", "J", "r  \u{301}x", 2),
        (Format::Markdown, "r\n<br>\u{301}x", "J", "r\n\u{301}x", 1),
    ] {
        let mut core = Core::new(Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap());
        let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 200.0);
        for key in keys.chars().chain("`[".chars()) {
            core.handle_with_layout(view, CoreEvent::Input(InputEvent::key(key)))
                .unwrap_or_else(|error| panic!("{source:?} {keys}: {error:?}"));
        }
        assert_eq!(String::from_utf8(core.document().source_bytes()).unwrap(), joined);
        assert_eq!(core.command_state(view).unwrap().cursor(), mark, "{source:?} {keys}");
    }
}

fn plain_core(source: &str) -> (viem_core::Core<viem_core::layout::MockTextMeasurementProvider>, viem_core::ViewId) {
    let mut core = viem_core::Core::new(Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::PlainText).unwrap());
    let view = core.add_view(viem_core::layout::MockTextMeasurementProvider::new(), 240.0, 200.0);
    (core, view)
}

fn send(core: &mut viem_core::Core<viem_core::layout::MockTextMeasurementProvider>, view: viem_core::ViewId, inputs: impl IntoIterator<Item = viem_core::command::InputEvent>) {
    for input in inputs {
        core.handle_with_layout(view, viem_core::CoreEvent::Input(input.clone()))
            .unwrap_or_else(|error| panic!("{input:?}: {error:?}"));
    }
}

#[test]
fn replace_backspace_on_a_retained_empty_line_restores_it() {
    use viem_core::command::{InputEvent, Key};
    // `:sort` leaves the caret on a retained empty physical line.
    let (mut core, view) = plain_core("b\n\na");
    send(&mut core, view, ":sort".chars().map(InputEvent::key).chain([InputEvent::Key(Key::Enter)]));
    assert_eq!(core.document().source_bytes(), b"\na\nb");
    send(&mut core, view, [InputEvent::key('R'), InputEvent::text("z"), InputEvent::Key(Key::Backspace), InputEvent::Key(Key::Escape)]);
    assert_eq!(core.document().source_bytes(), b"\na\nb");
}

#[test]
fn repeating_a_replace_session_onto_a_retained_empty_line_matches_typing_it() {
    use viem_core::command::{InputEvent, Key};
    let (mut core, view) = plain_core("");
    send(&mut core, view, [InputEvent::key('R'), InputEvent::text("a"), InputEvent::Key(Key::Enter), InputEvent::Key(Key::Escape)]);
    send(&mut core, view, ":sort".chars().map(InputEvent::key).chain([InputEvent::Key(Key::Enter)]));
    assert_eq!(core.document().source_bytes(), b"\na\n");
    send(&mut core, view, [InputEvent::key('.')]);
    assert_eq!(core.document().source_bytes(), b"a\n\na\n");
}

#[test]
fn turning_wrap_off_at_the_end_of_a_giant_line_keeps_that_line_in_view() {
    // After the edit the giant line's height is an estimate, so scrolling
    // past it shows the document end. The viewport anchor is then the first
    // visible wrapped row, near the end of the line. Unwrapped, that offset
    // has no geometry in the columns near the left edge, yet its row still
    // places the viewport.
    use viem_core::command::InputEvent;
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::{Core, CoreEvent};
    let source = "long wrapped words 👩‍💻 ".repeat(3500);
    let mut core = Core::new(Document::from_bytes(source.into_bytes(), Encoding::Utf8, Format::PlainText).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 80., 64.);
    for event in [
        CoreEvent::Input(InputEvent::key('O')),
        CoreEvent::SetViewportOrigin { left: 0., top: Some(400.) },
        CoreEvent::SetWrap(false),
    ] {
        core.handle_with_layout(view, event).unwrap();
    }
    let layout = core.layout(view).unwrap();
    let (top, bottom) = (layout.viewport_top(), layout.viewport_top() + layout.height());
    assert!(layout.snapshot().unwrap().rows.iter()
        .any(|row| row.text_range.len() > 100_000 && row.y < bottom && top < row.y + row.height()));
}

#[test]
fn yanking_a_line_opened_after_a_giant_line_reveals_it() {
    // The edits leave the giant line's height an estimate, which places the
    // caret's line within that line's first rows. Layout must still reach
    // the caret's line rather than stop where the giant line fills the view.
    use viem_core::command::{InputEvent, Key};
    use viem_core::layout::{BoundaryAffinity, MockTextMeasurementProvider};
    use viem_core::{Core, CoreEvent};
    let source = "long wrapped words 👩‍💻 ".repeat(3500);
    let mut core = Core::new(Document::from_bytes(source.into_bytes(), Encoding::Utf8, Format::PlainText).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 240., 400.);
    core.handle_with_layout(view, CoreEvent::Resize { width: 80., height: 32. }).unwrap();
    send(&mut core, view, [InputEvent::key('i'), InputEvent::text("é"), InputEvent::text("العربية"),
        InputEvent::Key(Key::Enter), InputEvent::Key(Key::Backspace), InputEvent::text("العربية"),
        InputEvent::text("🇨🇦"), InputEvent::Key(Key::Backspace)]);
    let revision = core.document().revision();
    core.handle_with_layout(view, CoreEvent::PlaceCursor { document_revision: revision, text_offset: 68167,
        affinity: BoundaryAffinity::Downstream, extend_selection: false }).unwrap();
    send(&mut core, view, [InputEvent::Key(Key::Escape), InputEvent::key('o'), InputEvent::text(" prose "),
        InputEvent::text("中"), InputEvent::text("-"), InputEvent::Key(Key::Backspace), InputEvent::Key(Key::Escape),
        InputEvent::key('y'), InputEvent::key('y')]);
    let cursor = core.command_state(view).unwrap().cursor();
    let layout = core.layout(view).unwrap();
    let (top, bottom) = (layout.viewport_top(), layout.viewport_top() + layout.height());
    assert!(layout.snapshot().unwrap().rows.iter().any(|row| row.text_range.start <= cursor
        && cursor <= row.text_range.end && top < row.y + row.height() && row.y < bottom));
}
