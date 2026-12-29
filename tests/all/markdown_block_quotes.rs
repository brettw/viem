use viem_core::command::{InputEvent, Key};
use viem_core::document::{
    BlockKind, ModelRequest, SemanticInlineStyle, StyleApplication,
};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent};
use viem_core::{Document, Encoding, Format};

fn document(source: &str, format: Format) -> Document {
    Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap()
}

#[test]
fn quote_containers_project_bodies_and_keep_original_bytes() {
    for (source, expected, styles) in [
        ("> first\n> second", "first second", vec!["Paragraph"]),
        (
            "before\n> first\n> second\n\nafter",
            "before\nfirst second\nafter",
            vec!["Paragraph", "Paragraph", "Paragraph"],
        ),
        (
            "> first\nlazy\n>\n> second",
            "first lazy\nsecond",
            vec!["Paragraph", "Paragraph"],
        ),
        (
            "> outer\n>> inner\n> outer again",
            "outer\ninner outer again",
            vec!["Paragraph", "Paragraph"],
        ),
        (
            "> quote\n# Heading",
            "quote\nHeading",
            vec!["Paragraph", "Heading1"],
        ),
    ] {
        let doc = document(source, Format::Markdown);
        assert_eq!(doc.owned_text(), expected, "{source:?}");
        assert_eq!(
            doc.projection()
                .blocks()
                .iter()
                .map(|block| block.style.0.as_str())
                .collect::<Vec<_>>(),
            styles,
            "{source:?}"
        );
        assert_eq!(doc.source_bytes(), source.as_bytes());
    }
}

#[test]
fn quote_preserves_nested_heading_list_and_fenced_code_syntax() {
    let source = "> # Heading\n>\n> - one\n>   continuation\n> - two\n>\n> ```\n> > literal\n> ```";
    let doc = document(source, Format::Markdown);
    assert_eq!(doc.owned_text(), "Heading\none continuation\ntwo\n> literal");
    assert_eq!(doc.projection().blocks()[0].kind, BlockKind::Heading(1));
    assert!(matches!(
        doc.projection().blocks()[1].kind,
        BlockKind::ListItem { .. }
    ));
    assert!(doc
        .projection()
        .blocks()
        .iter()
        .all(|block| block.quote_depth == 1));
    assert!(doc
        .projection()
        .style_spans()
        .iter()
        .any(|span| span.application == StyleApplication::Semantic(SemanticInlineStyle::Code)));
    assert_eq!(doc.source_bytes(), source.as_bytes());
}

#[test]
fn quote_assignment_is_local_and_restores_exact_source_on_removal_and_history() {
    for format in [Format::Markdown] {
        for ending in ["\n", "\r\n"] {
            let source =
                format!("Before{ending}{ending}__first__{ending}second{ending}{ending}After");
            let mut doc = document(&source, format);
            let at = doc.owned_text().find("first").unwrap();
            doc.set_paragraph_style(at..at, "Block quote".into())
                .unwrap();
            let expected =
                format!("Before{ending}{ending}> __first__{ending}> second{ending}{ending}After");
            assert_eq!(doc.source_bytes(), expected.as_bytes(), "{format:?}");
            let reopened = document(&expected, format);
            assert_eq!(reopened.owned_text(), doc.owned_text());
            assert_eq!(
                reopened.projection().blocks()[1].style,
                if format == Format::Markdown { "Paragraph" } else { "Block quote" }.into()
            );
            assert!(doc.undo());
            assert_eq!(doc.source_bytes(), source.as_bytes());
            assert!(doc.redo());
            assert_eq!(doc.source_bytes(), expected.as_bytes());
            let at = doc.owned_text().find("first").unwrap();
            doc.set_paragraph_style(at..at, "Paragraph".into()).unwrap();
            assert_eq!(doc.source_bytes(), source.as_bytes(), "{format:?}");
        }
    }
}

