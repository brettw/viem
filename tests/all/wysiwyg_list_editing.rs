use viem_core::command::{CommandStatus, InputEvent, Key};
use viem_core::document::{BoundaryAffinity, Encoding, Format};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, Document, ViewId};

fn keys(core: &mut Core<MockTextMeasurementProvider>, view: ViewId, input: &str) {
    for key in input.chars() {
        let output = core
            .handle(view, CoreEvent::Input(InputEvent::Key(Key::Char(key))))
            .unwrap();
        assert!(
            matches!(
                output.command.unwrap().status,
                CommandStatus::Complete | CommandStatus::Pending
            ),
            "{key:?}"
        );
    }
}

fn fixtures() -> [(Format, &'static str); 2] {
    [
        (
            Format::Markdown,
            "- First words continue onto several wrapped rows with more prose.\n- Second item.",
        ),
        (
            Format::Markdown,
            "9) First words continue onto several wrapped rows with more prose.\n1) Second item.",
        ),
    ]
}

#[test]
fn start_end_and_counted_edits_address_list_body_only() {
    for (format, source) in fixtures() {
        let doc = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        assert_eq!(
            doc.owned_text(),
            "First words continue onto several wrapped rows with more prose.\nSecond item."
        );
        let mut core = Core::new(doc);
        let view = core.add_view(MockTextMeasurementProvider::new(), 900., 600.);
        keys(&mut core, view, "0");
        assert_eq!(core.command_state(view).unwrap().cursor(), 0);
        keys(&mut core, view, "2x");
        assert!(
            core.document().owned_text().starts_with("rst words"),
            "{format:?}"
        );
        keys(&mut core, view, "u$");
        let expected = core.document().owned_text().find('\n').unwrap();
        assert_eq!(
            core.command_state(view)
                .unwrap()
                .visual_position()
                .unwrap()
                .text_offset,
            expected
        );
        assert_eq!(core.command_state(view).unwrap().cursor(), expected - 1);
        keys(&mut core, view, "x");
        assert!(core
            .document()
            .owned_text()
            .starts_with("First words continue onto several wrapped rows with more prose\n"));
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn wrapped_list_end_targets_final_letter_and_append_stays_before_wrap_space() {
    for (format, source) in fixtures() {
        let doc = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        let mut core = Core::new(doc);
        let view = core.add_view(MockTextMeasurementProvider::new(), 165., 800.);
        let before = core.document().owned_text();
        let row = &core.layout(view).unwrap().snapshot().unwrap().rows[0];
        assert!(row.wraps_to_next);
        let content_end = row.text_range.start
            + before[row.text_range.clone()]
                .trim_end_matches([' ', '\t'])
                .len();
        keys(&mut core, view, "$$");
        let state = core.command_state(view).unwrap();
        assert_eq!(
            state.visual_position().unwrap().text_offset,
            content_end,
            "{format:?}"
        );
        assert_eq!(state.boundary_affinity(), BoundaryAffinity::Upstream);
        assert!(!before[state.cursor()..]
            .chars()
            .next()
            .unwrap()
            .is_whitespace());
        keys(&mut core, view, "A");
        core.handle(view, CoreEvent::Input(InputEvent::text("XYZ")))
            .unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        let mut expected = before.clone();
        expected.insert_str(content_end, "XYZ");
        assert_eq!(core.document().owned_text(), expected, "{format:?}");
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

#[test]
fn wrapped_list_operators_and_registers_contain_body_text_only() {
    for (format, source) in fixtures() {
        let doc = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        let mut core = Core::new(doc);
        let view = core.add_view(MockTextMeasurementProvider::new(), 165., 800.);
        let before = core.document().owned_text();
        let row = &core.layout(view).unwrap().snapshot().unwrap().rows[0];
        let end = row.text_range.start
            + before[row.text_range.clone()]
                .trim_end_matches([' ', '\t'])
                .len();
        keys(&mut core, view, "\"ay$");
        assert_eq!(
            core.command_state(view)
                .unwrap()
                .register('a')
                .unwrap()
                .text,
            before[..end],
            "{format:?}"
        );
        keys(&mut core, view, "0d$");
        let remaining = &before[end..];
        let expected = { remaining.to_owned() };
        assert_eq!(core.document().owned_text(), expected, "{format:?}");
        assert!(!core
            .document()
            .projection()
            .list_structure()
            .lists
            .is_empty());
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        let second = &core.layout(view).unwrap().snapshot().unwrap().rows[1];
        let end = second.text_range.start
            + before[second.text_range.clone()]
                .trim_end_matches([' ', '\t'])
                .len();
        keys(&mut core, view, "02$");
        assert_eq!(
            core.command_state(view)
                .unwrap()
                .visual_position()
                .unwrap()
                .text_offset,
            end,
            "{format:?}"
        );
    }
}

#[test]
fn unicode_list_body_end_deletes_one_whole_grapheme() {
    for (format, source) in [(Format::Markdown, "- café 👩🏽‍💻")] {
        let doc = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        let mut core = Core::new(doc);
        let view = core.add_view(MockTextMeasurementProvider::new(), 900., 600.);
        keys(&mut core, view, "$x");
        assert_eq!(core.document().owned_text(), { "café " });

        assert_eq!(
            core.command_state(view)
                .unwrap()
                .register('"')
                .unwrap()
                .text,
            "👩🏽‍💻"
        );
        keys(&mut core, view, "u0x");
        assert_eq!(core.document().owned_text(), "afé 👩🏽‍💻");
        keys(&mut core, view, "u");
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

fn assert_list_reopens(document: &Document) {
    use std::collections::HashMap;
    let shape = |document: &Document| {
        let mut owners = HashMap::new();
        document
            .projection()
            .blocks()
            .iter()
            .map(|block| {
                let path = block
                    .containers
                    .iter()
                    .map(|member| {
                        let next = owners.len();
                        let owner = *owners.entry(member.container.id).or_insert(next);
                        (
                            owner,
                            member.container.kind,
                            member.starts_here,
                            member.ends_here,
                        )
                    })
                    .collect::<Vec<_>>();
                (
                    block.range.clone(),
                    block.kind.clone(),
                    block.style.clone(),
                    block.list_loose,
                    path,
                )
            })
            .collect::<Vec<_>>()
    };
    let reopened = Document::from_bytes_with_file_format(
        document.source_bytes(),
        document.encoding(),
        document.format(),
        document.file_format(),
    )
    .unwrap();
    assert_eq!(document.owned_text(), reopened.owned_text());
    assert_eq!(shape(document), shape(&reopened));
}

#[test]
fn surplus_empty_paragraphs_keep_their_list_item_ownership() {
    use viem_core::document::BlockKind;
    for source in [
        "- a\n\n\n\n- b",
        "1. a\n\n\n\n2. b\n3. c",
        "> - a\n>\n>\n>\n> - b",
    ] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let blocks = document.projection().blocks();
        let empty = blocks.iter().find(|block| block.range.is_empty()).unwrap();
        if source.starts_with('>') {
            assert!(matches!(
                empty.kind,
                BlockKind::ListItem {
                    item_start: false,
                    ..
                }
            ));
        } else {
            assert_eq!(empty.kind, BlockKind::Paragraph);
        }
        let lists = document.projection().list_structure().lists;
        assert_eq!(lists.len(), 1, "{source:?}");
        assert_eq!(lists[0].items[0].paragraph_ids, [blocks[0].id, empty.id]);
        assert_eq!(document.source_bytes(), source.as_bytes());
    }
    for source in [
        "- a\n\n\n\n+ b",
        "- a\n\n&nbsp;\n\n- b",
        "- a\n\nprose\n\n- b",
    ] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        assert_eq!(
            document.projection().list_structure().lists.len(),
            2,
            "{source:?}"
        );
    }
}

#[test]
fn insert_tab_crosses_owned_empty_paragraphs_and_keeps_undo() {
    use viem_core::document::HistoryNavigationRequest;
    for source in [
        "- a\n\n\n\n- b",
        "- a\n- b\n\n\n\n- c",
        "1. a\n\n\n\n2. b\n3. c",
        "- parent\n  - a\n\n\n\n  - b",
        "- parent\n\n  8. a\n\n\n\n  9. b",
        "> - a\n>\n>\n>\n> - b",
    ] {
        let mut core = Core::new(
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap(),
        );
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        let at = core.document().owned_text().find('b').unwrap();
        keys(&mut core, view, "i");
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: at,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        assert!(
            core.document().list_indent_capabilities(at..at).0,
            "{source:?}"
        );
        let before = core.document().owned_text();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Tab)))
            .unwrap_or_else(|error| panic!("{source:?}: {error:?}"));
        let nested = core.document().source_bytes();
        assert_ne!(nested, source.as_bytes(), "{source:?}");
        assert_eq!(core.document().owned_text(), before);
        assert!(core
            .document()
            .projection()
            .blocks()
            .iter()
            .any(|block| block.range.is_empty()));
        assert_list_reopens(core.document());
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), nested);
        keys(&mut core, view, "i");
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: at,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: false,
            },
        )
        .unwrap();
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::BackTab)))
            .unwrap_or_else(|error| panic!("{source:?}: {error:?}"));
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document().owned_text(), before);
        assert_eq!(
            core.document().source_bytes(),
            source.as_bytes(),
            "{source:?}"
        );
        assert_list_reopens(core.document());
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), nested);
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), nested);
    }
}

