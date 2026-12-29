use viem_core::document::CharacterProperties;
use viem_core::command::composition::{CompositionEvent, CompositionTarget, CompositionUpdate};
use viem_core::command::{CommandInterpreter, CommandStatus, InputEvent, Key};
use viem_core::document::{FontSlant, SemanticInlineStyle, StyleApplication};
use viem_core::layout::{DocumentLayoutStyles, MockTextMeasurementProvider};
use viem_core::{Core, CoreEvent, Document, Encoding, Format};

fn fixture(source: &str) -> (Document, CommandInterpreter) {
    (
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap(),
        CommandInterpreter::new(),
    )
}
fn key(d: &mut Document, c: &mut CommandInterpreter, key: Key) {
    let output = c.handle(d, InputEvent::Key(key)).unwrap_or_else(|e| {
        panic!(
            "{key:?} on {:?}: {e:?}",
            String::from_utf8_lossy(&d.source_bytes())
        )
    });
    assert!(
        matches!(
            output.status,
            CommandStatus::Complete | CommandStatus::Pending | CommandStatus::Cancelled
        ),
        "{key:?}: {:?}",
        output.status
    );
}
fn type_keys(d: &mut Document, c: &mut CommandInterpreter, text: &str) {
    for ch in text.chars() {
        key(d, c, Key::Char(ch));
    }
}
fn reopened(d: &Document) -> Document {
    Document::from_bytes(d.source_bytes(), d.encoding(), Format::Markdown).unwrap()
}

#[test]
fn inline_completion_waits_then_formats_and_exits() {
    for (markers, bold, italic, code, strike) in [
        ("*", false, true, false, false),
        ("**", true, false, false, false),
        ("***", true, true, false, false),
        ("_", false, true, false, false),
        ("__", true, false, false, false),
        ("___", true, true, false, false),
        ("`", false, false, true, false),
        ("~~", false, false, false, true),
    ] {
        let (mut d, mut c) = fixture("");
        key(&mut d, &mut c, Key::Char('i'));
        type_keys(&mut d, &mut c, &format!("{markers}word"));
        assert_eq!(d.owned_text(), format!("{markers}word"));
        type_keys(&mut d, &mut c, markers);
        assert_eq!(
            d.owned_text(),
            "word",
            "{markers}: {:?}",
            String::from_utf8_lossy(&d.source_bytes())
        );
        assert_eq!(c.cursor(), 4);
        let style = DocumentLayoutStyles::semantic_character_at(d.projection(), 1, false).unwrap();
        assert_eq!(style.bold, bold);
        assert_eq!(style.slant == FontSlant::Italic, italic);
        assert_eq!(
            d.projection()
                .style_spans()
                .iter()
                .any(|s| s.application == StyleApplication::Semantic(SemanticInlineStyle::Code)),
            code
        );
        assert_eq!(
            d.projection()
                .style_spans()
                .iter()
                .any(|s| s.application == StyleApplication::direct(CharacterProperties { strikethrough: Some(true), ..Default::default() })),
            strike
        );
        assert_eq!(reopened(&d).owned_text(), "word");
        type_keys(&mut d, &mut c, " tail");
        assert_eq!(d.owned_text(), "word tail");
        let tail = DocumentLayoutStyles::semantic_character_at(d.projection(), 6, false).unwrap();
        assert!(
            !tail.bold && tail.slant != FontSlant::Italic,
            "{markers}: tail inherited formatting"
        );
        key(&mut d, &mut c, Key::Escape);
        let final_bytes = d.source_bytes();
        key(&mut d, &mut c, Key::Char('u'));
        assert_eq!(d.source_bytes(), b"");
        key(&mut d, &mut c, Key::Ctrl('r'));
        assert_eq!(d.source_bytes(), final_bytes);
    }
}

