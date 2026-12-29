use viem_core::command::{CommandStatus, InputEvent, LineMode};
use viem_core::document::{BoundaryAffinity, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, Document, ViewId};

type Editor = Core<MockTextMeasurementProvider>;

fn open(source: &str) -> (Editor, ViewId) {
    let mut core = Core::new(
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap(),
    );
    let view = core.add_view(MockTextMeasurementProvider::new(), 140., 1000.);
    (core, view)
}

fn place(core: &mut Editor, view: ViewId, at: usize) {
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
}

fn keys(core: &mut Editor, view: ViewId, keys: &str, with_layout: bool) {
    for character in keys.chars() {
        let event = CoreEvent::Input(InputEvent::key(character));
        let result = if with_layout {
            core.handle_with_layout(view, event)
        } else {
            core.handle(view, event)
        }
        .unwrap();
        assert!(
            matches!(
                result.command.unwrap().status,
                CommandStatus::Complete | CommandStatus::Pending
            ),
            "{keys}"
        );
    }
}

#[test]
fn wrapped_list_shifts_match_the_buttons_and_preserve_whole_items() {
    for unindent in [false, true] {
        let source = if unindent {
            "- parent\n  - Target has many words that wrap onto several display rows\n    - descendant\n- end"
        } else {
            "- parent\n- Target has many words that wrap onto several display rows\n  - descendant\n- end"
        };
        for mode in [LineMode::Visual, LineMode::PhysicalSource] {
            for with_layout in [false, true] {
                for visual in [false, true] {
                    let (mut core, view) = open(source);
                    let (mut native, native_view) = open(source);
                    let start = core.document().owned_text().find("Target").unwrap();
                    let at = core
                        .layout(view)
                        .unwrap()
                        .snapshot()
                        .unwrap()
                        .rows
                        .iter()
                        .find(|row| {
                            start < row.text_range.start && row.text_range.start < start + 30
                        })
                        .unwrap()
                        .text_range
                        .start;
                    for (core, view) in [(&mut core, view), (&mut native, native_view)] {
                        core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
                        place(core, view, at);
                    }
                    let expected = native.list_selection_identity(native_view).unwrap();
                    native
                        .handle(native_view, CoreEvent::IndentList { expected, unindent })
                        .unwrap();
                    let command = match (visual, unindent) {
                        (false, false) => ">>",
                        (false, true) => "<<",
                        (true, false) => "V>",
                        (true, true) => "V<",
                    };
                    keys(&mut core, view, command, with_layout);
                    assert_eq!(
                        core.document().source_bytes(),
                        native.document().source_bytes(),
                        "{mode:?} {command}"
                    );
                    assert_eq!(core.document().owned_text(), native.document().owned_text());
                    assert_eq!(core.command_state(view).unwrap().cursor(), at);
                    let edited = core.document().source_bytes();
                    let fresh =
                        Document::from_bytes(edited.clone(), Encoding::Utf8, Format::Markdown)
                            .unwrap();
                    assert_eq!(
                        core.document().projection().blocks(),
                        fresh.projection().blocks()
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
                    assert_eq!(core.document().source_bytes(), edited);
                }
            }
        }
    }
}

#[test]
fn preview_shifts_are_no_ops_where_indent_buttons_are_disabled() {
    for source in [
        "The quick brown fox jumps over the lazy dog and wraps onto several rows",
        "# The quick brown fox jumps over the lazy dog and wraps onto several rows",
        "| a | b |\n| - | - |\n| c | d |",
    ] {
        for command in [">>", "<<", "V>", "V<"] {
            let (mut core, view) = open(source);
            let at = core.layout(view).unwrap().snapshot().unwrap().rows[1]
                .text_range
                .start;
            place(&mut core, view, at);
            assert_eq!(
                core.document().list_indent_capabilities(at..at),
                (false, false)
            );
            let history = core.document().history_status();
            let revision = core.document().revision();
            keys(&mut core, view, command, true);
            assert_eq!(
                core.document().source_bytes(),
                source.as_bytes(),
                "{command}: {source}"
            );
            assert_eq!(core.document().revision(), revision);
            assert_eq!(core.document().history_status(), history);
            assert_eq!(core.command_state(view).unwrap().cursor(), at);
        }
    }
}

#[test]
fn counted_preview_shifts_repeat_button_presses_in_one_undo_unit() {
    let source = "- parent\n  - sibling\n    - child\n      - leaf\n  - Target words that wrap onto several display rows\n- end";
    for (command, presses) in [("V2>", 2), ("V999>", 2), ("2>>", 1)] {
        let (mut core, view) = open(source);
        let (mut native, native_view) = open(source);
        let at = core.document().owned_text().find("Target").unwrap();
        place(&mut core, view, at);
        place(&mut native, native_view, at);
        for _ in 0..presses {
            let expected = native.list_selection_identity(native_view).unwrap();
            native
                .handle(
                    native_view,
                    CoreEvent::IndentList {
                        expected,
                        unindent: false,
                    },
                )
                .unwrap();
        }
        keys(&mut core, view, command, true);
        assert_eq!(
            core.document().source_bytes(),
            native.document().source_bytes(),
            "{command}"
        );
        keys(&mut core, view, "u", true);
        assert_eq!(
            core.document().source_bytes(),
            source.as_bytes(),
            "{command}"
        );
    }
    let (mut core, view) = open("- parent\n  - child\n    - Target\n- end");
    let at = core.document().owned_text().find("Target").unwrap();
    place(&mut core, view, at);
    keys(&mut core, view, "<<.", true);
    assert_eq!(
        core.document().source_bytes(),
        b"- parent\n  - child\n- Target\n- end"
    );
    keys(&mut core, view, "uu", true);
    assert_eq!(
        core.document().source_bytes(),
        b"- parent\n  - child\n    - Target\n- end"
    );
}

#[test]
fn preview_visual_character_shifts_match_the_buttons_for_selected_items() {
    let source = "- parent\n- two\n  - descendant\n- three\n- end";
    for reverse in [false, true] {
        let (mut core, view) = open(source);
        let (mut native, native_view) = open(source);
        let first = core.document().owned_text().find("two").unwrap();
        let last = core.document().owned_text().find("three").unwrap() + 4;
        for (core, view) in [(&mut core, view), (&mut native, native_view)] {
            place(core, view, if reverse { last } else { first });
            let revision = core.document().revision();
            core.handle(
                view,
                CoreEvent::PlaceCursor {
                    document_revision: revision,
                    text_offset: if reverse { first } else { last },
                    affinity: BoundaryAffinity::Downstream,
                    extend_selection: true,
                },
            )
            .unwrap();
        }
        let expected = native.list_selection_identity(native_view).unwrap();
        native
            .handle(
                native_view,
                CoreEvent::IndentList {
                    expected,
                    unindent: false,
                },
            )
            .unwrap();
        keys(&mut core, view, ">", true);
        assert_eq!(
            core.document().source_bytes(),
            native.document().source_bytes()
        );
        keys(&mut core, view, "u", true);
        assert_eq!(core.document().source_bytes(), source.as_bytes());
    }
}

fn select(core: &mut Editor, view: ViewId, from: &str, to: &str) {
    let start = core.document().owned_text().find(from).unwrap();
    let end = core.document().owned_text().find(to).unwrap();
    place(core, view, start);
    if start != end {
        keys(core, view, "v", true);
        core.handle(
            view,
            CoreEvent::PlaceCursor {
                document_revision: core.document().revision(),
                text_offset: end,
                affinity: BoundaryAffinity::Downstream,
                extend_selection: true,
            },
        )
        .unwrap();
    }
}

fn assert_one_undo_unit(core: &mut Editor, view: ViewId, source: &str) {
    let edited = core.document().source_bytes();
    let fresh = Document::from_bytes(edited.clone(), Encoding::Utf8, Format::Markdown).unwrap();
    assert_eq!(
        core.document().projection().blocks(),
        fresh.projection().blocks(),
        "{source:?}"
    );
    keys(core, view, "u", true);
    assert_eq!(core.document().source_bytes(), source.as_bytes());
    core.handle(
        view,
        CoreEvent::NavigateHistory(HistoryNavigationRequest::Redo),
    )
    .unwrap();
    assert_eq!(core.document().source_bytes(), edited);
}

#[test]
fn preview_unindent_lifts_top_level_lists_and_quotes_like_the_button() {
    for (source, target, expected) in [
        ("- a\n- b\n- c", "b", "- a\n\nb\n\n- c"),
        ("1. a\n2. b\n3. c", "b", "1. a\n\nb\n\n1. c"),
        ("- [ ] a\n- [x] b\n- [ ] c", "b", "- [ ] a\n\nb\n\n- [ ] c"),
        (
            "- a\n- b\n\n  continued\n- c",
            "continued",
            "- a\n\nb\n\ncontinued\n\n- c",
        ),
        ("> a\n> b\n\n> c", "b", "a\nb\n\n> c"),
        ("> > a", "a", "> a"),
        ("> [!NOTE]\n> a", "a", "a"),
        ("- > a", "a", "- a"),
    ] {
        let (mut core, view) = open(source);
        let (mut native, native_view) = open(source);
        let at = core.document().owned_text().find(target).unwrap();
        place(&mut core, view, at);
        place(&mut native, native_view, at);
        assert!(
            core.document().list_indent_capabilities(at..at).1,
            "{source:?}"
        );
        let selection = native.list_selection_identity(native_view).unwrap();
        native
            .handle(
                native_view,
                CoreEvent::IndentList {
                    expected: selection,
                    unindent: true,
                },
            )
            .unwrap();
        keys(&mut core, view, "<<", true);
        assert_eq!(
            std::str::from_utf8(&core.document().source_bytes()).unwrap(),
            expected,
            "{source:?}"
        );
        assert_eq!(
            core.document().source_bytes(),
            native.document().source_bytes(),
            "{source:?}"
        );
        assert_eq!(core.document().owned_text(), native.document().owned_text());
        assert_eq!(core.command_state(view).unwrap().cursor(), at);
        assert_one_undo_unit(&mut core, view, source);
    }
}

#[test]
fn preview_unindent_keeps_the_visible_whitespace_after_a_wide_marker() {
    // Five or more columns after a marker leave all but one of them as the
    // item's text. As a paragraph's start that text needs references.
    for (source, expected) in [
        ("1. \t\t\n", "&#9;&#9;\n"),
        ("-      ", "&#32;&#32;&#32;&#32;&#32;"),
    ] {
        let (mut core, view) = open(source);
        let (mut native, native_view) = open(source);
        let text = core.document().owned_text();
        place(&mut core, view, 0);
        place(&mut native, native_view, 0);
        let selection = native.list_selection_identity(native_view).unwrap();
        native
            .handle(
                native_view,
                CoreEvent::IndentList {
                    expected: selection,
                    unindent: true,
                },
            )
            .unwrap();
        keys(&mut core, view, "<<", true);
        assert_eq!(
            std::str::from_utf8(&core.document().source_bytes()).unwrap(),
            expected,
            "{source:?}"
        );
        assert_eq!(
            core.document().source_bytes(),
            native.document().source_bytes(),
            "{source:?}"
        );
        assert_eq!(core.document().owned_text(), text, "{source:?}");
        assert_one_undo_unit(&mut core, view, source);
    }
}

#[test]
fn preview_unindent_of_a_mixed_selection_lifts_each_treated_paragraph_one_level() {
    for (source, from, to, expected) in [
        (
            "para\n\n- bullet\n- two",
            "para",
            "bullet",
            "para\n\nbullet\n\n- two",
        ),
        (
            "para\n\n- bullet\n  - nested\n- two",
            "para",
            "two",
            "para\n\nbullet\n\n- nested\n\ntwo",
        ),
        ("- a\n  - b\n\npara", "b", "para", "- a\n- b\n\npara"),
        (
            "> quote\n\n- item\n\n```\n  code\n```",
            "quote",
            "code",
            "quote\n\nitem\n\n```\n  code\n```",
        ),
        (
            "> > deep\n\n> shallow",
            "deep",
            "shallow",
            "> deep\n\nshallow",
        ),
    ] {
        let (mut core, view) = open(source);
        select(&mut core, view, from, to);
        keys(&mut core, view, "<", true);
        assert_eq!(
            std::str::from_utf8(&core.document().source_bytes()).unwrap(),
            expected,
            "{source:?}"
        );
        assert_one_undo_unit(&mut core, view, source);
    }
}

#[test]
fn preview_unindent_never_lifts_code_blocks_out_of_their_owners() {
    // Code at the left of its block has no indentation to remove; the
    // block, and the list or quote around it, stay as they are.
    for source in [
        "```\ncode\n```",
        "- a\n\n  ```\n  code\n  ```",
        "> ```\n> code\n> ```",
        "plain",
    ] {
        for command in ["<<", "v<"] {
            let (mut core, view) = open(source);
            let at = core
                .document()
                .owned_text()
                .rfind(if source == "plain" { "plain" } else { "code" })
                .unwrap();
            place(&mut core, view, at);
            assert!(
                !core.document().list_indent_capabilities(at..at).1,
                "{source:?}"
            );
            let history = core.document().history_status();
            keys(&mut core, view, command, true);
            assert_eq!(
                core.document().source_bytes(),
                source.as_bytes(),
                "{command}: {source:?}"
            );
            assert_eq!(core.document().history_status(), history);
        }
    }
}

#[test]
fn preview_code_block_shifts_move_literal_indentation_by_shiftwidth() {
    for (source, target, command, expected) in [
        ("```\nab\n  cd\n```", "ab", ">>", "```\n  ab\n  cd\n```"),
        ("```\nab\n  cd\n```", "cd", "<<", "```\nab\ncd\n```"),
        (
            "```\nab\n\n  cd\n```",
            "ab",
            "Vjj>",
            "```\n  ab\n\n    cd\n```",
        ),
        ("```\n   ab\n```", "ab", "<<", "```\n ab\n```"),
        ("```\nab\n```", "ab", "v3>", "```\n      ab\n```"),
        (
            "- a\n\n  ```\n  code\n  ```",
            "code",
            ">>",
            "- a\n\n  ```\n    code\n  ```",
        ),
        (
            "> ```\n>   code\n> ```",
            "code",
            "<<",
            "> ```\n> code\n> ```",
        ),
        (
            "    indented\n    code",
            "code",
            ">>",
            "    indented\n      code",
        ),
    ] {
        let (mut core, view) = open(source);
        let at = core.document().owned_text().find(target).unwrap();
        place(&mut core, view, at);
        keys(&mut core, view, command, true);
        assert_eq!(
            std::str::from_utf8(&core.document().source_bytes()).unwrap(),
            expected,
            "{command}: {source:?}"
        );
        let line = core.document().owned_text()[..at]
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let line = if command.starts_with('V') {
            core.document().owned_text()[..line.saturating_sub(1)]
                .rfind('\n')
                .map_or(0, |at| at + 1)
        } else {
            line
        };
        let first = line
            + core.document().owned_text()[line..]
                .find(|c: char| c != ' ')
                .unwrap();
        assert_eq!(
            core.command_state(view).unwrap().cursor(),
            first,
            "{command}: {source:?}"
        );
        assert_one_undo_unit(&mut core, view, source);
    }
}

#[test]
fn preview_code_shifts_use_the_configured_shiftwidth_and_repeat() {
    let source = "```\nab\ncd\n```";
    let (mut core, view) = open(source);
    keys(&mut core, view, ":set sw=4", true);
    core.handle(
        view,
        CoreEvent::Input(InputEvent::Key(viem_core::command::Key::Enter)),
    )
    .unwrap();
    let at = core.document().owned_text().find("ab").unwrap();
    place(&mut core, view, at);
    keys(&mut core, view, ">>j.", true);
    assert_eq!(core.document().source_bytes(), b"```\n    ab\n    cd\n```");
}

#[test]
fn toolbar_indent_in_a_preview_code_block_matches_the_shift_command() {
    let source = "```\nab\n  cd\n```";
    for (target, unindent, command, expected) in [
        ("ab", false, ">>", (true, false)),
        ("cd", true, "<<", (true, true)),
    ] {
        let (mut core, view) = open(source);
        let (mut native, native_view) = open(source);
        let at = core.document().owned_text().find(target).unwrap();
        place(&mut core, view, at);
        place(&mut native, native_view, at);
        assert_eq!(native.document().list_indent_capabilities(at..at), expected);
        let selection = native.list_selection_identity(native_view).unwrap();
        native
            .handle(
                native_view,
                CoreEvent::IndentList {
                    expected: selection,
                    unindent,
                },
            )
            .unwrap();
        keys(&mut core, view, command, true);
        assert_eq!(
            native.document().source_bytes(),
            core.document().source_bytes(),
            "{command}"
        );
        native
            .handle(
                native_view,
                CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo),
            )
            .unwrap();
        assert_eq!(native.document().source_bytes(), source.as_bytes());
    }
    let (empty, _) = open("```\n\n```");
    assert_eq!(
        empty.document().list_indent_capabilities(4..4),
        (false, false)
    );
}

#[test]
fn counted_preview_unindent_lifts_one_level_per_count_until_unavailable() {
    for (source, target, command, expected) in [
        ("> > a", "a", "v2<", "a"),
        ("> - a", "a", "v3<", "a"),
        ("- a\n  - b", "b", "v5<", "- a\n\nb"),
    ] {
        let (mut core, view) = open(source);
        let at = core.document().owned_text().find(target).unwrap();
        place(&mut core, view, at);
        keys(&mut core, view, command, true);
        assert_eq!(
            std::str::from_utf8(&core.document().source_bytes()).unwrap(),
            expected,
            "{command}: {source:?}"
        );
        assert_one_undo_unit(&mut core, view, source);
    }
}
