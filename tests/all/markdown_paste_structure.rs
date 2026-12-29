//! Markdown-looking text typed or pasted into Markdown Preview keeps the
//! structure a reader expects. Paste and `*`/`+` register puts interpret
//! external text as Markdown: complete pasted blocks keep their own structure
//! inside the destination's quote (otherwise at the top level), a partial
//! paragraph joins the destination, and code keeps literal text. Paste and
//! Match Style keeps every line literal.
use crate::support::{assert_exact_undo_redo, assert_reopens_as_displayed, assert_regional, shape, Editor};
use viem_core::command::{Key, Mode};
use viem_core::document::{BlockKind, Format, SemanticInlineStyle, StyleApplication};

fn list_levels(editor: &Editor) -> Vec<(String, u8, bool)> {
    let document = editor.document();
    let text = document.owned_text();
    document
        .projection()
        .blocks()
        .iter()
        .filter_map(|block| match block.kind {
            BlockKind::ListItem { level, ordered, .. } => {
                Some((text[block.range.clone()].to_owned(), level, ordered))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn pasted_lists_keep_markers_and_typed_hyphens_stay_literal_in_continued_items() {
    for (input, ordered, expected) in [
        ("- one\n- two-part\n- three", false, "- one\n- \\- two-part\n- \\- three"),
        ("* one\n* two-part\n* three", false, "* one\n* two-part\n* three"),
        ("1. one\n2. two-part\n3. three", true, "1. one\n2. two-part\n3. three"),
        // Continuation numbering wins over a repeated typed ordinal; pasted
        // Markdown keeps its authored (equivalent) ordinals.
        ("1. one\n1. two-part\n1. three", true, "1. one\n2. two-part\n3. three"),
    ] {
        for pasted in [true, false] {
            let mut editor = Editor::open("", Format::Markdown);
            editor.type_keys("i");
            if pasted { editor.paste_plain(input) } else { editor.type_keys(input) }
            let context = format!("{input:?} pasted={pasted}");
            let expected = if pasted { input } else { expected };
            assert_eq!(editor.source(), expected, "{context}");
            let bodies = if !pasted && input.starts_with('-') {
                ["one", "- two-part", "- three"]
            } else { ["one", "two-part", "three"] };
            assert_eq!(
                list_levels(&editor),
                bodies.into_iter().map(|body| (body.into(), 0, ordered)).collect::<Vec<_>>(),
                "{context}"
            );
            assert_reopens_as_displayed(editor.document(), &context);
            if pasted {
                assert_exact_undo_redo(&mut editor, "", expected, &context);
            }
        }
    }
}

#[test]
fn a_pasted_list_supports_backspace_and_indentation_at_its_second_item() {
    let pasted = "- Give outcomes, including path-specific variants.\n- Make a regional-proof object.\n- Make materialization explicit.";
    for (key, expected) in [
        (Key::Backspace, "- Give outcomes, including path-specific variants.\n\nMake a regional-proof object.\n\n- Make materialization explicit."),
        (Key::Tab, "- Give outcomes, including path-specific variants.\n  - Make a regional-proof object.\n- Make materialization explicit."),
    ] {
        let mut editor = Editor::open("", Format::Markdown);
        editor.type_keys("i");
        editor.paste_plain(pasted);
        editor.place_at("Make a");
        editor.key(key);
        assert_eq!(editor.source(), expected, "{key:?}");
        assert_reopens_as_displayed(editor.document(), &format!("{key:?}"));
    }
}

#[test]
fn a_repeated_quote_prefix_continues_the_quote() {
    // Typing Enter makes paragraphs; pasted Markdown keeps its one quoted
    // paragraph with a soft line ending.
    for (pasted, expected) in [(true, "> a\n> b"), (false, "> a\n>\n> b")] {
        let mut editor = Editor::open("", Format::Markdown);
        editor.type_keys("i");
        if pasted { editor.paste_plain("> a\n> b") } else { editor.type_keys("> a\n> b") }
        assert_eq!(editor.source(), expected, "pasted={pasted}");
        assert!(editor.document().projection().blocks().iter().all(|block| block.quote_depth == 1), "pasted={pasted}");
        assert_reopens_as_displayed(editor.document(), &format!("pasted={pasted}"));
    }
}

#[test]
fn a_hyphen_typed_before_item_text_stays_in_the_same_item() {
    let mut editor = Editor::open("- a\n- b", Format::Markdown);
    editor.place_at("b");
    editor.type_keys("i- ");
    assert_eq!(editor.document().owned_text(), "a\n- b");
    assert_eq!(list_levels(&editor), vec![("a".into(), 0, false), ("- b".into(), 0, false)]);
    assert_reopens_as_displayed(editor.document(), "marker before body text");
}

#[test]
fn block_punctuation_after_line_content_is_not_escaped() {
    for (typed, expected) in [
        ("path-specific", "path-specific"),
        ("a+b and c#d", "a+b and c#d"),
        ("- item-with-dash", "- item-with-dash"),
        // At a line start the same characters still need protection until
        // their construct is complete.
        ("-", "\\-"),
        ("#", "\\#"),
    ] {
        let mut editor = Editor::open("", Format::Markdown);
        editor.type_keys("i");
        editor.type_keys(typed);
        assert_eq!(editor.source(), expected, "{typed:?}");
        assert_reopens_as_displayed(editor.document(), typed);
    }
    // A heading's closing sequence is syntax: a typed trailing `#` stays text.
    let mut editor = Editor::open("# Title", Format::Markdown);
    editor.place(editor.document().text_len());
    editor.type_keys("a #");
    assert_eq!(editor.document().owned_text(), "Title #");
    assert_reopens_as_displayed(editor.document(), "heading closing sequence");
}

#[test]
fn literal_multiline_paste_protects_every_line_start() {
    for (input, expected) in [
        ("a\n- b", "a\n\n\\- b"),
        ("a\n2. b", "a\n\n2\\. b"),
        ("a\n    code", "a\n\n&#32;   code"),
        ("a\n  - b", "a\n\n&#32; - b"),
        ("- a\n- b", "\\- a\n\n\\- b"),
        ("# x\n> y", "\\# x\n\n\\> y"),
    ] {
        let mut editor = Editor::open("", Format::Markdown);
        editor.type_keys("i");
        editor.paste_matching_style(input);
        assert_eq!(editor.source(), expected, "{input:?}");
        assert_eq!(shape(editor.document()).0, input, "{input:?}");
        assert_reopens_as_displayed(editor.document(), input);
        assert_exact_undo_redo(&mut editor, "", expected, input);
    }
}

#[test]
fn a_nested_item_sharing_its_empty_parents_line_can_be_lifted() {
    // Imported or older files can nest an item on the same line as an empty
    // parent's marker. Backspace and Shift-Tab lift it beside its sibling, or
    // to the parent's place when no item precedes it.
    for (source, expected) in [
        ("- a\n- - b", "- a\n- b"), ("1. a\n2. 1. b", "1. a\n2. b"),
        ("- - b", "- b"), ("1. 1. b", "1. b"), ("> - - b", "> - b"), ("- - b\n- c", "- b\n- c"),
    ] {
        for key in [Key::Backspace, Key::BackTab] {
            let mut editor = Editor::open(source, Format::Markdown);
            editor.type_keys("i");
            editor.place_at("b");
            editor.key(key);
            assert_eq!(editor.source(), expected, "{source:?} {key:?}");
            assert!(list_levels(&editor).iter().all(|(_, level, _)| *level == 0), "{source:?} {key:?}");
            assert_reopens_as_displayed(editor.document(), &format!("{source:?} {key:?}"));
            assert_exact_undo_redo(&mut editor, source, expected, &format!("{source:?} {key:?}"));
        }
    }
}

const REPORT: &str = "## Work\n\n- **Tests:** pass.\n- **Memory:** two limits fail.\n  - nested detail\n\nA closing *paragraph*.\n\n1. first\n2. second\n";

/// Every heading is top level, and the pasted lists remain their own lists.
/// Outside quotes, pasted blocks leave the destination's lists.
fn assert_report_structure(editor: &Editor, context: &str) {
    let document = editor.document();
    let text = document.owned_text();
    let blocks = document.projection().blocks();
    let block = |needle: &str| blocks.iter()
        .find(|block| text[block.range.clone()] == *needle)
        .unwrap_or_else(|| panic!("{context}: block {needle:?} in {:?}", shape(document)));
    let heading = block("Work");
    assert_eq!(heading.kind, BlockKind::Heading(2), "{context}");
    assert!(heading.quote_depth == 0 && heading.containers.is_empty(), "{context}: {:?}", shape(document));
    let closing = block("A closing paragraph.");
    assert!(matches!(closing.kind, BlockKind::Paragraph) && closing.quote_depth == 0 && closing.containers.is_empty(),
        "{context}: {:?}", shape(document));
    for (item, level, ordered) in [("Tests: pass.", 0, false), ("nested detail", 1, false), ("first", 0, true), ("second", 0, true)] {
        assert!(matches!(block(item).kind, BlockKind::ListItem { level: actual, ordered: actual_ordered, .. }
            if actual == level && actual_ordered == ordered), "{context}: {item:?} {:?}", shape(document));
    }
}

#[test]
fn pasted_markdown_blocks_keep_their_own_top_level_structure() {
    // (destination, caret needle and offset, expected source)
    for (source, needle, offset, expected) in [
        ("", "", 0, REPORT.trim_end().to_owned()),
        ("Intro here.", "here", 0, format!("Intro \n\n{}\n\nhere.", REPORT.trim_end())),
        ("- one\n- ", "", 4, format!("- one\n\n{}", REPORT.trim_end())),
        ("- one\n- two", "two", 0, format!("- one\n\n{}\n\n- two", REPORT.trim_end())),
        ("- one\n- two", "two", 3, format!("- one\n- two\n\n{}", REPORT.trim_end())),
        // A quote inside a list item keeps the pasted blocks at the top level.
        ("- > quoted here", "here", 0, format!("- > quoted \n\n{}\n\n- > here", REPORT.trim_end())),
        // Same-kind lists join, as CommonMark requires; the join stays tight.
        ("1. a\n2. b\n3. c", "b", 1, format!("1. a\n2. b\n\n{}\n3. c", REPORT.trim_end())),
        ("- a\n  - b\n    - c\n    - e\n", "c", 1, format!("- a\n  - b\n    - c\n\n{}\n\n- e\n", REPORT.trim_end())),
    ] {
        let mut editor = Editor::open(source, Format::Markdown);
        editor.type_keys("i");
        let at = editor.document().owned_text().find(needle).unwrap() + offset;
        editor.place(at);
        editor.paste_plain(REPORT);
        let context = format!("{source:?} at {needle:?}+{offset}");
        assert_eq!(editor.source(), expected, "{context}");
        assert_report_structure(&editor, &context);
        assert_eq!(editor.core.command_state(editor.view).unwrap().mode(), Mode::Insert, "{context}");
        assert_reopens_as_displayed(editor.document(), &context);
        assert_exact_undo_redo(&mut editor, source, &expected, &context);
    }
}

#[test]
fn a_partial_pasted_paragraph_joins_the_destination_inline() {
    let mut editor = Editor::open("Hello world", Format::Markdown);
    editor.type_keys("i");
    editor.place_at("world");
    editor.paste_plain("**bold** text ");
    assert_eq!(editor.document().owned_text(), "Hello bold text world");
    assert_eq!(editor.document().projection().blocks().len(), 1);
    assert!(editor.document().projection().style_spans().iter().any(|span| span.range == (6..10)
        && span.application == StyleApplication::Semantic(SemanticInlineStyle::Strong)));
    assert_eq!(editor.core.command_state(editor.view).unwrap().cursor(), 16);
    assert_reopens_as_displayed(editor.document(), "inline");
    let after = editor.source();
    assert_exact_undo_redo(&mut editor, "Hello world", &after, "inline");

    // The first and last paragraphs join the text around the caret.
    let mut editor = Editor::open("Hello world", Format::Markdown);
    editor.type_keys("i");
    editor.place_at("world");
    editor.paste_plain("first\n\n## Middle\n\nlast ");
    assert_eq!(editor.source(), "Hello first\n\n## Middle\n\nlast world");
    assert_eq!(editor.document().owned_text(), "Hello first\nMiddle\nlast world");
    assert_reopens_as_displayed(editor.document(), "joined edges");
}

#[test]
fn code_destinations_keep_pasted_markdown_literal() {
    for (source, needle, expected_text) in [
        ("some `code` here", "ode", "some c**b**\n\n## Hode here"),
        ("```\ncode\n```", "ode", "c**b**\n\n## Hode"),
    ] {
        let mut editor = Editor::open(source, Format::Markdown);
        editor.type_keys("i");
        editor.place_at(needle);
        editor.paste_plain("**b**\n\n## H");
        assert_eq!(editor.document().owned_text(), expected_text, "{source:?}");
        assert!(!editor.document().projection().blocks().iter().any(|block| matches!(block.kind, BlockKind::Heading(_))),
            "{source:?}: {:?}", shape(editor.document()));
        assert_reopens_as_displayed(editor.document(), source);
    }
    // A table cell takes inline Markdown but keeps block syntax literal.
    let table = "| a | b |\n| - | - |\n| c | d |";
    let mut editor = Editor::open(table, Format::Markdown);
    editor.type_keys("i");
    editor.place(editor.document().owned_text().find('c').unwrap() + 1);
    editor.paste_plain("**x** y");
    assert_eq!(editor.document().owned_text(), "a\nb\ncx y\nd");
    let mut editor = Editor::open(table, Format::Markdown);
    editor.type_keys("i");
    editor.place(editor.document().owned_text().find('c').unwrap() + 1);
    editor.paste_plain("## H\n\npara");
    assert_eq!(editor.document().owned_text(), "a\nb\nc## H\n\npara\nd");
    assert_reopens_as_displayed(editor.document(), "table cell");
}

#[test]
fn paste_and_match_style_keeps_every_line_literal() {
    let mut editor = Editor::open("", Format::Markdown);
    editor.type_keys("i");
    editor.paste_matching_style(REPORT);
    assert_eq!(editor.document().owned_text(), REPORT);
    assert!(editor.document().projection().blocks().iter()
        .all(|block| matches!(block.kind, BlockKind::Paragraph) && block.containers.is_empty()));
    assert_reopens_as_displayed(editor.document(), "matching style");
    let after = editor.source();
    assert_exact_undo_redo(&mut editor, "", &after, "matching style");

    // Indented continuation lines inside a reopened inline scope keep their
    // leading whitespace and the scope.
    for text in ["l1\n  l2", "l1\n  - l2"] {
        let mut editor = Editor::open("*it*", Format::Markdown);
        editor.place(1);
        editor.type_keys("v");
        editor.paste_matching_style(text);
        assert_eq!(editor.document().owned_text(), format!("i{text}"), "{text:?}");
        assert!(editor.document().projection().style_spans().iter()
            .any(|span| span.application == StyleApplication::Semantic(SemanticInlineStyle::Emphasis)
                && span.range.end == editor.document().text_len()), "{text:?}");
        assert_reopens_as_displayed(editor.document(), text);
    }
}

#[test]
fn normal_and_selected_markdown_paste_follow_native_paste_placement() {
    // Linewise text goes above the current line and the caret stays on it.
    let mut editor = Editor::open("first\n\nsecond line", Format::Markdown);
    editor.place_at("line");
    editor.paste_plain("## Pasted\n");
    assert_eq!(editor.source(), "first\n\n## Pasted\n\nsecond line");
    let state = editor.core.command_state(editor.view).unwrap();
    assert_eq!((state.mode(), state.cursor()), (Mode::Normal, editor.document().owned_text().find("second").unwrap()));

    // A selection is replaced, ending in Normal with the deletion in `-`.
    let mut editor = Editor::open("keep this and that", Format::Markdown);
    editor.place_at("this");
    editor.type_keys("viw");
    editor.paste_plain("- x\n- y");
    assert_eq!(editor.source(), "keep \n\n- x\n- y\n\n&#32;and that");
    let state = editor.core.command_state(editor.view).unwrap();
    assert_eq!(state.mode(), Mode::Normal);
    assert_eq!(state.register('-').unwrap().text, "this");
    assert_reopens_as_displayed(editor.document(), "selection");
}

#[test]
fn markdown_paste_into_a_large_document_stays_regional() {
    let source = "Unchanged paragraph.\n\n".repeat(5_000) + "target here\n\n" + &"After.\n\n".repeat(5_000);
    let mut editor = Editor::open(&source, Format::Markdown);
    editor.type_keys("i");
    editor.place_at("here");
    assert_regional("block paste", || editor.paste_plain(REPORT));
    assert_report_structure(&editor, "large");
    assert!(editor.source().contains(&format!("target \n\n{}\n\nhere", REPORT.trim_end())));
}

/// A copied flat bullet list stays one level, and its items accept the
/// ordinary structural list keys.
#[test]
fn a_pasted_flat_list_stays_flat_and_keeps_structural_keys() {
    const LIST: &str = "- Give candidate attempts explicit outcomes.\n- Make a validated regional-proof object.\n- Make whole-store materialization explicit.\n";
    let level = |editor: &Editor, needle: &str| {
        let document = editor.document();
        let text = document.owned_text();
        document.projection().blocks().iter()
            .find(|block| text[block.range.clone()].starts_with(needle))
            .and_then(|block| match block.kind { BlockKind::ListItem { level, .. } => Some(level), _ => None })
            .unwrap_or_else(|| panic!("{needle:?} list item in {:?}", shape(document)))
    };
    for (source, needle) in [("", ""), ("Intro", "Intro"), ("- one", "one")] {
        let mut editor = Editor::open(source, Format::Markdown);
        editor.type_keys("i");
        editor.place(editor.document().owned_text().find(needle).unwrap() + needle.len());
        editor.paste_plain(LIST);
        let context = format!("{source:?}: {:?}", editor.source());
        assert_reopens_as_displayed(editor.document(), &context);
        for item in ["Give", "Make a", "Make whole"] {
            assert_eq!(level(&editor, item), 0, "{context}");
        }

        editor.place_at("Make a");
        editor.key(Key::Tab);
        assert_eq!(level(&editor, "Make a"), 1, "Tab {context}");
        editor.key(Key::BackTab);
        assert_eq!(level(&editor, "Make a"), 0, "Shift-Tab {context}");
        editor.key(Key::Tab);
        editor.key(Key::Backspace);
        assert_eq!(level(&editor, "Make a"), 0, "Backspace unindents {context}");
        editor.key(Key::Backspace);
        let document = editor.document();
        let text = document.owned_text();
        assert!(document.projection().blocks().iter()
            .any(|block| text[block.range.clone()].starts_with("Make a") && !matches!(block.kind, BlockKind::ListItem { .. })),
            "Backspace removes top-level list treatment {context}: {:?}", shape(document));
        assert_reopens_as_displayed(editor.document(), &context);
    }
}

/// Paste and Match Style keeps indented, marker-like continuation lines
/// literal when the destination writes list or quote prefixes for them.
#[test]
fn literal_continuation_lines_stay_literal_inside_lists_and_quotes() {
    const TEXT: &str = "## H\n  - x\n1. y";
    for (source, needle) in [("text\n- list item", "item"), ("> quoted text", "text"), ("1. one\n2. two", "two")] {
        let mut editor = Editor::open(source, Format::Markdown);
        editor.type_keys("i");
        editor.place_at(needle);
        let before = editor.document().owned_text();
        let at = before.find(needle).unwrap();
        editor.paste_matching_style(TEXT);
        let context = format!("{source:?}: {:?}", editor.source());
        assert_eq!(editor.document().owned_text(), format!("{}{TEXT}{}", &before[..at], &before[at..]), "{context}");
        assert!(editor.document().projection().style_spans().is_empty(), "{context}");
        assert_reopens_as_displayed(editor.document(), &context);
        let after = editor.source();
        assert_exact_undo_redo(&mut editor, source, &after, &context);
    }
}

const BLOCKS: &str = "## H\n\npara\n\n- a\n- b\n";

/// Each pasted block's text, quote depth and whether its first container is
/// an alert.
fn pasted_blocks(editor: &Editor) -> Vec<(String, usize, bool)> {
    let document = editor.document();
    let text = document.owned_text();
    document.projection().blocks().iter()
        .filter(|block| ["H", "para", "a", "b"].contains(&&text[block.range.clone()]))
        .map(|block| (text[block.range.clone()].to_owned(), block.quote_depth,
            block.containers.first().is_some_and(|member| member.container.alert.is_some())))
        .collect()
}

#[test]
fn pasted_markdown_blocks_go_inside_the_destination_quote() {
    // (destination, caret needle and offset, expected source, quote depth, alert)
    for (source, needle, offset, expected, depth, alert) in [
        ("> here", "here", 4, "> here\n>\n> ## H\n>\n> para\n>\n> - a\n> - b", 1, false),
        ("> here", "here", 0, "> ## H\n>\n> para\n>\n> - a\n> - b\n>\n> here", 1, false),
        ("> quoted here", "here", 0, "> quoted \n>\n> ## H\n>\n> para\n>\n> - a\n> - b\n>\n> here", 1, false),
        ("> first\n>\n> ", "first", 6, "> first\n>\n> ## H\n>\n> para\n>\n> - a\n> - b", 1, false),
        ("> here\n\nafter", "here", 4, "> here\n>\n> ## H\n>\n> para\n>\n> - a\n> - b\n\nafter", 1, false),
        ("> [!NOTE]\n> body here", "here", 0,
            "> [!NOTE]\n> body \n>\n> ## H\n>\n> para\n>\n> - a\n> - b\n>\n> here", 1, true),
        ("> outer\n>\n> > inner here", "here", 0,
            "> outer\n>\n> > inner \n> >\n> > ## H\n> >\n> > para\n> >\n> > - a\n> > - b\n> >\n> > here", 2, false),
        ("> x\r\n>\r\n> here", "here", 4, "> x\r\n>\r\n> here\r\n>\r\n> ## H\r\n>\r\n> para\r\n>\r\n> - a\r\n> - b", 1, false),
    ] {
        let mut editor = Editor::open(source, Format::Markdown);
        editor.type_keys("i");
        let at = editor.document().owned_text().find(needle).unwrap() + offset;
        editor.place(at);
        editor.paste_plain(BLOCKS);
        let context = format!("{source:?} at {needle:?}+{offset}");
        assert_eq!(editor.source(), expected, "{context}");
        assert_eq!(pasted_blocks(&editor), ["H", "para", "a", "b"].map(|text| (text.to_owned(), depth, alert)), "{context}");
        assert_reopens_as_displayed(editor.document(), &context);
        assert_exact_undo_redo(&mut editor, source, expected, &context);
    }
}

#[test]
fn clipboard_register_puts_interpret_markdown_like_native_paste() {
    // `"*P` and `"+P` put where Native Paste does in Normal mode (gVim's
    // `gP`), so their results are identical.
    for (source, needle) in [("Intro here.", "here"), ("> quoted here", "here"), ("- one\n- two", "two"), ("```\ncode\n```", "code")] {
        for text in [BLOCKS, "**bold** words", "x\n```\ny"] {
            let mut native = Editor::open(source, Format::Markdown);
            native.place_at(needle);
            native.paste_plain(text);
            for register in ['*', '+'] {
                let mut put = Editor::open(source, Format::Markdown);
                put.place_at(needle);
                put.put_clipboard(&format!("\"{register}P"), text);
                let context = format!("{source:?} {text:?} {register}");
                assert_eq!(put.source(), native.source(), "{context}");
                assert_eq!(put.document().owned_text(), native.document().owned_text(), "{context}");
                assert_reopens_as_displayed(put.document(), &context);
                let after = put.source();
                assert_exact_undo_redo(&mut put, source, &after, &context);
            }
        }
    }
    // `p` puts linewise text below the current line and characterwise text
    // after the caret's character.
    for (source, keys, text, expected) in [
        ("> first\n>\n> last", "\"*p", BLOCKS, "> first\n>\n> ## H\n>\n> para\n>\n> - a\n> - b\n>\n> last"),
        ("Hello world", "0\"+p", "**ey**", "H**ey**ello world"),
    ] {
        let mut editor = Editor::open(source, Format::Markdown);
        editor.put_clipboard(keys, text);
        assert_eq!(editor.source(), expected, "{source:?} {keys}");
        assert_reopens_as_displayed(editor.document(), source);
        assert_exact_undo_redo(&mut editor, source, expected, source);
    }
}

#[test]
fn clipboard_register_put_over_a_selection_interprets_markdown() {
    for (keys, unnamed) in [("v$\"*p", Some("here")), ("v$\"*P", None)] {
        let mut editor = Editor::open("> quoted here", Format::Markdown);
        editor.place_at("here");
        editor.put_clipboard(keys, BLOCKS);
        assert_eq!(editor.source(), "> quoted \n>\n> ## H\n>\n> para\n>\n> - a\n> - b", "{keys}");
        assert_eq!(pasted_blocks(&editor).len(), 4, "{keys}");
        let state = editor.core.command_state(editor.view).unwrap();
        assert_eq!(state.mode(), Mode::Normal, "{keys}");
        assert_eq!(state.register('"').map(|value| value.text.as_str()).filter(|text| !text.is_empty()), unnamed, "{keys}: unnamed register");
        assert_reopens_as_displayed(editor.document(), keys);
    }
}

#[test]
fn pasting_into_code_shows_the_pasted_text_literally() {
    for (source, text) in [
        ("```\ncode here\n```", "x\n```\ny"),
        ("> ```\n> code here\n> ```", "# a\n````\n- b"),
        ("    code here", "a\n\n*b*"),
        ("Text `span here` end", "a ` b"),
    ] {
        for native in [true, false] {
            let mut editor = Editor::open(source, Format::Markdown);
            let before = editor.document().owned_text();
            let at = before.find("here").unwrap();
            editor.place(at);
            if native { editor.paste_plain(text) } else { editor.put_clipboard("\"*P", text) }
            let context = format!("{source:?} {text:?} native={native}");
            assert_eq!(editor.document().owned_text(), format!("{}{text}{}", &before[..at], &before[at..]), "{context}");
            assert_reopens_as_displayed(editor.document(), &context);
            let after = editor.source();
            assert_exact_undo_redo(&mut editor, source, &after, &context);
        }
    }
}

#[test]
fn spaces_at_the_edges_of_a_pasted_partial_paragraph_stay_visible() {
    for (keys, text, expected, shown) in [
        ("A", " **there**", "Hello world **there**", "Hello world there"),
        ("I", "**Hi** ", "**Hi** Hello world", "Hi Hello world"),
        ("A", "\n\nnext\n\n**b** ", "Hello world\n\nnext\n\n**b** ", "Hello world\nnext\nb "),
    ] {
        for native in [true, false] {
            let mut editor = Editor::open("Hello world", Format::Markdown);
            if native {
                editor.type_keys(keys);
                editor.paste_plain(text);
            } else {
                // `"+p` after the last character, `"+P` before the first.
                editor.type_keys(if keys == "A" { "$" } else { "0" });
                editor.put_clipboard(if keys == "A" { "\"+p" } else { "\"+P" }, text);
            }
            let context = format!("{text:?} native={native}");
            assert_eq!(editor.source(), expected, "{context}");
            assert_eq!(editor.document().owned_text(), shown, "{context}");
            assert_reopens_as_displayed(editor.document(), &context);
            assert_exact_undo_redo(&mut editor, "Hello world", expected, &context);
        }
    }
}