#[test]
fn block_prefixes_wait_for_space_and_fences_trigger_immediately() {
    for (prefix, style) in [
        ("# ", "Heading1"),
        ("###### ", "Heading6"),
        ("- ", "BulletedList1"),
        ("* ", "BulletedList1"),
        ("+ ", "BulletedList1"),
        ("12. ", "NumberedList1"),
        ("3) ", "NumberedList1"),
        ("> ", "Paragraph"),
        ("```", "Code Block"),
        ("~~~", "Code Block"),
    ] {
        let (mut d, mut c) = fixture("");
        key(&mut d, &mut c, Key::Char('i'));
        type_keys(&mut d, &mut c, &prefix[..prefix.len() - 1]);
        assert_eq!(d.owned_text(), &prefix[..prefix.len() - 1]);
        type_keys(&mut d, &mut c, &prefix[prefix.len() - 1..]);
        assert_eq!(
            d.owned_text(),
            "",
            "{prefix:?}: {:?}",
            String::from_utf8_lossy(&d.source_bytes())
        );
        assert_eq!(c.cursor(), 0);
        assert_eq!(d.projection().blocks()[0].style.0, style, "{prefix}");
        type_keys(&mut d, &mut c, "body");
        assert_eq!(reopened(&d).owned_text(), "body");
        key(&mut d, &mut c, Key::Escape);
        key(&mut d, &mut c, Key::Char('u'));
        assert_eq!(d.source_bytes(), b"");
    }
}

#[test]
fn literal_next_survives_more_typing_reopen_and_repeat() {
    for (quoted, rest) in [
        ('*', "word*"),
        ('`', "word`"),
        ('#', " title"),
        ('-', " item"),
        ('1', ". item"),
        ('>', " quote"),
    ] {
        let (mut d, mut c) = fixture("");
        key(&mut d, &mut c, Key::Char('i'));
        key(&mut d, &mut c, Key::Ctrl('q'));
        if quoted == '1' {
            type_keys(&mut d, &mut c, "u0031");
        } else {
            key(&mut d, &mut c, Key::Char(quoted));
        }
        type_keys(&mut d, &mut c, rest);
        assert_eq!(d.owned_text(), format!("{quoted}{rest}"));
        assert_eq!(reopened(&d).owned_text(), d.owned_text());
        assert!(String::from_utf8_lossy(&d.source_bytes()).contains("&#x0000"));
        key(&mut d, &mut c, Key::Escape);
        let bytes = d.source_bytes();
        key(&mut d, &mut c, Key::Char('u'));
        key(&mut d, &mut c, Key::Char('.'));
        assert_eq!(d.source_bytes(), bytes);
    }
}

#[test]
fn preference_off_and_other_formats_keep_literal_input() {
    for format in [
        Format::Markdown,
        Format::PlainText,
        Format::Code,
    ] {
        let mut d = Document::from_bytes(vec![], Encoding::Utf8, format).unwrap();
        let mut c = CommandInterpreter::new();
        if format == Format::Markdown {
            c.set_markdown_autodetect(false);
        }
        key(&mut d, &mut c, Key::Char('i'));
        type_keys(&mut d, &mut c, "**word**");
        assert_eq!(d.owned_text(), "**word**");
    }
}

#[test]
fn text_batches_links_and_core_layout_entry_share_detection() {
    for input in ["**word**", "[word](https://example.com)"] {
        let (d, _) = fixture("");
        let mut core = Core::new(d);
        let view = core.add_view(MockTextMeasurementProvider::new(), 400., 200.);
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Char('i'))))
            .unwrap();
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::Text(input.into())))
            .unwrap();
        assert_eq!(core.document().owned_text(), "word", "{input}");
        assert_eq!(core.command_state(view).unwrap().cursor(), 4);
    }
}

#[test]
fn code_delimiters_take_precedence_and_preserve_straight_quotes() {
    for batched in [false, true] {
        let (mut d, mut c) = fixture("");
        c.set_smart_quotes(true);
        key(&mut d, &mut c, Key::Char('i'));
        let input = "`**word** \"quoted\"`";
        if batched {
            c.handle(&mut d, InputEvent::text(input)).unwrap();
        } else {
            type_keys(&mut d, &mut c, input);
        }
        assert_eq!(d.owned_text(), "**word** \"quoted\"");
        assert_eq!(reopened(&d).owned_text(), d.owned_text());
        assert!(d
            .projection()
            .style_spans()
            .iter()
            .any(|span| span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)));
    }
}