#[test]
fn deleting_a_list_row_preserves_an_unselected_empty_edge_paragraph() {
    use viem_core::document::{BlockKind, HistoryNavigationRequest};
    for (source, expected) in [
        ("1. a\n\n\n\n2. b\n3. c", "\n\n1. b\n2. c"),
        ("- a\n\n\n\n- b\n- c", "\n\n- b\n- c"),
    ] {
        let mut core = Core::new(
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap(),
        );
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        let empty_id = core
            .document()
            .projection()
            .blocks()
            .iter()
            .find(|block| block.range.is_empty())
            .unwrap()
            .id;
        keys(&mut core, view, "\"add");
        assert_eq!(core.document().owned_text(), "\nb\nc");
        assert_eq!(core.document().source_bytes(), expected.as_bytes());
        let first = &core.document().projection().blocks()[0];
        assert!(first.range.is_empty());
        assert_eq!(first.kind, BlockKind::Paragraph);
        assert_eq!(first.id, empty_id);
        assert_eq!(
            core.command_state(view)
                .unwrap()
                .register('a')
                .unwrap()
                .text,
            "a\n"
        );
        assert_list_reopens(core.document());
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), expected.as_bytes());
        keys(&mut core, view, "ggdd");
        assert_eq!(core.document().owned_text(), "b\nc");
        assert_list_reopens(core.document());
    }
}

