//! Blank lines (spaces and tabs only) follow one rule wherever they occur:
//! each pair of separator endings is a paragraph boundary, an unpaired ending
//! is trivia, and a blank line's whitespace is never paragraph text. Edits in
//! the resulting empty paragraphs must reopen exactly as displayed.
use viem_core::command::InputEvent;
use viem_core::document::{BoundaryAffinity, Document, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent};

fn paragraphs(source: &str, format: Format) -> Vec<String> {
    let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
    let text = document.owned_text();
    document.projection().blocks().iter()
        .map(|block| text[block.range.clone()].to_owned()).collect()
}

fn shape(document: &Document) -> (String, Vec<String>) {
    let blocks = document.projection().blocks().iter()
        .map(|block| format!("{:?} {:?} {:?} q{}", block.range, block.kind, block.style, block.quote_depth))
        .collect();
    (document.owned_text(), blocks)
}

#[test]
fn blank_line_runs_count_pairs_at_the_start_middle_and_end() {
    for (source, expected) in [
        // Between blocks one blank line separates; each further pair keeps
        // an editable empty paragraph.
        ("a\n\nb", &["a", "b"][..]),
        ("a\n\n\n\nb", &["a", "", "b"]),
        ("a\n \n \n \nb", &["a", "", "b"]),
        ("a\n\t\n\n \nb", &["a", "", "b"]),
        // Before the first block every ending is surplus, as after the last.
        ("\nb", &["b"]),
        (" \nb", &["b"]),
        ("\t\nb", &["b"]),
        ("\n\nb", &["", "b"]),
        (" \n \nb", &["", "b"]),
        ("\n\n\nb", &["", "b"]),
        ("\n\n\n\nb", &["", "", "b"]),
        ("a\n", &["a"]),
        ("a\n ", &["a"]),
        ("a\n\n", &["a", ""]),
        ("a\n \n ", &["a", ""]),
        ("a\n\n\n\n", &["a", "", ""]),
        // A document of blank lines.
        ("", &[""]),
        ("   ", &[""]),
        ("  \n  ", &[""]),
        (" \n \n ", &["", ""]),
        // NBSP is content, not a blank line.
        ("\u{a0}\nb", &["\u{a0} b"]),
        ("# h\n\u{a0}\nb", &["h", "\u{a0} b"]),
    ] {
        assert_eq!(paragraphs(source, Format::Markdown), expected, "{source:?}");
    }
}

#[test]
fn typing_into_empty_paragraphs_reopens_as_displayed() {
    for source in [
        "\n\nb", " \n \nb", "    \n    \nb", "\t\n\t\nb", "a\n\n\n\nb", "a\n \n \n \nb",
        "a\n    \n    \n    \nb", "a\n\n", "a\n\n  \n  ", "   ", "  \n  ", " \n \n ",
        "- a\n\n  \n\n  \n\n  b", "> a\n>\n>\n>\n> b",
    ] {
        let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let empties = document.projection().blocks().iter()
            .filter(|block| block.range.is_empty()).map(|block| block.range.start).collect::<Vec<_>>();
        assert!(!empties.is_empty(), "{source:?} has no empty paragraph");
        for at in empties {
            let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            let mut core = Core::new(document);
            let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
            core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
            core.handle(view, CoreEvent::PlaceCursor {
                document_revision: core.document().revision(), text_offset: at,
                affinity: BoundaryAffinity::Downstream, extend_selection: false,
            }).unwrap();
            core.handle(view, CoreEvent::Input(InputEvent::text("x")))
                .unwrap_or_else(|error| panic!("{source:?} at {at}: {error:?}"));
            let mut expected = core.document().owned_text();
            assert_eq!(expected.remove(at), 'x', "{source:?} at {at}");
            let saved = core.document().source_bytes();
            let fresh = Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
            assert_eq!(shape(core.document()), shape(&fresh),
                "{source:?} at {at}: saved {:?}", String::from_utf8_lossy(&saved));
            core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
            assert_eq!(core.document().source_bytes(), source.as_bytes(), "{source:?} at {at}");
        }
    }
}

fn reopens_as_displayed(core: &Core<MockTextMeasurementProvider>, context: &str) {
    let saved = core.document().source_bytes();
    let fresh = Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(shape(core.document()), shape(&fresh), "{context}: saved {:?}", String::from_utf8_lossy(&saved));
}

