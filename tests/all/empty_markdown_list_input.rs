use viem_core::command::{CommandInterpreter, InputEvent};
use viem_core::document::{Document, Encoding, Format};
#[test]
fn empty_markdown_list_accepts_whitespace() {
    for value in [" ", "\t"] {
        let mut document =
            Document::from_bytes(b"- ".to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
        let mut commands = CommandInterpreter::new();
        commands
            .handle(&mut document, InputEvent::key('i'))
            .unwrap();
        commands
            .handle(&mut document, InputEvent::text(value))
            .unwrap();
        assert_eq!(document.owned_text(), value);
    }
}

#[test]
fn list_body_whitespace_reopens_without_rewriting_labels_or_neighbor_source() {
    for source in ["- ", "-", "1. ", "- first\n  - ", "- item"] {
        for value in [" ", "\t", " \t", "  body", "&#32;", "&#9;"] {
            let mut document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                    .unwrap();
            let block = document.projection().blocks().last().unwrap();
            let at = block.range.start;
            let mut expected = document.owned_text();
            expected.insert_str(at, value);
            document
                .insert(at, value)
                .unwrap_or_else(|error| panic!("{source:?} {value:?}: {error:?}"));
            assert_eq!(document.owned_text(), expected);
            let changed = document.source_bytes();
            let reopened = Document::from_bytes(changed, Encoding::Utf8, Format::Markdown).unwrap();
            assert_eq!(reopened.owned_text(), expected);
            assert!(document.undo());
            assert_eq!(document.source_bytes(), source.as_bytes());
        }
    }
}

#[test]
fn whitespace_references_are_literal_in_source_and_code() {
    let source = "- &#32;&#x09;";
    let formatted =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(formatted.owned_text(), " \t");
    assert_eq!(formatted.source_bytes(), source.as_bytes());
    for (source, expected, format) in [
        (source, source, Format::Code),
        ("`&#32;`", "&#32;", Format::Markdown),
        ("```\n&#32;\n```", "&#32;", Format::Markdown),
    ] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        assert_eq!(document.owned_text(), expected);
        assert_eq!(document.source_bytes(), source.as_bytes());
    }
}

#[test]
fn whitespace_in_large_list_preserves_unaffected_layout_and_block_identity() {
    use viem_core::layout::{LayoutEngine, MockTextMeasurementProvider, ViewLayout};
    let source = (0..10_000)
        .map(|index| {
            if index == 5000 {
                "- \n".to_owned()
            } else {
                format!("- Item {index}\n")
            }
        })
        .collect::<String>();
    let mut document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let at = document.projection().blocks()[5000].range.start;
    let later_id = document.projection().blocks()[9000].id;
    let mut engine = LayoutEngine::new(MockTextMeasurementProvider::new());
    let mut view = ViewLayout::new(600.0, 300.0);
    engine.set_cache_capacity(10_010);
    engine.relayout(&document, &mut view).unwrap();
    let requests = engine.provider().request_calls();
    document.insert(at, "\t ").unwrap();
    engine.relayout(&document, &mut view).unwrap();
    assert_eq!(document.projection().blocks()[9000].id, later_id);
    assert!(engine.provider().request_calls() - requests <= 2);
    assert_eq!(document.owned_text()[at..at + 2].as_bytes(), b"\t ");
    assert!(document.undo());
    assert_eq!(document.source_bytes(), source.as_bytes());
}

#[test]
fn filling_an_empty_item_among_list_siblings_keeps_projection_work_local() {
    use viem_core::document::{ModelRequest, ProjectionWorkScope, TextEdit};
    let source = format!(
        "{}- \n{}",
        "- before\n".repeat(5_000),
        "- after\n".repeat(5_000)
    );
    let mut document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let at = document.projection().blocks()[5_000].range.start;
    let prepared = document
        .prepare_model_request(ModelRequest::ApplyTextEdits {
            document: document.id(),
            revision: document.revision(),
            edits: vec![TextEdit::new(at..at, "x")],
        })
        .unwrap();
    let work = prepared.summary().projection_work();
    assert_eq!(work.scope(), ProjectionWorkScope::RegionalHardLines);
    assert!(work.decoded_source_bytes() < 128, "{work:?}");
    document.commit_model_transaction(prepared).unwrap();
    assert_eq!(document.projection().blocks()[5_000].range, at..at + 1);
    assert!(document.undo());
    assert_eq!(document.source_bytes(), source.as_bytes());
}

