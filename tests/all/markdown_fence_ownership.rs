use viem_core::command::{InputEvent, Key};
use viem_core::document::{
    BlockKind, BoundaryAffinity, ContainerKind, Document, Encoding, Format,
    HistoryNavigationRequest,
};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent};

fn key_edit(source: &str, at: usize, keys: &[Key], expected: &str) {
    let document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap();
    let mut core = Core::new(document);
    let view = core.add_view(MockTextMeasurementProvider::new(), 700., 500.);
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
    for key in keys {
        let outcome = core
            .handle_with_layout(view, CoreEvent::Input(InputEvent::Key(*key)))
            .unwrap_or_else(|error| panic!("{source:?} at {at}, {key:?}: {error:?}"));
        if let Some(command) = outcome.command {
            assert!(
                matches!(
                    command.status,
                    viem_core::command::CommandStatus::Complete
                        | viem_core::command::CommandStatus::Pending
                ),
                "{source:?}: {:?}",
                command.status
            );
        }
    }
    assert_eq!(core.document().owned_text(), expected, "{source:?}");
    let saved = core.document().source_bytes();
    let reopened = Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(
        reopened.owned_text(),
        expected,
        "saved {:?}",
        String::from_utf8_lossy(&saved)
    );
    assert_eq!(
        core.document().projection().style_spans(),
        reopened.projection().style_spans()
    );
    assert_eq!(
        core.document()
            .projection()
            .blocks()
            .iter()
            .map(|block| (&block.range, &block.attributes))
            .collect::<Vec<_>>(),
        reopened
            .projection()
            .blocks()
            .iter()
            .map(|block| (&block.range, &block.attributes))
            .collect::<Vec<_>>()
    );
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
    assert_eq!(core.document().source_bytes(), saved);
    assert_eq!(core.document().owned_text(), expected);
}

#[test]
fn indented_fence_typing_preserves_visible_indentation_on_reopen() {
    for indent in 1..=3 {
        let prefix = " ".repeat(indent);
        let source = format!("{prefix}```\n{prefix}aaa\naaa\n{prefix}```\n");
        key_edit(
            &source,
            4,
            &[Key::Char('i'), Key::Char(' '), Key::Escape],
            "aaa\n aaa",
        );
    }
    key_edit(
        "  ```\naaa\n  aaa\naaa\n  ```\n",
        8,
        &[Key::Char('i'), Key::Char(' '), Key::Escape],
        "aaa\naaa\n aaa",
    );
    key_edit(" ```\nx aaa\n ```\n", 0, &[Key::Char('x')], " aaa");
}

#[test]
fn deleting_code_indentation_cannot_create_a_closing_fence() {
    key_edit("```\naaa\n    ```\n", 4, &[Key::Char('x')], "aaa\n   ```\n");
    key_edit(
        "```\naaa\n    ```\n```\n\nTail",
        4,
        &[Key::Char('x')],
        "aaa\n   ```\nTail",
    );
    key_edit(" ~~~\n    ~~~\n", 0, &[Key::Char('x')], "  ~~~\n");
}

#[test]
fn enter_inside_multiline_fenced_code_reopens_with_exact_history() {
    for source in [
        "```\nab\ncd\n```\n",
        " ```\n ab\n cd\n ```\n",
        "> ```\n> ab\n> cd\n> ```\n",
    ] {
        key_edit(
            source,
            1,
            &[Key::Char('i'), Key::Enter, Key::Escape],
            "a\nb\ncd",
        );
    }
    key_edit(
        "```ruby\ndef foo(x)\n  return 3\nend\n```\n",
        12,
        &[Key::Char('i'), Key::Enter, Key::Escape],
        "def foo(x)\n \n return 3\nend",
    );
}

const ORIGINAL: &str = "```mermaid\ngraph LR\n    Writing --> Editing\n    Editing --> Saving\n```\n\n### Other GitHub features\n\nFollowing prose.";

fn assert_split_fences(document: &Document) {
    let projection = document.projection();
    for (text, code) in [
        ("graph LR", false),
        ("Writing --> Editing", false),
        ("### Other GitHub features", true),
        ("Following prose.", true),
    ] {
        let at = document.owned_text().find(text).unwrap();
        let block = projection
            .blocks()
            .iter()
            .find(|block| block.range.contains(&at))
            .unwrap();
        assert_eq!(block.style.0 == "Code Block", code, "{text}");
        assert_eq!(block.quote_depth, 0, "{text}");
        assert_eq!(block.kind, BlockKind::Paragraph, "{text}");
    }
    assert!(
        projection.blocks().iter().all(|block| block
            .containers
            .iter()
            .filter(|member| member.container.kind == ContainerKind::CodeBlock)
            .count()
            <= 1),
        "sibling fences cannot become overlapping nested code containers"
    );
    let structure = projection.container_structure();
    let code: Vec<_> = structure
        .containers
        .iter()
        .filter(|node| node.attributes.kind == ContainerKind::CodeBlock)
        .collect();
    assert_eq!(code.len(), 2);
    assert!(code[0].range.end <= code[1].range.start);
    assert!(code[0].parent.is_some());
    assert!(code[1].parent.is_none());
}

#[test]
fn a_quote_on_only_the_opening_fence_ends_before_unquoted_body() {
    for format in [Format::Markdown] {
        for marker in [">", "> ", "> > "] {
            for ending in ["\n", "\r\n"] {
                let source = format!("{marker}{ORIGINAL}").replace('\n', ending);
                let document =
                    Document::from_bytes(source.into_bytes(), Encoding::Utf8, format).unwrap();
                assert_split_fences(&document);
            }
        }
    }
}

