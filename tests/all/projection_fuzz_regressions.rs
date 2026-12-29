use viem_core::command::InputEvent;
use viem_core::document::{Document, DocumentError, Encoding, FileFormat, Format};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent};

#[test]
fn authored_marker_on_markdown_source_continuation_stays_literal() {
    for (encoding, endings, delimiter) in [
        (Encoding::Utf8, FileFormat::Unix, "\n"),
        (Encoding::Utf16Le, FileFormat::Mac, "\r"),
        (Encoding::Utf16Be, FileFormat::Dos, "\r\n"),
    ] {
        for replacement in ["- ", "+ ", "1. ", "2) "] {
            let source = format!("1. first{delimiter}   continuation{delimiter}2. second");
            let bytes = encode(&source, encoding);
            let mut document = Document::from_bytes_with_file_format(
                bytes.clone(),
                encoding,
                Format::Markdown,
                endings,
            )
            .unwrap();
            document.replace(6..8, replacement).unwrap();
            let fresh = Document::from_bytes_with_file_format(
                document.source_bytes(),
                encoding,
                Format::Markdown,
                endings,
            )
            .unwrap();
            assert_eq!(
                document.owned_text(),
                format!("first {replacement}ntinuation\nsecond")
            );
            assert_eq!(document.owned_text(), fresh.owned_text());
            assert_eq!(
                document.projection().provenance(),
                fresh.projection().provenance()
            );
            assert_eq!(document.projection().blocks().len(), 2);
            assert!(document.undo());
            assert_eq!(document.source_bytes(), bytes);
        }
    }
}

#[test]
fn counted_open_lines_in_markdown_lists_keep_structural_ownership_and_repeat() {
    use viem_core::command::{CommandInterpreter, InputEvent, Key};
    for source in [
        "- first\n  continuation\n- second",
        "3. first\n   continuation\n1. second",
        "- \n- second",
    ] {
        for above in [false, true] {
            let mut document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                    .unwrap();
            let original = document.source_bytes();
            let first = document.owned_text().split('\n').next().unwrap().to_owned();
            let mut commands = CommandInterpreter::new();
            for key in [Key::Char('2'), Key::Char(if above { 'O' } else { 'o' })] {
                commands
                    .handle(&mut document, InputEvent::Key(key))
                    .unwrap_or_else(|error| panic!("{source:?} above={above}: {error:?}"));
            }
            commands
                .handle(&mut document, InputEvent::text("Next"))
                .unwrap();
            commands
                .handle(&mut document, InputEvent::Key(Key::Escape))
                .unwrap();
            let expected = if above {
                format!("Next\nNext\n{first}\nsecond")
            } else {
                format!("{first}\nNext\nNext\nsecond")
            };
            assert_eq!(document.owned_text(), expected, "{source:?} above={above}");
            assert!(document.projection().blocks().iter().all(|block| matches!(
                block.kind,
                viem_core::document::BlockKind::ListItem { .. }
            )));
            let once = document.source_bytes();
            commands
                .handle(&mut document, InputEvent::Key(Key::Char('.')))
                .unwrap();
            assert_eq!(document.owned_text().matches("Next").count(), 4);
            commands
                .handle(&mut document, InputEvent::Key(Key::Char('u')))
                .unwrap();
            assert_eq!(document.source_bytes(), once);
            commands
                .handle(&mut document, InputEvent::Key(Key::Char('u')))
                .unwrap();
            assert_eq!(document.source_bytes(), original);
        }
    }
}

#[test]
fn contextual_markdown_sort_owners_return_precise_atomic_policy() {
    use viem_core::document::{DocumentError, ModelRequest, ModelTransactionError};
    for source in [
        "\tcode\n\nprose",
        "```\ncode\n```\n\nprose",
        "- b\n- a\n\nprose",
        "body\\\nnext\n\nprose",
    ] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let before = document.source_bytes();
        let count = document.projection().hard_line_count();
        let revision = document.revision();
        let error = document
            .prepare_model_request(ModelRequest::ReorderHardLines {
                document: document.id(),
                revision,
                source_lines: 0..count,
                order: (0..count).rev().collect(),
            })
            .unwrap_err();
        assert!(
            matches!(
                error,
                ModelTransactionError::Document(DocumentError::UnsupportedFormatting)
            ),
            "{source:?}: {error:?}; blocks={:?}; text={:?}",
            document.projection().blocks(),
            document.owned_text()
        );
        assert_eq!(document.source_bytes(), before);
        assert_eq!(document.revision(), revision);
    }
}

#[test]
fn backspace_new_empty_markdown_item_becomes_an_ordinary_empty_paragraph() {
    use viem_core::command::{CommandInterpreter, InputEvent, Key};
    for source in [
        "- first\n- second",
        "5. first\n6. second",
        "- first\n- **second**",
    ] {
        let mut document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let original = document.source_bytes();
        let before = document.owned_text();
        let mut commands = CommandInterpreter::new();
        for key in [Key::Char('A'), Key::Enter, Key::Backspace, Key::Escape] {
            commands
                .handle(&mut document, InputEvent::Key(key))
                .unwrap();
        }
        assert_eq!(document.owned_text(), before.replacen('\n', "\n\n", 1));
        let blocks = document.projection().blocks();
        assert_eq!(blocks[1].style.0, "Paragraph");
        assert!(blocks[1].range.is_empty());
        let after = document.source_bytes();
        let reopened = Document::from_bytes(after.clone(), Encoding::Utf8, Format::Markdown).unwrap();
        assert_eq!(reopened.owned_text(), document.owned_text());
        assert_eq!(reopened.projection().blocks()[1].style.0, "Paragraph");
        assert!(document.undo());
        assert_eq!(document.source_bytes(), original);
        assert!(document.redo());
        assert_eq!(document.source_bytes(), after);
    }
}

fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Latin1 => text
            .chars()
            .map(|ch| u8::try_from(ch as u32).unwrap())
            .collect(),
        Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
    }
}


fn reopened_text(document: &Document) -> String {
    Document::from_bytes(document.source_bytes(), document.encoding(), Format::Markdown).unwrap().owned_text()
}

#[test]
fn nul_is_rejected_in_passive_html_and_kept_in_markdown_prose() {
    for source in ["<pre>\npre block\n</pre>\n", "<div>\nblock\n</div>\n"] {
        let mut document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let at = document.owned_text().find("block").unwrap();
        assert!(matches!(
            document.insert(at, "\0"),
            Err(DocumentError::UnrepresentableFormattedCharacter { format: Format::Markdown, character: '\0' })
        ));
        assert_eq!(document.source_bytes(), source.as_bytes());
    }
    let mut document = Document::from_bytes(b"para block\n".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    document.insert(5, "\0").unwrap();
    assert_eq!(document.owned_text(), "para \0block");
    assert_eq!(reopened_text(&document), document.owned_text());
}

#[test]
fn edits_beside_tag_openers_in_passive_pre_blocks_reparse_their_tags() {
    // `<*pr` is text, where HTML shows NUL as U+FFFD; `<pr` is retained tag
    // spelling. The edit cannot keep the visible NULs, so it is refused.
    let source = "<pre>\npre block\n<pr\t\0\0,after";
    let mut document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let at = document.owned_text().find("<pr").unwrap() + 1;
    assert!(document.insert(at, "*").is_err());
    assert_eq!(document.source_bytes(), source.as_bytes());
    // A name after a literal angle opens a tag that hides the text up to
    // `</pre>`; text that cannot open a tag is still edited beside it.
    let source = "<pre>\na < b 1<2\n</pre>\n";
    let mut document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    assert!(document.insert(document.owned_text().find('<').unwrap() + 1, "x").is_err());
    assert_eq!(document.source_bytes(), source.as_bytes());
    document.insert(document.owned_text().find('2').unwrap() + 1, "x").unwrap();
    assert_eq!(document.owned_text(), "a < b 1<2x\n");
    assert_eq!(reopened_text(&document), document.owned_text());
}

#[test]
fn typed_container_markers_beside_a_container_match_the_reopened_source() {
    for (source, typed, expected) in [
        // Quoting would join the following quote, so the marker stays literal.
        ("a b\n> quote", "> ", "\\> a b\n> quote"),
        ("a b\n>\n> quote", "> ", "> a b\n>\n> quote"),
        ("a b\n\n> quote", "> ", "> a b\n\n> quote"),
        ("a b\n- item", "> ", "> a b\n- item"),
    ] {
        let mut core = Core::new(Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap());
        let view = core.add_view(MockTextMeasurementProvider::new(), 300.0, 200.0);
        core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::text(typed))).unwrap();
        assert_eq!(String::from_utf8_lossy(&core.document().source_bytes()), expected, "{source:?}");
        assert_eq!(reopened_text(core.document()), core.view_document(view).owned_text(), "{source:?}");
    }
}

#[test]
fn replacing_the_last_character_before_a_list_soft_break_with_a_space_keeps_both_spaces() {
    let mut core = Core::new(Document::from_bytes(b"- first\n  continuation".to_vec(), Encoding::Utf8, Format::Markdown).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 240.0, 200.0);
    core.handle(view, CoreEvent::PlaceCursor { document_revision: core.view_document(view).revision(), text_offset: 4,
        affinity: viem_core::document::BoundaryAffinity::Downstream, extend_selection: false }).unwrap();
    core.handle(view, CoreEvent::Input(InputEvent::key('R'))).unwrap();
    core.handle(view, CoreEvent::Input(InputEvent::text(" "))).unwrap();
    assert_eq!(core.view_document(view).owned_text(), "firs  continuation");
    assert_eq!(reopened_text(core.document()), core.view_document(view).owned_text());
}

#[test]
fn punctuation_typed_before_a_literal_marker_keeps_it_literal_across_soft_breaks() {
    // Typing `<` makes the following `**` able to close an opener earlier in
    // the paragraph, including on an earlier row or as the spare `*` left by
    // an emphasis that took only one of its stars.
    for source in ["**e co **", "**e\nco **", "**e\n_*\nco **", "> **e\n> _*\n> co **"] {
        let mut document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let at = document.owned_text().find("o *").unwrap();
        let expected = format!("{}<{}", &document.owned_text()[..at], &document.owned_text()[at + 2..]);
        document.replace(at..at + 2, "<").unwrap_or_else(|error| panic!("{source:?}: {error:?}"));
        assert_eq!(document.owned_text(), expected, "{source:?}");
        assert_eq!(reopened_text(&document), expected, "{source:?}");
        let source_text = String::from_utf8(document.source_bytes()).unwrap();
        assert!(source_text.ends_with("c<*\\*"), "{source:?}: {source_text:?}");
    }
}