#[test]
fn deleting_a_list_row_after_an_implicit_boundary_retains_the_following_empty() {
    use viem_core::document::{FileFormat, HistoryNavigationRequest};
    for (source, expected) in [
        (
            "- parent\n  1. a\n\n\n\n  2. b\n  3. c",
            "- parent\n\n\n\n  1. b\n  2. c",
        ),
        ("- before\n- a\n\n\n\n- b", "- before\n\n\n\n- b"),
        ("- before\n- a\n\n\n\n\n\n- b", "- before\n\n\n\n\n\n- b"),
        ("before\n\n1. a\n\n\n\n2. b", "before\n\n\n\n1. b"),
    ] {
        for (encoding, file_format) in [
            (Encoding::Utf8, FileFormat::Unix),
            (Encoding::Utf8, FileFormat::Dos),
            (Encoding::Utf16Le, FileFormat::Dos),
        ] {
            let encode = |text: &str| {
                let ending = if file_format == FileFormat::Dos {
                    "\r\n"
                } else {
                    "\n"
                };
                let text = text.replace('\n', ending);
                match encoding {
                    Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                    _ => text.into_bytes(),
                }
            };
            let source = encode(source);
            let expected = encode(expected);
            let mut core = Core::new(
                Document::from_bytes_with_file_format(
                    source.clone(),
                    encoding,
                    Format::Markdown,
                    file_format,
                )
                .unwrap(),
            );
            let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
            let at = core.document().owned_text().find("\na\n").unwrap() + 1;
            let before = core.document().owned_text();
            let text = format!("{}{}", &before[..at], &before[at + 2..]);
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: core.document().revision(),
                    text_offset: at,
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: false,
                },
            )
            .unwrap();
            keys(&mut core, view, "\"add");
            assert_eq!(core.document().owned_text(), text, "{encoding:?} {file_format:?}");
            assert_eq!(
                core.document().source_bytes(),
                expected,
                "{encoding:?} {file_format:?}"
            );
            assert_eq!(
                core.command_state(view)
                    .unwrap()
                    .register('a')
                    .unwrap()
                    .text,
                "a\n"
            );
            assert_list_reopens(core.document());
            core.handle(
                view,
                CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
            )
            .unwrap();
            assert_eq!(core.document().source_bytes(), source);
            core.handle(
                view,
                CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
            )
            .unwrap();
            assert_eq!(core.document().source_bytes(), expected);
        }
    }
}