#[test]
fn an_indented_block_after_an_unclosed_quoted_fence_has_its_own_owner() {
    for format in [Format::Markdown] {
        let source = ">```\n    code\n```\n# literal heading";
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        let at = document.owned_text().find("code").unwrap();
        let block = document
            .projection()
            .blocks()
            .iter()
            .find(|block| block.range.contains(&at))
            .unwrap();
        assert_eq!(block.style.0, "Code Block");
        assert_eq!(block.quote_depth, 0);
        assert_eq!(block.containers.len(), 1);
        assert_eq!(block.containers[0].container.kind, ContainerKind::CodeBlock);
        assert_eq!(
            document
                .projection()
                .container_structure()
                .containers
                .iter()
                .filter(|node| node.attributes.kind == ContainerKind::CodeBlock)
                .count(),
            3
        );
    }
}

#[test]
fn quoting_a_fence_preserves_trailing_blank_code_lines() {
    for format in [Format::Markdown] {
        for blank_lines in 0..=2 {
            for ending in ["\n", "\r\n"] {
                let body = format!("code{}", "\n".repeat(blank_lines));
                let source = format!("Before\n\n```\n{body}\n```\n\nAfter").replace('\n', ending);
                let quoted = format!(
                    "Before\n\n> ```\n> {}\n> ```\n\nAfter",
                    body.replace('\n', "\n> ")
                )
                .replace('\n', ending);
                let a = Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format)
                    .unwrap();
                let b = Document::from_bytes(quoted.as_bytes().to_vec(), Encoding::Utf8, format)
                    .unwrap();
                if format == Format::Markdown {
                    assert_eq!(a.owned_text(), b.owned_text());
                }
                let mut core = Core::new(a);
                let view = core.add_view(MockTextMeasurementProvider::new(), 700., 500.);
                let at = core.document().owned_text().find("code").unwrap();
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
                let expected = core.list_selection_identity(view).unwrap();
                core.handle(
                    view,
                    CoreEvent::SetBlockQuote {
                        expected,
                        enabled: true,
                    },
                )
                .unwrap();
                assert_eq!(core.document().source_bytes(), quoted.as_bytes());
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
                assert_eq!(core.document().source_bytes(), quoted.as_bytes());
                let expected = core.list_selection_identity(view).unwrap();
                core.handle(
                    view,
                    CoreEvent::SetBlockQuote {
                        expected,
                        enabled: false,
                    },
                )
                .unwrap();
                assert_eq!(core.document().source_bytes(), source.as_bytes());
            }
        }
    }
}

#[test]
fn opening_a_paragraph_inside_quoted_code_keeps_its_closer_in_the_quote() {
    for source in [
        ">     code\n>     next",
        "> ```\n> code\n> next\n> ```",
        ">   ```\n>   code\n>   next\n>   ```",
    ] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 700., 500.);
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::key('o')))
            .unwrap();
        assert_eq!(core.document().owned_text(), "code\n\nnext", "{source}");
        let saved = core.document().source_bytes();
        let reopened =
            Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
        assert_eq!(reopened.owned_text(), core.document().owned_text());
        assert_eq!(reopened.projection().blocks()[0].quote_depth, 1);
        assert_eq!(reopened.projection().blocks()[0].style.0, "Code Block");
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
        assert_eq!(core.document().source_bytes(), saved);
    }
}

#[test]
fn empty_list_owned_fence_materializes_body_before_its_preserved_closer() {
    for (opening, continuation) in [("- ```", "  "), ("> - ```", ">   ")] {
        let source = format!("Before\n\n{opening}\n{continuation}```\n\nAfter");
        for replacement in ["X", "\nX"] {
            let mut document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                    .unwrap();
            let at = document
                .projection()
                .blocks()
                .iter()
                .find(|block| block.style.0 == "Code Block")
                .unwrap()
                .range
                .start;
            document
                .insert(at, replacement)
                .unwrap_or_else(|error| panic!("{source:?}, {replacement:?}: {error:?}"));
            let expected = format!(
                "Before\n\n{opening}\n{continuation}{}\n{continuation}```\n\nAfter",
                replacement.replace('\n', &format!("\n{continuation}"))
            );
            assert_eq!(document.source_bytes(), expected.as_bytes());
            assert_eq!(document.owned_text(), format!("Before\n{replacement}\nAfter"));
            let code = document
                .projection()
                .blocks()
                .iter()
                .find(|block| block.style.0 == "Code Block")
                .unwrap();
            assert!(matches!(code.kind, BlockKind::ListItem { .. }));
            assert_eq!(code.range, at..at + replacement.len());
            let saved = document.source_bytes();
            let reopened =
                Document::from_bytes(saved.clone(), Encoding::Utf8, Format::Markdown).unwrap();
            assert_eq!(reopened.owned_text(), document.owned_text());
            assert_eq!(
                reopened
                    .projection()
                    .blocks()
                    .iter()
                    .map(|block| (&block.range, &block.attributes))
                    .collect::<Vec<_>>(),
                document
                    .projection()
                    .blocks()
                    .iter()
                    .map(|block| (&block.range, &block.attributes))
                    .collect::<Vec<_>>()
            );
            assert!(document.undo());
            assert_eq!(document.source_bytes(), source.as_bytes());
            assert!(document.redo());
            assert_eq!(document.source_bytes(), saved);
        }
    }
}