#[test]
fn quote_removal_preserves_body_structure_and_neighbor_boundaries() {
    for (source, expected) in [
        ("before\n> quote\n\nafter", "before\n\nquote\n\nafter"),
        ("> # heading\n>\n> - item", "> heading\n>\n> item"),
        ("> first\n>\n> second", "first\n\nsecond"),
        ("> ```\n> > literal\n> ```", "> \\> literal"),
    ] {
        let mut doc = document(source, Format::Markdown);
        let before = doc.owned_text();
        let at = doc
            .projection()
            .blocks()
            .iter()
            .find(|block| block.quote_depth > 0)
            .unwrap()
            .range
            .start;
        doc.set_paragraph_style(at..doc.text_len(), "Paragraph".into())
            .unwrap();
        assert_eq!(doc.source_bytes(), expected.as_bytes(), "{source:?}");
        assert_eq!(doc.owned_text(), before);
        assert!(doc.undo());
        assert_eq!(doc.source_bytes(), source.as_bytes());
        assert!(doc.redo());
        assert_eq!(doc.source_bytes(), expected.as_bytes());
    }
}

#[test]
fn enter_continues_a_quoted_prose_paragraph_with_exact_history() {
    for format in [Format::Markdown] {
        let source = "> first";
        let mut core = Core::new(document(source, format));
        let view = core.add_view(MockTextMeasurementProvider::new(), 300., 150.);
        for event in [
            InputEvent::Key(Key::Char('A')),
            InputEvent::Key(Key::Enter),
            InputEvent::text("second"),
            InputEvent::Key(Key::Escape),
        ] {
            core.handle(view, CoreEvent::Input(event)).unwrap();
        }
        assert_eq!(
            core.document().source_bytes(),
            b"> first\n>\n> second",
            "{format:?}"
        );
        assert!(core
            .document()
            .projection()
            .blocks()
            .iter()
            .all(|block| block.quote_depth == 1));
        let saved = core.document().source_bytes();
        let reopened = Document::from_bytes(saved.clone(), Encoding::Utf8, format).unwrap();
        assert_eq!(reopened.owned_text(), core.document().owned_text());
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Char('u'))))
            .unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().source_bytes(), saved);
    }
}

#[test]
fn native_quote_toggle_preserves_inner_treatments_and_exact_history() {
    for format in [Format::Markdown] {
        for source in ["Words", "# Heading", "- Item", "```\ncode\n```"] {
            let mut core = Core::new(document(source, format));
            let view = core.add_view(MockTextMeasurementProvider::new(), 500., 250.);
            let expected_source = source.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
            for (enabled, expected_bytes) in [(true, expected_source.as_bytes()), (false, source.as_bytes())] {
                let expected = core.list_selection_identity(view).unwrap();
                core.handle(view, CoreEvent::SetBlockQuote { expected, enabled }).unwrap();
                assert_eq!(core.document().source_bytes(), expected_bytes, "{format:?}: {source}");
                let selected = core.selected_named_styles(view).unwrap();
                assert_eq!(selected.has_quotes, enabled);
                assert_eq!(selected.has_non_quote, !enabled);
                let reopened = document(std::str::from_utf8(expected_bytes).unwrap(), format);
                assert_eq!(reopened.owned_text(), core.document().owned_text());
            }
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Char('u')))).unwrap();
            assert_eq!(core.document().source_bytes(), expected_source.as_bytes());
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r')))).unwrap();
            assert_eq!(core.document().source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn quote_mapping_and_edits_preserve_utf16_bom_and_non_ascii_source() {
    for (encoding, little) in [(Encoding::Utf16Le, true), (Encoding::Utf16Be, false)] {
        let encode = |text: &str| {
            let mut bytes = if little {
                vec![0xff, 0xfe]
            } else {
                vec![0xfe, 0xff]
            };
            for unit in text.encode_utf16() {
                bytes.extend(if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                });
            }
            bytes
        };
        for format in [Format::Markdown] {
            let original = encode("é العربية\r\n\r\nTail");
            let quoted = encode("> é العربية\r\n\r\nTail");
            let mut doc = Document::from_bytes(original.clone(), encoding, format).unwrap();
            doc.set_paragraph_style(0..0, "Block quote".into()).unwrap();
            assert_eq!(doc.source_bytes(), quoted);
            let reopened = Document::from_bytes(quoted.clone(), encoding, format).unwrap();
            assert_eq!(doc.owned_text(), reopened.owned_text());
            doc.set_paragraph_style(0..0, "Paragraph".into()).unwrap();
            assert_eq!(doc.source_bytes(), original);
            assert!(doc.undo());
            assert_eq!(doc.source_bytes(), quoted);
        }
    }
}