#[test]
fn inline_detection_in_list_continuations_preserves_ownership() {
    for source in [
        "- first\n\n  continued\n- tail",
        "> - first\n>\n>   continued\n> - tail",
    ] {
        let (mut d, mut c) = fixture(source);
        key(&mut d, &mut c, Key::Char('i'));
        let at = d.owned_text().find("continued").unwrap();
        assert!(c.set_cursor(&d, at));
        type_keys(&mut d, &mut c, "*word*");
        assert!(
            d.owned_text().contains("wordcontinued"),
            "text: {:?}, source: {:?}",
            d.owned_text(),
            String::from_utf8_lossy(&d.source_bytes())
        );
        assert_eq!(reopened(&d).owned_text(), d.owned_text());
        assert_eq!(
            DocumentLayoutStyles::semantic_character_at(d.projection(), at + 1, false)
                .unwrap()
                .slant,
            FontSlant::Italic
        );
    }
}

#[test]
fn replace_backspace_restores_completion_and_exact_source() {
    let (mut d, mut c) = fixture("abcdefghij");
    key(&mut d, &mut c, Key::Char('R'));
    type_keys(&mut d, &mut c, "*word");
    let before = d.source_bytes();
    key(&mut d, &mut c, Key::Char('*'));
    assert_eq!(d.owned_text(), "wordghij");
    key(&mut d, &mut c, Key::Backspace);
    assert_eq!(d.source_bytes(), before);
    assert_eq!(c.cursor(), 5);
    key(&mut d, &mut c, Key::Escape);
    key(&mut d, &mut c, Key::Char('u'));
    assert_eq!(d.source_bytes(), b"abcdefghij");
}

#[test]
fn counted_insert_dot_macros_and_local_work_preserve_semantics() {
    for marker in ["*", "**", "`", "~~"] {
        let (mut d, mut c) = fixture("");
        type_keys(&mut d, &mut c, &format!("2i{marker}word{marker}"));
        key(&mut d, &mut c, Key::Escape);
        assert_eq!(d.owned_text(), "wordword", "{marker}");
        let bytes = d.source_bytes();
        key(&mut d, &mut c, Key::Char('u'));
        key(&mut d, &mut c, Key::Char('.'));
        assert_eq!(d.source_bytes(), bytes, "{marker}");
    }
    let (mut d, mut c) = fixture("");
    type_keys(&mut d, &mut c, "qai**word**");
    key(&mut d, &mut c, Key::Escape);
    type_keys(&mut d, &mut c, "qu@a");
    assert_eq!(d.owned_text(), "word");

    for count in [100, 1_000] {
        let source = format!("front\n\n{}", "unrelated paragraph\n\n".repeat(count));
        let (mut d, mut c) = fixture(&source);
        key(&mut d, &mut c, Key::Char('i'));
        type_keys(&mut d, &mut c, "*word");
        let (_, work) =
            viem_core::document::measure_document_work(|| key(&mut d, &mut c, Key::Char('*')));
        assert_eq!(work.source_full_materializations, 0, "{count}: {work:?}");
        assert_eq!(work.full_projection_candidates, 0, "{count}: {work:?}");
        assert!(work.source_decoded_bytes < 4096, "{count}: {work:?}");
        assert!(d.source_bytes().ends_with(&source.as_bytes()[5..]));

        let source = format!("\n\n{}", "unrelated paragraph\n\n".repeat(count));
        let (mut d, mut c) = fixture(&source);
        key(&mut d, &mut c, Key::Char('i'));
        type_keys(&mut d, &mut c, "``");
        let (_, work) =
            viem_core::document::measure_document_work(|| key(&mut d, &mut c, Key::Char('`')));
        assert_eq!(
            work.source_full_materializations, 0,
            "fence {count}: {work:?}"
        );
        assert_eq!(
            work.full_projection_candidates, 0,
            "fence {count}: {work:?}"
        );
        assert!(work.source_decoded_bytes < 4096, "fence {count}: {work:?}");
        let (_, work) =
            viem_core::document::measure_document_work(|| key(&mut d, &mut c, Key::Char('x')));
        assert_eq!(
            work.source_full_materializations,
            0,
            "body {count}: {work:?}, source {:?}, provenance {:?}",
            &d.source_bytes()[..12],
            d.projection()
                .provenance()
                .iter()
                .take(4)
                .collect::<Vec<_>>()
        );
        assert_eq!(work.full_projection_candidates, 0, "body {count}: {work:?}");
        assert!(work.source_decoded_bytes < 4096, "body {count}: {work:?}");
        assert!(d.source_bytes().ends_with(source.as_bytes()));
    }
}

