use viem_core::command::{CommandStatus, InputEvent, Key};
use viem_core::document::{BoundaryAffinity, Encoding, Format};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, Document};

#[test]
fn changing_the_last_word_of_a_link_after_a_cell_break_preserves_the_link() {
    let source = "| A | B |\n| - | - |\n| [x<br>&](<url>) | next |";
    let doc = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let at = doc.owned_text().find('&').unwrap();
    let mut core = Core::new(doc);
    let view = core.add_view(MockTextMeasurementProvider::new(), 600., 240.);
    core.handle_with_layout(view, CoreEvent::PlaceCursor {
        document_revision: core.document().revision(), text_offset: at,
        affinity: BoundaryAffinity::Downstream, extend_selection: false,
    }).unwrap();
    for input in [InputEvent::key('c'), InputEvent::key('w'), InputEvent::text(" | "), InputEvent::Key(Key::Escape)] {
        core.handle_with_layout(view, CoreEvent::Input(input)).unwrap();
    }
    let edited = core.document().source_bytes();
    let fresh = Document::from_bytes(edited.clone(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(fresh.owned_text(), "A\nB\nx\n | \nnext");
    assert_eq!(fresh.owned_text(), core.document().owned_text());
    assert_eq!(fresh.link_at(fresh.text_point(at + 1).unwrap()).unwrap().as_deref(), Some("url"));
    assert!(edited.starts_with(source[..source.find('&').unwrap()].as_bytes()));
    assert!(edited.ends_with(b"](<url>) | next |"));
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('u'))).unwrap();
    assert_eq!(core.document().source_bytes(), source.as_bytes());
}

#[test]
fn clearing_a_quoted_pipe_cell_places_its_caret_before_the_padding_as_on_reopen() {
    let source = "> | A | B |\r\n> | - | - |\r\n> | left | right |";
    let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let mut core = Core::new(document);
    let view = core.add_view(MockTextMeasurementProvider::new(), 600., 240.);
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('D'))).unwrap();
    let cleared = core.document().source_bytes();
    assert_eq!(cleared, source.replace(" A ", "  ").as_bytes());
    let mut reopened = Document::from_bytes(cleared, Encoding::Utf8, Format::Markdown).unwrap();
    let first = |doc: &Document| doc.projection().tables()[0].rows[0].cells[0].source_range.clone();
    assert_eq!(first(core.document()), first(&reopened));
    reopened.insert(0, "X").unwrap();
    for input in [InputEvent::key('i'), InputEvent::text("X"), InputEvent::Key(Key::Escape)] {
        core.handle_with_layout(view, CoreEvent::Input(input)).unwrap();
    }
    assert_eq!(core.document().source_bytes(), reopened.source_bytes());
    for _ in 0..2 {
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('u'))).unwrap();
    }
    assert_eq!(core.document().source_bytes(), source.as_bytes());
}

#[test]
fn editing_keys_preserve_table_edges_without_backend_errors() {
    for source in [
        "before\n\n| h | j |\n| - | - |\n| b | c |\n\nafter",
        "before\n\n> | h | j |\n> | - | - |\n> | b | c |\n\nafter",
        "before\n\n| h | j |\n| - | - |\n| b<br>c | d |\n\nafter",
    ] {
        for with_layout in [false, true] {
            for (backward, key) in [
                (false, Key::Delete),
                (true, Key::Backspace),
                (true, Key::Ctrl('w')),
                (true, Key::Ctrl('u')),
            ] {
                let document = Document::from_bytes(
                    source.as_bytes().to_vec(),
                    Encoding::Utf8,
                    Format::Markdown,
                )
                .unwrap();
                let at = if backward {
                    document.owned_text().find("after").unwrap()
                } else {
                    "before".len()
                };
                let mut core = Core::new(document);
                let view = core.add_view(MockTextMeasurementProvider::new(), 700., 500.);
                let send = |core: &mut Core<MockTextMeasurementProvider>, event| {
                    if with_layout {
                        core.handle_with_layout(view, event)
                    } else {
                        core.handle(view, event)
                    }
                };
                send(&mut core, CoreEvent::Input(InputEvent::key('i'))).unwrap();
                let revision = core.document().revision();
                send(
                    &mut core,
                    CoreEvent::PlaceCursor {
                        document_revision: revision,
                        text_offset: at,
                        affinity: BoundaryAffinity::Downstream,
                        extend_selection: false,
                    },
                )
                .unwrap();
                let history = core.document().history_status();
                for _ in 0..2 {
                    let output = send(&mut core, CoreEvent::Input(InputEvent::Key(key))).unwrap();
                    assert!(matches!(
                        output.command.unwrap().status,
                        CommandStatus::Complete
                    ));
                    assert_eq!(core.document().source_bytes(), source.as_bytes());
                    assert_eq!(core.document().revision(), revision);
                    assert_eq!(core.document().history_status(), history);
                    assert_eq!(core.command_state(view).unwrap().cursor(), at);
                }
            }
        }
    }
}