#[test]
fn empty_quote_paragraph_has_a_valid_caret_and_can_return_to_plain_prose() {
    for format in [Format::Markdown] {
        let mut doc = document("", format);
        doc.set_paragraph_style(0..0, "Block quote".into()).unwrap();
        assert_eq!(doc.source_bytes(), b"> ");
        assert_eq!(doc.projection().blocks()[0].style, if format == Format::Markdown { "Paragraph" } else { "Block quote" }.into());
        assert_eq!(doc.projection().blocks()[0].quote_depth, 1);
        doc.text_point(doc.text_len()).unwrap();
        doc.set_paragraph_style(0..0, "Paragraph".into()).unwrap();
        assert_eq!(doc.source_bytes(), b"");
        assert_eq!(doc.projection().blocks()[0].style, "Paragraph".into());
    }
}

#[test]
fn late_quote_assignment_declares_only_local_source_prefix_patches() {
    let before = "earlier untouched paragraph\n\n".repeat(2_000);
    let source = format!("{before}__target__\ncontinuation\n\nunchanged tail");
    let mut doc = document(&source, Format::Markdown);
    let at = doc.owned_text().find("target").unwrap();
    let revision = doc.revision();
    let history = doc.history_status();
    let prepared = doc
        .prepare_model_request(ModelRequest::SetParagraphStyle {
            document: doc.id(),
            revision,
            range: at..at,
            style: "Block quote".into(),
        })
        .unwrap();
    assert_eq!(prepared.summary().source_patches().len(), 2);
    for patch in prepared.summary().source_patches() {
        assert!(patch.range().is_empty());
        assert!(patch.range().start >= before.len());
        assert!(patch.range().start < before.len() + "__target__\ncontinuation".len());
        assert_eq!(patch.replacement(), b"> ");
    }
    assert_eq!(doc.source_bytes(), source.as_bytes());
    assert_eq!(doc.revision(), revision);
    assert_eq!(doc.history_status().current, history.current);
    doc.commit_model_transaction(prepared).unwrap();
    assert_eq!(
        doc.source_bytes(),
        format!("{before}> __target__\n> continuation\n\nunchanged tail").as_bytes()
    );
    assert!(doc.undo());
    assert_eq!(doc.source_bytes(), source.as_bytes());
}

#[test]
fn quoted_list_and_code_enter_keep_their_native_body_structure() {
    for format in [Format::Markdown] {
        for (source, expected) in [
            ("> - first", "> - first\n> - second"),
            ("> 3. first", "> 3. first\n> 4. second"),
            ("> ```\n> code\n> ```", "> ```\n> code\n> second\n> ```"),
        ] {
            let mut core = Core::new(document(source, format));
            let view = core.add_view(MockTextMeasurementProvider::new(), 500., 150.);
            for event in [
                InputEvent::Key(Key::Char('A')),
                InputEvent::Key(Key::Enter),
                InputEvent::text("second"),
                InputEvent::Key(Key::Escape),
            ] {
                let description = format!("{event:?}");
                core.handle(view, CoreEvent::Input(event))
                    .unwrap_or_else(|error| {
                        panic!(
                            "{error:?}: {format:?}, {source:?}, {description}, bytes={:?}",
                            core.document().source_bytes()
                        )
                    });
            }
            assert_eq!(
                core.document().source_bytes(),
                expected.as_bytes(),
                "{format:?}"
            );
            assert_eq!(document(expected, format).owned_text(), core.document().owned_text());
        }
    }
}