#[test]
fn numbered_items_with_empty_continuations_survive_marker_width_changes() {
    use viem_core::document::HistoryNavigationRequest;
    for (source, expected, opening) in [
        ("9. a\n10. b\n\n\n\n11. c", "9. b\n\n\n\n10. c", false),
        (
            "9. a\n9. b\n\n\n\n9. c",
            "9. a\n10. x\n11. b\n\n\n\n12. c",
            true,
        ),
    ] {
        let mut core = Core::new(
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap(),
        );
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        if opening {
            keys(&mut core, view, "ox");
            core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
                .unwrap();
        } else {
            keys(&mut core, view, "dd");
        }
        assert_eq!(core.document().source_bytes(), expected.as_bytes());
        assert_list_reopens(core.document());
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        core.handle(
            view,
            CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
        )
        .unwrap();
        assert_eq!(core.document().source_bytes(), expected.as_bytes());
    }
}

#[test]
fn list_owned_separators_after_empty_items_do_not_split_numbered_runs() {
    use viem_core::document::{BlockKind, ContainerKind};
    let source = "8. first\n\n   <span></span>\n9. \n\n\n\n10. last\n11. tail";
    let document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let gap = document
        .projection()
        .blocks()
        .iter()
        .find(|block| {
            block.kind == BlockKind::Paragraph
                && block.range.is_empty()
                && block
                    .containers
                    .iter()
                    .any(|member| matches!(member.container.kind, ContainerKind::List { .. }))
                && !block
                    .containers
                    .iter()
                    .any(|member| member.container.kind == ContainerKind::ListItem)
        })
        .unwrap();
    let structure = document.projection().list_structure();
    assert_eq!(structure.lists.len(), 1);
    assert_eq!(
        structure.lists[0]
            .items
            .iter()
            .map(|item| item.ordinal)
            .collect::<Vec<_>>(),
        [8, 9, 10, 11]
    );
    assert!(structure.lists[0]
        .items
        .iter()
        .all(|item| !item.paragraph_ids.contains(&gap.id)));
    assert_eq!(document.source_bytes(), source.as_bytes());
}

fn encoded_list_fixture(
    text: &str,
    encoding: Encoding,
    file_format: viem_core::document::FileFormat,
) -> Vec<u8> {
    let text = text.replace(
        '\n',
        if file_format == viem_core::document::FileFormat::Dos {
            "\r\n"
        } else {
            "\n"
        },
    );
    match encoding {
        Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        _ => text.into_bytes(),
    }
}