#[test]
fn filling_empty_items_beside_blank_lines_recomputes_list_looseness_and_ownership() {
    // A filled item owns the blank rows after it, up to the block that ends
    // it, unlike an empty one.
    for source in [
        "- \n\n- ## ",
        "1. \n\n2. ## ",
        "> - \n>\n> - ## ",
        "- parent\n  - \n\n  - ## ",
        "Before\n\n- parent\n  - a\n\n    <span></span>\n  - \n\n    b\n\nAfter",
        "1. \n\n\n\n\nx",
        "1. \n\n\n\n   continued",
    ] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let empty = document
            .projection()
            .blocks()
            .iter()
            .filter(|block| block.range.is_empty())
            .map(|block| block.range.start)
            .collect::<Vec<_>>();
        for at in empty {
            let mut document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                    .unwrap();
            document
                .insert(at, "X")
                .unwrap_or_else(|error| panic!("{source:?} at {at}: {error:?}"));
            let changed = document.source_bytes();
            let reopened =
                Document::from_bytes(changed.clone(), Encoding::Utf8, Format::Markdown).unwrap();
            assert_eq!(reopened.owned_text(), document.owned_text());
            let structure = |document: &Document| {
                document
                    .projection()
                    .blocks()
                    .iter()
                    .map(|block| {
                        (
                            block.range.clone(),
                            block.kind.clone(),
                            block.list_loose,
                            block
                                .containers
                                .iter()
                                .map(|member| {
                                    (member.container.kind, member.starts_here, member.ends_here)
                                })
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                structure(&reopened),
                structure(&document),
                "{source:?} at {at}"
            );
            assert!(document.undo());
            assert_eq!(document.source_bytes(), source.as_bytes());
            assert!(document.redo());
            assert_eq!(document.source_bytes(), changed);
        }
    }
}

#[test]
fn list_continuation_body_whitespace_matches_reopened_projection() {
    let source = "- ```\n  A\n  ```";
    let mut document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(document.owned_text(), "A");
    document.insert(0, " ").unwrap();
    assert_eq!(document.owned_text(), " A");
    let reopened =
        Document::from_bytes(document.source_bytes(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(reopened.owned_text(), document.owned_text());
}

#[test]
fn october11_empty_parent_indentation_and_tight_list_cleanup() {
    use viem_core::command::Key;
    for format in [Format::Markdown] {
        for source in ["- \n- ", "1. \n2. "] {
            let mut document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
            let mut commands = CommandInterpreter::new();
            for event in [
                InputEvent::key('G'),
                InputEvent::key('A'),
                InputEvent::Key(Key::Tab),
            ] {
                commands.handle(&mut document, event).unwrap();
            }
            let reopened =
                Document::from_bytes(document.source_bytes(), Encoding::Utf8, format).unwrap();
            assert_eq!(document.owned_text(), reopened.owned_text());
            let source = String::from_utf8(document.source_bytes()).unwrap();
            assert!(!source.contains("\n\n"), "{source:?}");
        }
    }
    for (source, expected) in [
        ("- a\n- b", "- a\n- b\n  - x"),
        ("1. a\n2. b", "1. a\n2. b\n   1. x"),
    ] {
        let mut document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let mut commands = CommandInterpreter::new();
        for event in [
            InputEvent::key('G'),
            InputEvent::key('A'),
            InputEvent::Key(Key::Enter),
            InputEvent::Key(Key::Tab),
            InputEvent::text("x"),
        ] {
            commands.handle(&mut document, event).unwrap();
        }
        assert_eq!(document.source_bytes(), expected.as_bytes());
        assert!(document
            .projection()
            .blocks()
            .iter()
            .all(|block| !block.list_loose));
        commands
            .handle(&mut document, InputEvent::Key(Key::Escape))
            .unwrap();
        commands
            .handle(&mut document, InputEvent::key('u'))
            .unwrap();
        assert_eq!(document.source_bytes(), source.as_bytes());
    }
    // The same bytes authored in a file are not a temporary supporting edit.
    let source = "- a\n- b\n\n  - ";
    let mut document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let at = document.text_len();
    document.insert(at, "x").unwrap();
    assert_eq!(document.source_bytes(), format!("{source}x").as_bytes());
}