#[test]
fn encoding_line_endings_quoted_closers_and_invalid_patterns_remain_exact() {
    for encoding in [Encoding::Utf8, Encoding::Utf16Le, Encoding::Latin1] {
        let source = match encoding {
            Encoding::Utf16Le => "before\r\n\r\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
            _ => b"before\r\n\r\n".to_vec(),
        };
        let mut d = Document::from_bytes(source.clone(), encoding, Format::Markdown).unwrap();
        let mut c = CommandInterpreter::new();
        key(&mut d, &mut c, Key::Char('i'));
        type_keys(&mut d, &mut c, "**café**");
        assert_eq!(d.projection().text_tree().slice(0..5).unwrap(), "café");
        assert!(d.source_bytes().ends_with(&source));
        key(&mut d, &mut c, Key::Escape);
        key(&mut d, &mut c, Key::Char('u'));
        assert_eq!(d.source_bytes(), source);
    }
    for input in [
        "snake_case_",
        "####### title",
        "**word*",
        "`unfinished",
        "a* word*",
    ] {
        let (mut d, mut c) = fixture("");
        key(&mut d, &mut c, Key::Char('i'));
        type_keys(&mut d, &mut c, input);
        assert_eq!(d.owned_text(), input);
    }
    let (mut d, mut c) = fixture("");
    type_keys(&mut d, &mut c, "i*word");
    key(&mut d, &mut c, Key::Ctrl('q'));
    key(&mut d, &mut c, Key::Char('*'));
    assert_eq!(d.owned_text(), "*word*");
    assert_eq!(reopened(&d).owned_text(), "*word*");
}