#[test]
fn emptying_list_body_after_prose_preserves_the_implicit_paragraph_boundary() {
    use viem_core::document::{FileFormat, HistoryNavigationRequest};
    for (source, expected) in [
        ("text\n1. list after text", "text\n\n1. "),
        ("text\n- list right after text", "text\n\n- "),
    ] {
        for command in ["D", "dip", "d}", "v$d"] {
            for (encoding, file_format) in [
                (Encoding::Utf8, FileFormat::Unix),
                (Encoding::Utf8, FileFormat::Dos),
                (Encoding::Utf16Le, FileFormat::Dos),
            ] {
                let original = encoded_list_fixture(source, encoding, file_format);
                let expected = encoded_list_fixture(expected, encoding, file_format);
                let mut core = Core::new(
                    Document::from_bytes_with_file_format(
                        original.clone(),
                        encoding,
                        Format::Markdown,
                        file_format,
                    )
                    .unwrap(),
                );
                let view = core.add_view(MockTextMeasurementProvider::new(), 600., 2000.);
                core.handle(
                    view,
                    CoreEvent::PlaceCursor {
                        document_revision: core.document().revision(),
                        text_offset: 5,
                        affinity: BoundaryAffinity::Downstream,
                        extend_selection: false,
                    },
                )
                .unwrap();
                keys(&mut core, view, command);
                assert_eq!(
                    core.document().owned_text(),
                    "text\n",
                    "{source:?} {command} {encoding:?} {file_format:?}"
                );
                assert_eq!(
                    core.document().source_bytes(),
                    expected,
                    "{source:?} {command} {encoding:?} {file_format:?}"
                );
                assert_list_reopens(core.document());
                core.handle(
                    view,
                    CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
                )
                .unwrap();
                assert_eq!(core.document().source_bytes(), original);
                assert_list_reopens(core.document());
                core.handle(
                    view,
                    CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
                )
                .unwrap();
                assert_eq!(core.document().source_bytes(), expected);
                assert_list_reopens(core.document());
            }
        }
    }
}

#[test]
fn selected_list_body_deletion_after_prose_reopens_in_both_directions() {
    use viem_core::document::{FileFormat, HistoryNavigationRequest};
    for (source, expected) in [
        ("text\n1. list after text", "text\n\n1. "),
        ("text\n- list right after text", "text\n\n- "),
    ] {
        for key in [Key::Backspace, Key::Delete] {
            for reverse in [false, true] {
                for (encoding, file_format) in [
                    (Encoding::Utf8, FileFormat::Unix),
                    (Encoding::Utf8, FileFormat::Dos),
                    (Encoding::Utf16Le, FileFormat::Dos),
                ] {
                    let original = encoded_list_fixture(source, encoding, file_format);
                    let expected = encoded_list_fixture(expected, encoding, file_format);
                    let mut core = Core::new(
                        Document::from_bytes_with_file_format(
                            original.clone(),
                            encoding,
                            Format::Markdown,
                            file_format,
                        )
                        .unwrap(),
                    );
                    let view = core.add_view(MockTextMeasurementProvider::new(), 600., 2000.);
                    let end = core.document().text_len();
                    let (anchor, caret) = if reverse { (end, 5) } else { (5, end) };
                    core.handle(
                        view,
                        CoreEvent::BeginPointerGesture {
                            document_revision: core.document().revision(),
                            text_offset: anchor,
                            affinity: BoundaryAffinity::Downstream,
                        },
                    )
                    .unwrap();
                    core.handle(
                        view,
                        CoreEvent::PlaceCursor {
                            document_revision: core.document().revision(),
                            text_offset: caret,
                            affinity: BoundaryAffinity::Downstream,
                            extend_selection: true,
                        },
                    )
                    .unwrap();
                    core.handle(view, CoreEvent::Input(InputEvent::Key(key)))
                        .unwrap();
                    assert_eq!(
                        core.document().owned_text(),
                        "text\n",
                        "{source:?} {key:?} reverse={reverse} {encoding:?} {file_format:?}"
                    );
                    assert_eq!(
                        core.document().source_bytes(),
                        expected,
                        "{source:?} {key:?} reverse={reverse} {encoding:?} {file_format:?}"
                    );
                    assert_list_reopens(core.document());
                    core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
                        .unwrap();
                    core.handle(
                        view,
                        CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
                    )
                    .unwrap();
                    assert_eq!(core.document().source_bytes(), original);
                    assert_list_reopens(core.document());
                    core.handle(
                        view,
                        CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
                    )
                    .unwrap();
                    assert_eq!(core.document().source_bytes(), expected);
                    assert_list_reopens(core.document());
                }
            }
        }
    }
}