#[test]
fn emptying_the_first_paragraph_keeps_its_boundary_like_any_other() {
    // The emptied paragraph's boundary needs a pair of endings at the start
    // of the document, as it does between two blocks.
    for (source, keys) in [
        ("text before\n| a | b |\n| - | - |\n| 1 | 2 |", "dip"),
        ("text\n1. list after text", "dip"),
        ("text\n- list right after text", "vipd"),
        ("text\n```\ncode\n```\ntext", "D"),
        ("a\n***\nb", "x"),
        ("X\n\nb", "dip"),
        ("a\n\ntext\n| a | b |\n| - | - |\n| 1 | 2 |", "jjdip"),
    ] {
        let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        for key in keys.chars() {
            core.handle(view, CoreEvent::Input(InputEvent::key(key))).unwrap();
        }
        assert_ne!(core.document().source_bytes(), source.as_bytes(), "{source:?} {keys}");
        reopens_as_displayed(&core, &format!("{source:?} {keys}"));
        core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes(), "{source:?} {keys}");
    }
}

#[test]
fn authored_syntax_in_blank_line_paragraphs_reopens_as_displayed() {
    for source in [" \n \nb", "   \n  \n", "a\n\n  \n  \n\nb"] {
        let at = {
            let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            document.projection().blocks().iter().find(|block| block.range.is_empty()).unwrap().range.start
        };
        for action in ["`", "~", "- ", "link", "image"] {
            let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            let mut core = Core::new(document);
            let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
            core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
            core.handle(view, CoreEvent::PlaceCursor {
                document_revision: core.document().revision(), text_offset: at,
                affinity: BoundaryAffinity::Downstream, extend_selection: false,
            }).unwrap();
            let expected = core.list_selection_identity(view).unwrap();
            let range = expected.range();
            match action {
                "link" => {
                    core.edit_link(view, expected, viem_core::document::LinkEditIntent::Insert {
                        range, text: "t".into(), destination: "https://e.com".into(),
                    }).unwrap_or_else(|error| panic!("{source:?} {action}: {error:?}"));
                }
                "image" => {
                    core.edit_image(view, expected, viem_core::document::ImageEditIntent::Insert {
                        range, text: "alt".into(), destination: "pic.png".into(),
                        width: None,
                        height: None,
                    }).unwrap_or_else(|error| panic!("{source:?} {action}: {error:?}"));
                }
                text => {
                    core.handle(view, CoreEvent::Input(InputEvent::text(text)))
                        .unwrap_or_else(|error| panic!("{source:?} {action}: {error:?}"));
                }
            }
            assert_ne!(core.document().source_bytes(), source.as_bytes(), "{source:?} {action}");
            reopens_as_displayed(&core, &format!("{source:?} {action}"));
            core.handle(view, CoreEvent::Input(InputEvent::Key(viem_core::command::Key::Escape))).unwrap();
            core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
            assert_eq!(core.document().source_bytes(), source.as_bytes(), "{source:?} {action}");
        }
    }
}


fn author_inline_at_empty_caret(
    core: &mut Core<MockTextMeasurementProvider>,
    view: viem_core::ViewId,
    action: &str,
) -> Result<&'static str, viem_core::CoreError> {
    use viem_core::document::{ImageEditIntent, LinkEditIntent, SemanticInlineStyle, StyleNamespace, StyleProperty};
    let expected = core.list_selection_identity(view)?;
    let range = expected.range();
    assert!(range.is_empty());
    match action {
        "plain" => {}
        "link" => {
            core.edit_link(view, expected, LinkEditIntent::Insert {
                range, text: "word".into(), destination: "target.md".into(),
            })?;
            return Ok("word");
        }
        "image" | "sized image" => {
            core.edit_image(view, expected, ImageEditIntent::Insert {
                range, text: "alt".into(), destination: "picture.png".into(),
                width: (action == "sized image").then_some(320),
                height: (action == "sized image").then_some(180),
            })?;
            return Ok("\u{fffc}");
        }
        "bold" | "italic" => {
            core.handle(view, CoreEvent::SetSelectionSemanticStyle {
                expected,
                style: if action == "bold" { SemanticInlineStyle::Strong } else { SemanticInlineStyle::Emphasis },
                enabled: true,
            })?;
        }
        "code" => {
            core.handle(view, CoreEvent::AssignNamedStyle {
                expected,
                style_sheet_revision: core.document().projection().style_sheet().revision,
                namespace: StyleNamespace::Character,
                style: "Code".into(),
            })?;
        }
        "underline" | "superscript" | "subscript" => {
            core.handle(view, CoreEvent::SetInlineProperty {
                expected,
                property: match action {
                    "underline" => StyleProperty::CharacterUnderline,
                    "superscript" => StyleProperty::CharacterSuperscript,
                    _ => StyleProperty::CharacterSubscript,
                },
                enabled: true,
            })?;
        }
        _ => unreachable!(),
    }
    core.handle(view, CoreEvent::Input(InputEvent::text("word")))?;
    Ok("word")
}