#[test]
fn literal_quote_punctuation_typed_in_wysiwyg_stays_text() {
    let mut core = Core::new(document("", Format::Markdown));
    let view = core.add_view(MockTextMeasurementProvider::new(), 300., 150.);
    core.handle(view, CoreEvent::SetMarkdownAutodetect(false)).unwrap();
    core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Char('i'))))
        .unwrap();
    core.handle(view, CoreEvent::Input(InputEvent::text("> literal")))
        .unwrap();
    assert_eq!(core.document().owned_text(), "> literal");
    assert_eq!(core.document().source_bytes(), b"\\> literal");
    assert_eq!(
        core.document().projection().blocks()[0].style,
        "Paragraph".into()
    );
}

#[test]
fn quoted_prose_after_a_closed_fence_still_enters_a_paragraph() {
    for format in [Format::Markdown] {
        let source = "> ```\n> code\n> ```\n> prose";
        let mut core = Core::new(document(source, format));
        let view = core.add_view(MockTextMeasurementProvider::new(), 500., 250.);
        let at = core.document().owned_text().find("prose").unwrap();
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: at,
                affinity: viem_core::document::BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        for event in [
            InputEvent::Key(Key::Char('A')),
            InputEvent::Key(Key::Enter),
            InputEvent::text("second"),
        ] {
            core.handle(view, CoreEvent::Input(event)).unwrap();
        }
        assert_eq!(
            core.document().source_bytes(),
            b"> ```\n> code\n> ```\n> prose\n>\n> second"
        );
    }
}

#[test]
fn enter_on_an_empty_quoted_list_item_exits_its_visible_paragraph_style() {
    for format in [Format::Markdown] {
        for source in ["> - ", "> 1. ", "> - first\n> - "] {
            let mut core = Core::new(document(source, format));
            let view = core.add_view(MockTextMeasurementProvider::new(), 500., 250.);
            for event in [
                InputEvent::Key(Key::Char('i')),
                InputEvent::Key(Key::DocumentEnd),
                InputEvent::Key(Key::Enter),
                InputEvent::text("prose"),
                InputEvent::Key(Key::Escape),
            ] {
                let description = format!("{event:?}");
                core.handle(view, CoreEvent::Input(event))
                    .unwrap_or_else(|error| {
                        panic!("{error:?}: {format:?}, {source:?}, {description}, bytes={:?}, blocks={:?}", core.document().source_bytes(), core.document().projection().blocks())
                    });
            }
            let last = core.document().projection().blocks().last().unwrap();
            assert_eq!(last.kind, BlockKind::Paragraph);
            assert_eq!(last.style.0, if format == Format::Markdown { "Paragraph" } else { "Block quote" });
            let saved = core.document().source_bytes();
            let visible =
                Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
            assert_eq!(
                visible.projection().blocks().last().unwrap().kind,
                BlockKind::Paragraph
            );
            assert!(visible.owned_text().ends_with("prose"));
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Char('u'))))
                .unwrap();
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
                .unwrap();
            assert_eq!(core.document().source_bytes(), saved);
        }
    }
}

fn quote_editor(source: &str) -> crate::support::Editor {
    crate::support::Editor::open(source, Format::Markdown)
}

fn set_quote(editor: &mut crate::support::Editor, enabled: bool) {
    let expected = editor.core.list_selection_identity(editor.view).unwrap();
    editor.core.handle(editor.view, CoreEvent::SetBlockQuote { expected, enabled }).unwrap();
}