#[test]
fn empty_list_boundary_repair_keeps_unrelated_suffix_work_bounded() {
    use viem_core::command::CommandInterpreter;
    use viem_core::document::measure_document_work;
    let mut decoded_work = None;
    for paragraphs in [100, 5000] {
        let suffix = "unrelated paragraph stays byte identical.\n\n".repeat(paragraphs);
        let original = format!("text\n- body\n\n{suffix}");
        let expected = format!("text\n\n- \n\n{suffix}");
        let mut document = Document::from_bytes(
            original.as_bytes().to_vec(),
            Encoding::Utf8,
            Format::Markdown,
        )
        .unwrap();
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, 5));
        let (result, work) =
            measure_document_work(|| commands.handle(&mut document, InputEvent::key('D')));
        assert!(matches!(result.unwrap().status, CommandStatus::Complete));
        assert_eq!(work.full_projection_candidates, 0, "{paragraphs}: {work:?}");
        assert_eq!(
            work.source_full_materializations, 0,
            "{paragraphs}: {work:?}"
        );
        assert_eq!(
            work.formatted_full_materialized_bytes, 0,
            "{paragraphs}: {work:?}"
        );
        assert_eq!(
            work.formatted_compatibility_materialized_bytes, 0,
            "{paragraphs}: {work:?}"
        );
        assert!(work.source_decoded_bytes < 4096, "{paragraphs}: {work:?}");
        assert!(
            work.projection_persistent_nodes_copied < 256,
            "{paragraphs}: {work:?}"
        );
        if let Some(before) = decoded_work {
            assert_eq!(
                work.source_decoded_bytes, before,
                "unrelated suffix must not widen decoding"
            );
        }
        decoded_work = Some(work.source_decoded_bytes);
        assert_eq!(document.source_bytes(), expected.as_bytes());
        assert_list_reopens(&document);
        commands
            .handle(&mut document, InputEvent::key('u'))
            .unwrap();
        assert_eq!(document.source_bytes(), original.as_bytes());
        commands
            .handle(&mut document, InputEvent::Key(Key::Ctrl('r')))
            .unwrap();
        assert_eq!(document.source_bytes(), expected.as_bytes());
        assert_list_reopens(&document);
    }
}

#[test]
fn enter_on_empty_items_leaves_one_level_at_a_time() {
    use crate::support::{assert_exact_undo_redo, assert_reopens_as_displayed, Editor};
    // Each Enter on the empty item: a nested item lifts one level, a top-level
    // item leaves its list, and a quoted paragraph then leaves its quote.
    for (source, steps) in [
        (
            "- a\n  - b\n  - \n\nafter",
            [
                "- a\n  - b\n- \n\nafter",
                "- a\n  - b\n\n<span></span>\n\nafter",
                "- a\n  - b\n\n<span></span>\n\n\n\nafter",
            ],
        ),
        (
            "- a\n  - b\n    - c\n    - \n\nafter",
            [
                "- a\n  - b\n    - c\n  - \n\nafter",
                "- a\n  - b\n    - c\n- \n\nafter",
                "- a\n  - b\n    - c\n\n<span></span>\n\nafter",
            ],
        ),
        (
            "1. a\n   1. b\n   2. \n2. d",
            [
                "1. a\n   1. b\n2. \n3. d",
                "1. a\n   1. b\n\n<span></span>\n\n1. d",
                "1. a\n   1. b\n\n<span></span>\n\n\n\n1. d",
            ],
        ),
        (
            "> - a\n>   - b\n>   - ",
            [
                "> - a\n>   - b\n> - ",
                "> - a\n>   - b\n\n> <span></span>",
                "> - a\n>   - b\n\n<span></span>",
            ],
        ),
    ] {
        let mut editor = Editor::open(source, Format::Markdown);
        editor.type_keys("i");
        let at = editor
            .document()
            .projection()
            .blocks()
            .iter()
            .find(|block| block.range.is_empty())
            .unwrap()
            .range
            .start;
        editor.place(at);
        let mut before = source.to_owned();
        for expected in steps {
            editor.key(Key::Enter);
            assert_eq!(editor.source(), expected, "{source:?}");
            assert_reopens_as_displayed(editor.document(), expected);
            assert_exact_undo_redo(&mut editor, &before, expected, expected);
            editor.type_keys("i");
            before = expected.to_owned();
        }
    }
}