#[test]
fn block_shortcuts_preserve_empty_inline_markup() {
    let mut failures = Vec::new();
    for source in ["- Item\n\n<span></span>\n", "a\n\n<span id='keep'></span>\n\nb", "<span></span>\n\nnext"] {
        for marker in ["1. ", "12) ", "- ", "# ", "> ", "---", "*** ", "___ ", "~~~", "```"] {
            let (mut d, mut c) = fixture(source);
            let index = d.projection().blocks().iter().position(|b| b.range.is_empty()).unwrap();
            let at = d.projection().blocks()[index].range.start;
            for _ in 0..index { key(&mut d, &mut c, Key::Char('j')); }
            key(&mut d, &mut c, Key::Char('i'));
            type_keys(&mut d, &mut c, marker);
            let saved = String::from_utf8(d.source_bytes()).unwrap();
            let hidden = &source[source.find('<').unwrap()..source.find("</span>").unwrap() + 7];
            assert_eq!(saved.matches(hidden).count(), 1, "{marker:?} in {source:?}: {saved:?}");
            if c.cursor() != at {
                failures.push(format!("{marker:?} in {source:?}: {saved:?} caret {}", c.cursor()));
                continue;
            }
            let fresh = reopened(&d);
            assert_eq!(fresh.owned_text(), d.owned_text());
            for doc in [&d, &fresh] {
                let block = &doc.projection().blocks()[index];
                let ok = match marker {
                    "1. " | "12) " => block.style.0 == "NumberedList1",
                    "- " => block.style.0 == "BulletedList1",
                    "# " => block.style.0 == "Heading1",
                    "> " => block.quote_depth == 1,
                    "~~~" | "```" => block.style.0 == "Code Block",
                    _ => block.thematic_break,
                };
                assert!(ok, "{marker:?} in {source:?}: {saved:?}");
            }
            key(&mut d, &mut c, Key::Escape);
            key(&mut d, &mut c, Key::Char('u'));
            assert_eq!(d.source_bytes(), source.as_bytes());
            key(&mut d, &mut c, Key::Ctrl('r'));
            assert_eq!(d.source_bytes(), saved.as_bytes());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn empty_inline_markup_survives_encoded_block_shortcuts() {
    use viem_core::document::FileFormat;
    for encoding in [Encoding::Utf8, Encoding::Latin1, Encoding::Utf16Le, Encoding::Utf16Be] {
        let encode = |s: &str| -> Vec<u8> {
            match encoding {
                Encoding::Utf8 => s.as_bytes().to_vec(),
                Encoding::Latin1 => s.chars().map(|c| c as u8).collect(),
                Encoding::Utf16Le => s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                Encoding::Utf16Be => s.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            }
        };
        let bom = if encoding == Encoding::Latin1 { "" } else { "\u{feff}" };
        let prefix = encode(&format!("{bom}é\r\n\n"));
        let suffix = encode("<span id='é'></span>\r\n");
        let original = [prefix.as_slice(), suffix.as_slice()].concat();
        for (marker, syntax) in [("1. ", "1. "), ("~~~", "~~~\r\n\r\n~~~\r\n")] {
            let open = |bytes| Document::from_bytes_with_file_format(
                bytes, encoding, Format::Markdown, FileFormat::Dos).unwrap();
            let mut d = open(original.clone());
            let mut c = CommandInterpreter::new();
            key(&mut d, &mut c, Key::Char('G'));
            key(&mut d, &mut c, Key::Char('i'));
            type_keys(&mut d, &mut c, marker);
            let saved = d.source_bytes();
            assert_eq!(saved, [prefix.as_slice(), &encode(syntax), &suffix].concat(), "{encoding:?} {marker}");
            assert_eq!(open(saved.clone()).owned_text(), d.owned_text());
            key(&mut d, &mut c, Key::Escape);
            key(&mut d, &mut c, Key::Char('u'));
            assert_eq!(d.source_bytes(), original);
            key(&mut d, &mut c, Key::Ctrl('r'));
            assert_eq!(d.source_bytes(), saved);
        }
    }
}

#[test]
fn fenced_blocks_and_rules_preserve_paragraph_owners_and_nearby_source() {
    for source in [
        "",
        "> ",
        "- ",
        "-\t",
        "12.\t",
        "> - ",
        "> -\t",
        "# heading",
        "ordinary body",
    ] {
        let (mut d, mut c) = fixture(source);
        let prior = d.source_bytes();
        key(&mut d, &mut c, Key::Char('A'));
        type_keys(&mut d, &mut c, "```");
        assert_eq!(
            c.cursor(),
            0,
            "{source}: {:?}",
            String::from_utf8_lossy(&d.source_bytes())
        );
        assert_eq!(d.projection().blocks()[0].style.0, "Code Block", "{source}");
        assert_eq!(reopened(&d).owned_text(), d.owned_text());
        type_keys(&mut d, &mut c, "new ");
        assert!(d.owned_text().starts_with("new "), "{source}");
        key(&mut d, &mut c, Key::Escape);
        key(&mut d, &mut c, Key::Char('u'));
        assert_eq!(d.source_bytes(), prior);
    }
    for marker in ["---", "___ ", "*** "] {
        let source = "\n\nuntouched\n\n";
        let (mut d, mut c) = fixture(source);
        key(&mut d, &mut c, Key::Char('i'));
        type_keys(&mut d, &mut c, marker);
        assert_eq!(c.cursor(), 0);
        assert!(d.projection().blocks()[0].thematic_break, "{marker}");
        assert!(d.source_bytes().ends_with(source.as_bytes()));
        assert_eq!(reopened(&d).owned_text(), d.owned_text());
    }
}

#[test]
fn marked_input_waits_for_commit_and_cancellation_is_source_preserving() {
    let (d, _) = fixture("");
    let mut core = Core::new(d);
    let view = core.add_view(MockTextMeasurementProvider::new(), 400., 200.);
    core.handle(view, CoreEvent::Input(InputEvent::key('i')))
        .unwrap();
    let target = CompositionTarget::at_offsets(core.document(), 0..0).unwrap();
    core.handle(
        view,
        CoreEvent::Composition(CompositionEvent::Begin(target.clone())),
    )
    .unwrap();
    core.handle(
        view,
        CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new(
            "**word**",
            8..8,
        ))),
    )
    .unwrap();
    assert_eq!(core.document().source_bytes(), b"");
    core.handle(view, CoreEvent::Composition(CompositionEvent::Cancel))
        .unwrap();
    assert_eq!(core.document().source_bytes(), b"");
    let target = CompositionTarget::at_offsets(core.document(), 0..0).unwrap();
    core.handle(
        view,
        CoreEvent::Composition(CompositionEvent::Begin(target)),
    )
    .unwrap();
    core.handle(
        view,
        CoreEvent::Composition(CompositionEvent::Update(CompositionUpdate::new(
            "**word**",
            8..8,
        ))),
    )
    .unwrap();
    core.handle(view, CoreEvent::Composition(CompositionEvent::Commit))
        .unwrap();
    assert_eq!(core.document().owned_text(), "word");
    core.handle(view, CoreEvent::Input(InputEvent::text(" tail")))
        .unwrap();
    assert_eq!(core.document().owned_text(), "word tail");
    assert!(
        !DocumentLayoutStyles::semantic_character_at(core.document().projection(), 6, false)
            .unwrap()
            .bold
    );
}

#[test]
fn authored_prefixes_in_list_items_match_fresh_container_projection() {
    for source in ["- a", "0. zero", "1) a\n2) b", "*\ta\n*\tb", "- a\n  b\n  c", "- a\n1. b", "-\ta", "1. a\n\n\n2. b"] {
        for prefix in ["- ", "# ", "> ", "1. "] {
            let (mut d, mut c) = fixture(source);
            key(&mut d, &mut c, Key::Char('i'));
            type_keys(&mut d, &mut c, prefix);
            let fresh = reopened(&d);
            let summary = |d: &Document| d.projection().blocks().iter().map(|b|
                (b.range.clone(), b.kind.clone(), b.style.clone(), b.quote_depth)).collect::<Vec<_>>();
            assert_eq!(summary(&d), summary(&fresh), "source={source:?}, prefix={prefix:?}, result={:?}", String::from_utf8_lossy(&d.source_bytes()));
            assert_eq!(d.owned_text(), fresh.owned_text());
            key(&mut d, &mut c, Key::Escape);
            let after = d.source_bytes();
            key(&mut d, &mut c, Key::Char('u'));
            assert_eq!(d.source_bytes(), source.as_bytes());
            key(&mut d, &mut c, Key::Ctrl('r'));
            assert_eq!(d.source_bytes(), after);
        }
    }
}

#[test]
fn list_prefix_recognition_reparses_local_structure_without_unrelated_suffix() {
    for count in [100, 1_000] {
        let source = format!("- a\n\n{}", "unrelated paragraph\n\n".repeat(count));
        let (mut d, mut c) = fixture(&source);
        key(&mut d, &mut c, Key::Char('i'));
        key(&mut d, &mut c, Key::Char('-'));
        let (_, work) = viem_core::document::measure_document_work(|| key(&mut d, &mut c, Key::Char(' ')));
        assert_eq!(work.source_full_materializations, 0, "{count}: {work:?}");
        assert_eq!(work.full_projection_candidates, 0, "{count}: {work:?}");
        assert!(work.source_decoded_bytes < 4096, "{count}: {work:?}");
        assert_eq!(d.projection().blocks()[0].kind, reopened(&d).projection().blocks()[0].kind);
    }
}

#[test]
fn leading_hyphen_in_a_bullet_body_stays_literal() {
    for source in ["- a", "* a", "+ a", "> - a", "- parent\n  - a", "- "] {
        for batched in [false, true] {
            let mut editor = crate::support::Editor::open(source, Format::Markdown);
            editor.type_keys("i");
            let at = editor.document().owned_text().rfind('a').unwrap_or(0);
            editor.place(at);
            let before = editor.document().owned_text();
            let count = editor.document().projection().list_structure().lists.len();
            if batched {
                editor.core.handle_with_layout(editor.view, CoreEvent::Input(InputEvent::text("- "))).unwrap();
            } else { editor.type_keys("- "); }
            assert_eq!(editor.document().owned_text(), format!("{}- {}", &before[..at], &before[at..]), "{source:?}");
            assert_eq!(editor.document().projection().list_structure().lists.len(), count, "{source:?}");
            crate::support::assert_reopens_as_displayed(editor.document(), source);
            let edited = editor.source();
            crate::support::assert_exact_undo_redo(&mut editor, source, &edited, source);
        }
    }
}