#[test]
fn two_enters_leave_a_quote_on_the_unterminated_last_line() {
    // A new document has no final line ending after the quote's last line.
    for (source, expected) in [
        ("", "Hello\n\n> quoted\n>\nafter\n"),
        ("Intro\n\n", "Intro\n\nHello\n\n> quoted\n>\nafter\n"),
        ("Intro\n", "IntroHello\n\n> quoted\n>\nafter\n"),
    ] {
        let mut editor = quote_editor(source);
        editor.type_keys("GA");
        editor.type_keys("Hello\n");
        set_quote(&mut editor, true);
        editor.type_keys("quoted\n\n");
        let blocks = editor.document().projection().blocks();
        let last = blocks.last().unwrap();
        assert!(last.range.is_empty() && last.quote_depth == 0, "{source:?}: {blocks:?}");
        editor.type_keys("after");
        assert_eq!(editor.source(), expected, "{source:?}");
        crate::support::assert_reopens_as_displayed(editor.document(), source);
    }
    let mut editor = quote_editor("> quoted");
    editor.type_keys("A\n\n");
    assert_eq!(editor.source(), "> quoted\n>\n\n");
    crate::support::assert_exact_undo_redo(&mut editor, "> quoted", "> quoted\n>\n\n", "exit at EOF");
}

#[test]
fn a_paragraph_opened_before_an_interrupting_quote_is_an_empty_quoted_paragraph() {
    // A quote that directly follows a paragraph, heading or rule gives its
    // first blank row to the quote's first body, so the new empty paragraph
    // needs a quoted separator on each side.
    for (source, keys, expected, text, caret) in [
        ("para\n> quote", "O", "para\n>\n> \n>\n> quote", "para\n\nquote", 5),
        ("para\n> quote", "i\n", "para\n>\n> \n>\n> quote", "para\n\nquote", 6),
        ("# h\n> quote", "O", "# h\n>\n> \n>\n> quote", "h\n\nquote", 2),
        ("---\n> quote", "O", "---\n>\n> \n>\n> quote", "\n\nquote", 1),
    ] {
        let context = format!("{source:?} {keys:?}");
        let mut editor = quote_editor(source);
        editor.place_at("quote");
        editor.type_keys(keys);
        assert_eq!(editor.source(), expected, "{context}");
        assert_eq!(editor.document().owned_text(), text, "{context}");
        assert_eq!(editor.document().projection().blocks()[1].quote_depth, 1, "{context}");
        assert_eq!(editor.core.command_state(editor.view).unwrap().cursor(), caret, "{context}");
        crate::support::assert_reopens_as_displayed(editor.document(), &context);
        crate::support::assert_exact_undo_redo(&mut editor, source, expected, &context);
    }
}

#[test]
fn quote_button_puts_selected_paragraphs_in_one_quote() {
    for (source, expected) in [
        ("a\n\nb\n\nc", "> a\n>\n> b\n>\n> c"),
        ("a\r\n\r\nb", "> a\r\n>\r\n> b"),
        ("a\n\n# H\n\n- item", "> a\n>\n> # H\n>\n> - item"),
    ] {
        let mut editor = quote_editor(source);
        editor.type_keys("vG");
        set_quote(&mut editor, true);
        assert_eq!(editor.source(), expected, "{source:?}");
        let blocks = editor.document().projection().blocks();
        assert!(blocks.iter().all(|block| block.quote_depth == 1), "{source:?}");
        let quotes = blocks.iter().filter_map(|block| block.containers.first().map(|member| member.container.id))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(quotes.len(), 1, "{source:?}: one quote container");
        crate::support::assert_reopens_as_displayed(editor.document(), source);
        crate::support::assert_exact_undo_redo(&mut editor, source, expected, source);
    }
}

#[test]
fn quote_button_on_a_final_empty_quote_paragraph_ends_the_quote_like_enter() {
    for (source, expected) in [
        ("> quoted\n>\n> ", "> quoted\n>\nX\n"),
        ("> quoted\n>\n> \n\nNext", "> quoted\n>\nX\n\nNext"),
    ] {
        let mut editor = quote_editor(source);
        let text = editor.document().owned_text();
        let at = text.find("Next").map_or(text.len(), |at| at - 1);
        editor.key(Key::Char('i'));
        editor.place(at);
        set_quote(&mut editor, false);
        editor.type_keys("X");
        assert_eq!(editor.source(), expected, "{source:?}");
        assert!(editor.document().projection().blocks()[0].quote_depth == 1, "{source:?}");
        crate::support::assert_reopens_as_displayed(editor.document(), source);
    }
}