#[test]
fn insert_delete_motions_stop_at_cell_boundaries_but_delete_internal_breaks() {
    let source = "| h | j |\n| - | - |\n| b<br>c | d |";
    let document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let starts = document.projection().tables()[0]
        .rows
        .iter()
        .flat_map(|row| row.cells.iter().map(|cell| cell.range.start))
        .collect::<Vec<_>>();
    for at in starts {
        for key in [Key::Backspace, Key::Ctrl('w'), Key::Ctrl('u')] {
            let mut core = Core::new(
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                    .unwrap(),
            );
            let view = core.add_view(MockTextMeasurementProvider::new(), 700., 500.);
            core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('i')))
                .unwrap();
            let revision = core.document().revision();
            core.handle_with_layout(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: revision,
                    text_offset: at,
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: false,
                },
            )
            .unwrap();
            let output = core
                .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key)))
                .unwrap();
            assert!(matches!(
                output.command.unwrap().status,
                CommandStatus::Complete
            ));
            assert_eq!(core.document().source_bytes(), source.as_bytes());
            assert_eq!(core.document().revision(), revision);
        }
    }
    let at = document.owned_text().find('c').unwrap();
    let mut core = Core::new(document);
    let view = core.add_view(MockTextMeasurementProvider::new(), 700., 500.);
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('i')))
        .unwrap();
    let revision = core.document().revision();
    core.handle_with_layout(
        view,
        CoreEvent::PlaceCursor {
            document_revision: revision,
            text_offset: at,
            affinity: BoundaryAffinity::Downstream,
            extend_selection: false,
        },
    )
    .unwrap();
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Backspace)))
        .unwrap();
    assert_eq!(
        core.document().source_bytes(),
        source.replace("<br>", "").as_bytes()
    );
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
        .unwrap();
    core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('u')))
        .unwrap();
    assert_eq!(core.document().source_bytes(), source.as_bytes());
}

#[test]
fn backspace_after_a_table_still_removes_list_or_code_treatment() {
    use viem_core::document::BlockKind;
    let table = "| h |\n| - |\n| b |\n\n";
    for body in ["- item", "```\nitem\n```"] {
        let source = format!("{table}{body}");
        let mut core = Core::new(
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap(),
        );
        let view = core.add_view(MockTextMeasurementProvider::new(), 700., 500.);
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('i')))
            .unwrap();
        let text = core.document().owned_text();
        let at = text.find("item").unwrap();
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
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Backspace)))
            .unwrap();
        assert_eq!(core.document().owned_text(), text);
        assert_eq!(
            core.document().source_bytes(),
            format!("{table}item").as_bytes()
        );
        let block = core.document().projection().blocks().last().unwrap();
        assert_eq!(block.kind, BlockKind::Paragraph);
        let saved = core.document().source_bytes();
        let reopened =
            Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
        assert_eq!(reopened.owned_text(), text);
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('u')))
            .unwrap();
        assert_eq!(core.document().source_bytes(), source.as_bytes());
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document().source_bytes(), saved);
    }
}

#[test]
fn boundary_backspace_and_delete_stop_at_cell_edges_without_editing() {
    for source in ["| h | j |\n| - | - |\n| b | c |", "> | h | j |\n> | - | - |\n> |  | 👩‍💻é |"] {
        for with_layout in [false, true] {
            for mode in ['i', 'R'] {
                for forward in [false, true] {
                    let document = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
                    let cells = document.projection().tables()[0].rows.iter()
                        .flat_map(|row| row.cells.iter().map(|cell| cell.range.clone())).collect::<Vec<_>>();
                    for ordinal in 0..cells.len() {
                        let mut core = Core::new(Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap());
                        let view = core.add_view(MockTextMeasurementProvider::new(), 700., 500.);
                        let send = |core: &mut Core<MockTextMeasurementProvider>, event| {
                            if with_layout { core.handle_with_layout(view, event) } else { core.handle(view, event) }
                        };
                        send(&mut core, CoreEvent::Input(InputEvent::key(mode))).unwrap();
                        let at = if forward { cells[ordinal].end } else { cells[ordinal].start };
                        let revision = core.document().revision();
                        send(&mut core, CoreEvent::PlaceCursor { document_revision: revision,
                            text_offset: at, affinity: BoundaryAffinity::Downstream, extend_selection: false }).unwrap();
                        let history = core.document().history_status();
                        let output = send(&mut core, CoreEvent::Input(InputEvent::Key(if forward { Key::Delete } else { Key::Backspace }))).unwrap();
                        assert!(matches!(output.command.unwrap().status, CommandStatus::Complete));
                        // A cell edge is a boundary: the caret stays, so holding the
                        // key never continues into the neighboring cell.
                        assert_eq!(core.command_state(view).unwrap().cursor(), at, "{source:?} {mode} cell={ordinal} forward={forward}");
                        assert_eq!(core.document().source_bytes(), source.as_bytes());
                        assert_eq!(core.document().history_status(), history);
                        assert!(!core.command_state(view).unwrap().is_native_selection());
                    }
                }
            }
        }
    }
}