fn verify_inline_authoring(document: &Document, at: usize, action: &str) {
    use viem_core::document::{FontSlant, SemanticInlineStyle, StyleApplication};
    if matches!(action, "plain" | "link" | "image" | "sized image") {
        return;
    }
    for offset in at..at + "word".len() {
        let style = viem_core::layout::DocumentLayoutStyles::character_at(
            document.projection(), offset, false,
        ).unwrap();
        let applied = match action {
            "bold" => style.bold,
            "italic" => style.slant == FontSlant::Italic,
            "underline" => style.underline,
            "superscript" => style.superscript && !style.subscript,
            "subscript" => style.subscript && !style.superscript,
            "code" => document.projection().style_spans().iter().any(|span| {
                span.range.contains(&offset) && (span.application == StyleApplication::Named("Code".into())
                    || span.application == StyleApplication::Semantic(SemanticInlineStyle::Code))
            }),
            _ => unreachable!(),
        };
        assert!(applied, "{action} absent at {offset}: {:?}", String::from_utf8_lossy(&document.source_bytes()));
    }
}

#[test]
fn inline_authoring_in_empty_paragraphs_keeps_neighbors_and_exact_history() {
    let mut failures = Vec::new();
    for source in [
        "## Heading\n\n\n\nparagraph",
        "Heading\n-------\n\n\n\nparagraph",
        "> ## Heading\n>\n>\n>\n> paragraph",
        "- first\n\n  \n\n  \n\n  paragraph",
        "## \n\nparagraph",
        "- \n\nparagraph",
        "\n\n## Heading",
        "paragraph\n\n",
        "- Item\n\n<span></span>\n",
        "<span id='keep'></span>\n\nnext",
        "before\n\n<span></span>\n\nparagraph",
        "> before\n>\n> <span></span>\n>\n> paragraph",
        "- first\n\n  <span></span>\n\n  paragraph",
    ] {
        let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let empties = document.projection().blocks().iter()
            .filter(|block| block.range.is_empty()).map(|block| block.range.start).collect::<Vec<_>>();
        assert!(!empties.is_empty(), "{source:?} has no empty paragraph");
        for at in empties {
            for action in ["plain", "link", "image", "sized image", "bold", "italic", "code", "underline", "superscript", "subscript"] {
                let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
                let mut expected_text = document.owned_text();
                let mut core = Core::new(document);
                let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
                core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
                core.handle(view, CoreEvent::PlaceCursor {
                    document_revision: core.document().revision(), text_offset: at,
                    affinity: BoundaryAffinity::Downstream, extend_selection: false,
                }).unwrap();
                let inserted = match author_inline_at_empty_caret(&mut core, view, action) {
                    Ok(inserted) => inserted,
                    Err(error) => {
                        failures.push(format!("{source:?} at {at}, {action}: {error:?}"));
                        continue;
                    }
                };
                expected_text.insert_str(at, inserted);
                assert_eq!(core.document().owned_text(), expected_text, "{source:?}, {action}");
                verify_inline_authoring(core.document(), at, action);
                reopens_as_displayed(&core, &format!("{source:?}, {action}"));
                core.handle(view, CoreEvent::Input(InputEvent::Key(viem_core::command::Key::Escape))).unwrap();
                let saved = core.document().source_bytes();
                core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
                assert_eq!(core.document().source_bytes(), source.as_bytes(), "{source:?}, {action}");
                core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo)).unwrap();
                assert_eq!(core.document().source_bytes(), saved, "{source:?}, {action}");
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn inline_authoring_after_opening_a_heading_boundary_keeps_exact_history() {
    let mut failures = Vec::new();
    for source in ["## Heading\n\nparagraph", "Heading\n-------\n\nparagraph", "> ## Heading\n>\n> paragraph"] {
        for action in ["plain", "link", "image", "sized image", "bold", "italic", "code", "underline", "superscript", "subscript"] {
            let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            let mut core = Core::new(document);
            let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
            core.handle(view, CoreEvent::Input(InputEvent::key('o'))).unwrap();
            let at = core.command_state(view).unwrap().cursor();
            assert!(core.document().projection().blocks().iter().any(|block| block.range == (at..at)));
            let opened = core.document().source_bytes();
            let mut expected_text = core.document().owned_text();
            let inserted = match author_inline_at_empty_caret(&mut core, view, action) {
                Ok(inserted) => inserted,
                Err(error) => {
                    failures.push(format!("{source:?}, {action}: {error:?}"));
                    continue;
                }
            };
            expected_text.insert_str(at, inserted);
            assert_eq!(core.document().owned_text(), expected_text, "{source:?}, {action}");
            verify_inline_authoring(core.document(), at, action);
            reopens_as_displayed(&core, &format!("{source:?}, {action}"));
            core.handle(view, CoreEvent::Input(InputEvent::Key(viem_core::command::Key::Escape))).unwrap();
            let saved = core.document().source_bytes();
            core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
            let native_object = matches!(action, "link" | "image" | "sized image");
            if native_object {
                // Native object authoring is a standalone transaction; the
                // preceding open-line insertion remains its own undo unit.
                assert_eq!(core.document().source_bytes(), opened, "{source:?}, {action}");
                core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
            }
            assert_eq!(core.document().source_bytes(), source.as_bytes(), "{source:?}, {action}");
            core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo)).unwrap();
            if native_object {
                assert_eq!(core.document().source_bytes(), opened, "{source:?}, {action}");
                core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo)).unwrap();
            }
            assert_eq!(core.document().source_bytes(), saved, "{source:?}, {action}");
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}


