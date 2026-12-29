use viem_core::command::{CommandStatus, InputEvent, Key, LineMode};
use viem_core::document::{Document, Encoding, FileFormat, Format};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, ViewId};

fn editor(source: &str, format: Format, width: f32) -> (Core<MockTextMeasurementProvider>, ViewId) {
    let document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
    let mut core = Core::new(document);
    let view = core.add_view(MockTextMeasurementProvider::new(), width, 240.);
    (core, view)
}
fn keys(core: &mut Core<MockTextMeasurementProvider>, view: ViewId, text: &str) {
    for key in text.chars() {
        let output = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Char(key))))
            .unwrap();
        assert!(matches!(
            output.command.unwrap().status,
            CommandStatus::Pending | CommandStatus::Complete
        ));
    }
}
fn ex(core: &mut Core<MockTextMeasurementProvider>, view: ViewId, text: &str) -> CommandStatus {
    keys(core, view, text);
    core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Enter)))
        .unwrap()
        .command
        .unwrap()
        .status
}

#[test]
fn numeric_substitute_selects_visible_contributors_from_physical_lines() {
    let original = "**aa** aa\nbb aa\n\ncc aa";
    for format in [Format::Markdown] {
        for mode in [LineMode::Visual, LineMode::PhysicalSource] {
            let (mut core, view) = editor(original, format, 55.);
            core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
            assert_eq!(ex(&mut core, view, ":1,2s/aa/X/"), CommandStatus::Complete);
            assert_eq!(
                core.document().source_bytes(),
                b"**X** aa\nbb X\n\ncc aa",
                "{format:?} {mode:?}"
            );
            keys(&mut core, view, "u");
            assert_eq!(core.document().source_bytes(), original.as_bytes());
            assert_eq!(ex(&mut core, view, ":2s/aa/Y/g"), CommandStatus::Complete);
            assert_eq!(core.document().source_bytes(), b"**aa** aa\nbb Y\n\ncc aa");
        }
    }
}

#[test]
fn numeric_substitution_does_not_match_hidden_markup_or_cross_its_source_range() {
    let original = "aa\nbb\n\ncc";
    let (mut core, view) = editor(original, Format::Markdown, 400.);
    assert!(matches!(
        ex(&mut core, view, ":1s/aa bb/X/"),
        CommandStatus::ExError(_)
    ));
    assert_eq!(core.document().source_bytes(), original.as_bytes());
    assert_eq!(
        ex(&mut core, view, ":1,2s/aa bb/X/"),
        CommandStatus::Complete
    );
    assert_eq!(core.document().owned_text(), "X\ncc");
    keys(&mut core, view, "u");
    assert_eq!(core.document().source_bytes(), original.as_bytes());

    let (mut core, view) = editor("**aa**\nnext", Format::Markdown, 400.);
    assert!(matches!(
        ex(&mut core, view, ":1s/\\*\\*/X/"),
        CommandStatus::ExError(_)
    ));
    assert_eq!(core.document().source_bytes(), b"**aa**\nnext");
}

#[test]
fn quoted_cr_substitution_removes_literal_crs_from_markdown_source() {
    let source = "# Title\r\n\r\nbody\r\n\r\n```powershell\r\ncode\r\n```\r\n\nlast\n";
    let (mut core, view) = editor(source, Format::Markdown, 400.);
    keys(&mut core, view, ":%s/");
    for key in [Key::Ctrl('q'), Key::Ctrl('m')] {
        let output = core.handle(view, CoreEvent::Input(InputEvent::Key(key))).unwrap();
        assert_eq!(output.command.unwrap().status, CommandStatus::Pending);
    }
    assert_eq!(ex(&mut core, view, "//"), CommandStatus::Complete);
    let expected = source.replace('\r', "");
    assert_eq!(core.document().source_bytes(), expected.as_bytes());
    assert_eq!(core.document().owned_text(), editor(&expected, Format::Markdown, 400.).0.document().owned_text());
    keys(&mut core, view, "u");
    assert_eq!(core.document().source_bytes(), source.as_bytes());
}

#[test]
fn cr_cleanup_keeps_dos_terminators_and_honors_occurrence_and_range() {
    let source = b"a\r\rb\r\nc\rd\r\n";
    let document = Document::from_bytes_with_file_format(
        source.to_vec(), Encoding::Utf8, Format::Markdown, FileFormat::Dos,
    ).unwrap();
    let mut core = Core::new(document);
    let view = core.add_view(MockTextMeasurementProvider::new(), 400., 240.);
    assert_eq!(ex(&mut core, view, r":1s/\r//2"), CommandStatus::Complete);
    assert_eq!(core.document().source_bytes(), b"a\rb\r\nc\rd\r\n");
    assert_eq!(ex(&mut core, view, r":%s/\r//g"), CommandStatus::Complete);
    assert_eq!(core.document().source_bytes(), b"ab\r\ncd\r\n");
}

#[test]
fn relative_substitute_replaces_only_the_current_wrapped_row() {
    let original = "aa aa aa aa aa aa aa aa";
    let (mut core, view) = editor(original, Format::PlainText, 55.);
    let row = core.layout(view).unwrap().snapshot().unwrap().rows[1]
        .text_range
        .clone();
    assert!(row.end < original.len());
    keys(&mut core, view, "j0");
    let expected = format!(
        "{}{}{}",
        &original[..row.start],
        original[row.clone()].replace("aa", "XX"),
        &original[row.end..]
    );
    assert_eq!(ex(&mut core, view, ":.s/aa/XX/g"), CommandStatus::Complete);
    assert_eq!(core.document().owned_text(), expected);
    keys(&mut core, view, "u");
    assert_eq!(core.document().source_bytes(), original.as_bytes());
}

#[test]
fn current_visual_line_count_and_last_address_use_displayed_rows() {
    let original = "aa aa aa aa aa aa aa aa\nlast aa aa aa";
    let (mut core, view) = editor(original, Format::PlainText, 55.);
    let snapshot = core.layout(view).unwrap().snapshot().unwrap();
    let end = snapshot.rows[1].text_range.end;
    let expected = format!(
        "{}{}",
        original[..end].replace("aa", "XX"),
        &original[end..]
    );
    assert_eq!(
        ex(&mut core, view, ":.s/aa/XX/g 2"),
        CommandStatus::Complete
    );
    assert_eq!(core.document().owned_text(), expected);
    keys(&mut core, view, "u");
    let last = core
        .layout(view)
        .unwrap()
        .snapshot()
        .unwrap()
        .rows
        .last()
        .unwrap()
        .text_range
        .clone();
    let expected = format!(
        "{}{}{}",
        &original[..last.start],
        original[last.clone()].replace("aa", "XX"),
        &original[last.end..]
    );
    assert_eq!(ex(&mut core, view, ":$s/aa/XX/g"), CommandStatus::Complete);
    assert_eq!(core.document().owned_text(), expected);
}