#[test]
fn inline_authoring_in_quoted_empty_markup_preserves_source_outside_the_insertion() {
    let source = "> before\n>\n> <span></span>\n>\n> paragraph";
    for action in ["plain", "bold", "italic", "code", "underline", "superscript", "subscript"] {
        let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
        core.handle(view, CoreEvent::PlaceCursor {
            document_revision: core.document().revision(), text_offset: 7,
            affinity: BoundaryAffinity::Downstream, extend_selection: false,
        }).unwrap();
        author_inline_at_empty_caret(&mut core, view, action)
            .unwrap_or_else(|error| panic!("{action}: {error:?}"));
        let saved = core.document().source_bytes();
        assert!(saved.starts_with(b"> before\n>\n> "), "{action}: {:?}", String::from_utf8_lossy(&saved));
        assert!(saved.ends_with(b"<span></span>\n>\n> paragraph"), "{action}: {:?}", String::from_utf8_lossy(&saved));
        verify_inline_authoring(core.document(), 7, action);
        let fresh = Document::from_bytes(saved, Encoding::Utf8, Format::Markdown).unwrap();
        verify_inline_authoring(&fresh, 7, action);
    }
}

#[test]
fn empty_inline_markup_keeps_block_insertions_at_the_paragraph_body() {
    let mut failures = Vec::new();
    use viem_core::command::Key;
    use viem_core::document::{StyleNamespace, TableEditIntent};
    for (prefix, suffix) in [
        ("- Item\n\n", "\n"), ("", "\n\nnext"), ("a\n\n", "\n\nb"),
        ("# ", "\n"), ("- ", "\n"), ("1. ", "\n"), ("- item\n\n  ", "\n"),
        ("> ", "\n"), ("- [ ] ", "\n"),
    ] {
        for action in ["Comment", "Shift-Enter", "Table", "Headerless", "Code Block"] {
            let hidden = "<span id='keep'></span>";
            let source = format!("{prefix}{hidden}{suffix}");
            let context = format!("{action} in {source:?}");
            let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
            let at = document.projection().blocks().iter().find(|b| b.range.is_empty()).unwrap().range.start;
            let mut core = Core::new(document);
            let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
            core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
            core.handle(view, CoreEvent::PlaceCursor {
                document_revision: core.document().revision(), text_offset: at,
                affinity: BoundaryAffinity::Downstream, extend_selection: false,
            }).unwrap();
            let expected = core.list_selection_identity(view).unwrap();
            let event = match action {
                "Shift-Enter" => CoreEvent::Input(InputEvent::Key(Key::ShiftEnter)),
                "Table" | "Headerless" => CoreEvent::TableEdit {
                    document: core.document().id(),
                    revision: core.document().revision(),
                    intent: if action == "Table" {
                        TableEditIntent::Insert { range: at..at, columns: 2, body_rows: 1 }
                    } else {
                        TableEditIntent::InsertHeaderless { range: at..at, columns: 2, body_rows: 1 }
                    },
                },
                _ => CoreEvent::AssignNamedStyle {
                    expected, style_sheet_revision: core.document().projection().style_sheet().revision,
                    namespace: if action == "Comment" { StyleNamespace::Character } else { StyleNamespace::Block },
                    style: action.into(),
                },
            };
            if let Err(err) = core.handle_with_layout(view, event) {
                failures.push(format!("{context}: {err:?}"));
                continue;
            }
            let caret = core.command_state(view).unwrap().cursor();
            let saved = core.document().source_bytes();
            let raw = std::str::from_utf8(&saved).unwrap();
            assert_eq!(raw.matches(hidden).count(), 1, "{context}: {raw:?}");
            match action {
                "Comment" => {
                    assert!(core.document().owned_text()[at..].starts_with("<!--  -->"), "{context}");
                    assert_eq!(caret, at + 5, "{context}");
                }
                "Shift-Enter" => assert_eq!(caret, at + 1, "{context}"),
                "Code Block" => {
                    if caret != at { failures.push(format!("{context}: {raw:?} caret {caret} expected {at}")); }
                    assert!(core.document().projection().blocks().iter().any(|b|
                        b.range == (at..at) && b.style.0 == "Code Block"), "{context}: {raw:?}");
                }
                _ => {
                    let table = &core.document().projection().tables()[0];
                    assert_eq!(caret, table.rows[0].cells[0].range.start, "{context}");
                    assert_eq!(table.html.is_some(), action == "Headerless");
                }
            }
            reopens_as_displayed(&core, &context);
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape))).unwrap();
            core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
            assert_eq!(core.document().source_bytes(), source.as_bytes(), "{context}");
            core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo)).unwrap();
            assert_eq!(core.document().source_bytes(), saved, "{context}");
            if action == "Code Block" {
                if core.command_state(view).unwrap().mode() == viem_core::command::Mode::Normal {
                    core.handle(view, CoreEvent::Input(InputEvent::key('i'))).unwrap();
                }
                core.handle(view, CoreEvent::Input(InputEvent::text("X"))).unwrap();
                let code = core.document().projection().blocks().iter().find(|b| b.style.0 == "Code Block").unwrap();
                assert_eq!(&core.document().owned_text()[code.range.clone()], "X", "{context}");
                reopens_as_displayed(&core, &context);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn code_assignment_cannot_erase_an_empty_element_inside_visible_text() {
    use viem_core::document::{ModelRequest, StyleNamespace};
    let source = "one<span id='here'></span>two";
    let doc = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let request = ModelRequest::AssignNamedStyle {
        document: doc.id(), revision: doc.revision(), range: 0..0,
        namespace: StyleNamespace::Block, style: "Code Block".into(),
    };
    assert!(doc.prepare_model_request(request).is_err());
    assert_eq!(doc.source_bytes(), source.as_bytes());
    assert!(!doc.history_status().can_undo);
}

#[test]
fn list_paragraph_insert_reuses_the_retained_empty_body() {
    use viem_core::command::Key;
    for prefix in ["- ", "1. ", "- [ ] ", "- item\n\n  "] {
        let source = format!("{prefix}<span id='keep'></span>\n");
        let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        for key in [Key::Char('G'), Key::Char('i'), Key::AltEnter] {
            core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key)))
                .unwrap_or_else(|err| panic!("{source:?} {key:?}: {err:?}"));
        }
        let saved = String::from_utf8(core.document().source_bytes()).unwrap();
        assert!(saved.ends_with("<span id='keep'></span>\n"), "{saved:?}");
        assert_eq!(saved.matches("<span").count(), 2, "{saved:?}");
        reopens_as_displayed(&core, &source);
        core.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}
