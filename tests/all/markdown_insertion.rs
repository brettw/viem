//! Structural insertions must preserve the inline context of both surviving
//! sides. Comparing text alone misses an opener stranded on the previous row.
use crate::support::{assert_exact_undo_redo, assert_reopens_as_displayed, Editor};
use viem_core::command::{InputEvent, Key};
use viem_core::document::{
    Document, Encoding, Format, ListStyle, StyleApplication, StyleNamespace, TableEditIntent,
};
use viem_core::CoreEvent;

const BODIES: &[&str] = &[
    "abc",
    "<span></span>abc",
    "<span id='keep'></span>abc",
    "<span id='keep'>abc</span>",
    "<strong id='keep'>abc</strong>",
    "<EM>abc</EM>",
    "<u>abc</u>",
    "<b><i>abc</i></b>",
    "<a href='dest'>abc</a>",
    "[abc](dest)",
    "**abc**",
    "<span></span>**abc**",
    "<u>**abc**</u>",
    "**<u id='keep'>abc</u>**",
    "[**abc**](dest)",
    "<strong>a</strong><em>bc</em>",
    "a<span id='keep'></span>bc",
    "abc<span id='keep'></span>",
];

fn context(d: &Document, i: usize) -> (Vec<StyleApplication>, Option<String>) {
    let styles = d
        .projection()
        .style_spans()
        .iter()
        .filter(|s| s.range.contains(&i))
        .map(|s| s.application.clone())
        .collect();
    (styles, d.link_at(d.text_point(i).unwrap()).unwrap())
}

fn check_survivors(editor: &mut Editor, source: &str, case: &str) {
    let open = |s: &str| {
        Document::from_bytes(s.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown).unwrap()
    };
    let before = open(source);
    let saved = editor.source();
    let fresh = open(&saved);
    assert_reopens_as_displayed(editor.document(), case);
    assert_eq!(
        saved.matches("id='keep'").count(),
        source.matches("id='keep'").count(),
        "{case}: {saved:?}"
    );
    for d in [editor.document(), &fresh] {
        for (i, ch) in "abc".char_indices() {
            let at = d
                .owned_text()
                .find(ch)
                .unwrap_or_else(|| panic!("{case} lost {ch}: {saved:?}"));
            assert_eq!(
                context(d, at),
                context(&before, i),
                "{case} at {ch}: {saved:?}"
            );
        }
    }
    assert_exact_undo_redo(editor, source, &saved, case);
}

fn edit(editor: &mut Editor, at: usize, action: &str, case: &str) {
    if !matches!(action, "o" | "O") {
        editor.type_keys("i");
    }
    editor.place(at);
    let expected = editor.core.list_selection_identity(editor.view).unwrap();
    let event = match action {
        "Enter" => CoreEvent::Input(InputEvent::Key(Key::Enter)),
        "Hard" => CoreEvent::Input(InputEvent::Key(Key::ShiftEnter)),
        "Continue" => CoreEvent::Input(InputEvent::Key(Key::AltEnter)),
        "Table" | "HTML" => CoreEvent::TableEdit {
            document: editor.document().id(),
            revision: editor.document().revision(),
            intent: if action == "Table" {
                TableEditIntent::Insert {
                    range: at..at,
                    columns: 2,
                    body_rows: 1,
                }
            } else {
                TableEditIntent::InsertHeaderless {
                    range: at..at,
                    columns: 2,
                    body_rows: 1,
                }
            },
        },
        "Heading1" | "Block quote" | "Comment" | "Code Block" => CoreEvent::AssignNamedStyle {
            expected,
            style_sheet_revision: editor.document().projection().style_sheet().revision,
            namespace: if action == "Comment" {
                StyleNamespace::Character
            } else {
                StyleNamespace::Block
            },
            style: action.into(),
        },
        "Bullet" | "Numbered" => CoreEvent::SetListStyle {
            expected,
            style: Some(if action == "Bullet" {
                ListStyle::Bullet
            } else {
                ListStyle::Numbered
            }),
        },
        "InlinePaste" => return editor.paste_plain("x"),
        "Paste" => {
            editor.paste_plain("## X\n");
            return;
        }
        _ => {
            editor.type_keys(action);
            return;
        }
    };
    editor
        .core
        .handle_with_layout(editor.view, event)
        .unwrap_or_else(|e| panic!("{case}: {e:?}"));
}

#[test]
fn table_insertions_keep_both_sides_and_their_inline_semantics() {
    for prefix in ["", "> ", "- ", "- [ ] ", "# "] {
        for body in BODIES
            .iter()
            .copied()
            .chain(["<kbd>abc</kbd>", "<code>abc</code>"])
        {
            for at in [0, 1, 3] {
                for action in ["Table", "HTML"] {
                    let src = format!("{prefix}{body}");
                    let case = format!("{action} at {at} in {src:?}");
                    let mut editor = Editor::open(&src, Format::Markdown);
                    edit(&mut editor, at, action, &case);
                    let d = editor.document();
                    let table = &d.projection().tables()[0];
                    assert_eq!(table.html.is_some(), action == "HTML", "{case}");
                    assert_eq!(
                        editor.core.command_state(editor.view).unwrap().cursor(),
                        table.rows[0].cells[0].range.start,
                        "{case}"
                    );
                    assert_eq!(
                        d.owned_text()[..table.range.start].trim_end_matches('\n'),
                        &"abc"[..at],
                        "{case}"
                    );
                    assert_eq!(
                        d.owned_text()[table.range.end..].trim_start_matches('\n'),
                        &"abc"[at..],
                        "{case}"
                    );
                    check_survivors(&mut editor, &src, &case);
                }
            }
        }
    }
}

#[test]
fn split_and_open_keep_the_inline_scopes_of_each_paragraph() {
    for prefix in ["", "- ", "1. ", "- [ ] ", "> "] {
        for body in BODIES {
            for (at, action) in [
                (0, "Enter"),
                (1, "Enter"),
                (3, "Enter"),
                (0, "O"),
                (0, "o"),
                (1, "Hard"),
                (1, "Continue"),
            ] {
                if action == "Continue" && matches!(prefix, "" | "> ") {
                    continue;
                }
                let src = format!("{prefix}{body}");
                let case = format!("{action} at {at} in {src:?}");
                let mut editor = Editor::open(&src, Format::Markdown);
                edit(&mut editor, at, action, &case);
                let mut expected = "abc".to_owned();
                expected.insert(if action == "o" { 3 } else { at }, '\n');
                assert_eq!(
                    editor.document().owned_text(),
                    expected,
                    "{case}: {:?}",
                    editor.source()
                );
                if matches!(prefix, "- " | "1. " | "- [ ] ")
                    && matches!(action, "Enter" | "O" | "o")
                {
                    assert!(
                        editor
                            .document()
                            .projection()
                            .blocks()
                            .iter()
                            .all(|b| matches!(
                                b.kind,
                                viem_core::document::BlockKind::ListItem { .. }
                            )),
                        "{case}: {:?}",
                        editor.source()
                    );
                }
                check_survivors(&mut editor, &src, &case);
            }
        }
    }
}

#[test]
fn structural_insertions_balance_scopes_across_existing_hard_breaks() {
    for (open, close) in [
        ("<strong id='keep'>", "</strong>"),
        ("<a href='dest'>", "</a>"),
        ("**", "**"),
        ("[", "](dest)"),
    ] {
        for separator in ["<br>", "  \n"] {
            let src = format!("{open}ab{separator}cd{close}");
            let before = Editor::open(&src, Format::Markdown);
            assert_eq!(before.document().owned_text(), "ab\ncd", "{src:?}");
            for at in [1, 4] {
                for action in ["Enter", "Table", "Comment"] {
                    let case = format!("{action} at {at} in {src:?}");
                    let mut editor = Editor::open(&src, Format::Markdown);
                    edit(&mut editor, at, action, &case);
                    let saved = editor.source();
                    let fresh = Editor::open(&saved, Format::Markdown);
                    assert_reopens_as_displayed(editor.document(), &case);
                    assert_eq!(
                        saved.matches("id='keep'").count(),
                        src.matches("id='keep'").count(),
                        "{case}"
                    );
                    for doc in [editor.document(), fresh.document()] {
                        let text = doc.owned_text();
                        assert!(
                            text.starts_with(&"ab\ncd"[..at]) && text.ends_with(&"ab\ncd"[at..]),
                            "{case}: {saved:?}"
                        );
                        assert!(text.len() > "ab\ncd".len(), "{case}");
                        for i in [0, 1, 3, 4] {
                            let offset = if i < at {
                                i
                            } else {
                                i + text.len() - "ab\ncd".len()
                            };
                            assert_eq!(
                                context(doc, offset),
                                context(before.document(), i),
                                "{case}: {saved:?}"
                            );
                        }
                    }
                    assert_exact_undo_redo(&mut editor, &src, &saved, &case);
                }
            }
        }
    }
}

#[test]
fn typed_prefixes_match_paragraph_actions_before_inline_markup() {
    for body in BODIES {
        for (shortcut, action) in [
            ("# ", "Heading1"),
            ("> ", "Block quote"),
            ("- ", "Bullet"),
            ("1. ", "Numbered"),
        ] {
            for input in [shortcut, action] {
                let mut editor = Editor::open(body, Format::Markdown);
                let case = format!("{input:?} before {body}");
                edit(&mut editor, 0, input, &case);
                assert_eq!(editor.source(), format!("{shortcut}{body}"), "{case}");
                assert_eq!(editor.document().owned_text(), "abc", "{case}");
                check_survivors(&mut editor, body, &case);
            }
        }
    }
}

#[test]
fn comments_and_block_pastes_preserve_wrapped_text() {
    for body in BODIES
        .iter()
        .copied()
        .chain(["<code>abc</code>", "<kbd>abc</kbd>"])
    {
        for action in ["Comment", "Paste"] {
            for at in [0, 1, 3] {
                if action == "Paste" && (body.starts_with("<code>") || body.starts_with("<kbd>")) {
                    continue;
                }
                let mut editor = Editor::open(body, Format::Markdown);
                let case = format!("{action} at {at} in {body}");
                edit(&mut editor, at, action, &case);
                if action == "Comment" {
                    assert_eq!(
                        editor.document().owned_text(),
                        format!("{}<!--  -->{}", &"abc"[..at], &"abc"[at..]),
                        "{case}"
                    );
                } else {
                    assert!(
                        editor
                            .document()
                            .projection()
                            .blocks()
                            .iter()
                            .any(|b| b.style.0 == "Heading2"),
                        "{case}: {:?}",
                        editor.source()
                    );
                }
                check_survivors(&mut editor, body, &case);
            }
        }
    }
}

#[test]
fn alert_assignment_leaves_the_inline_source_unchanged() {
    use viem_core::document::AlertKind;
    for body in BODIES {
        let mut editor = Editor::open(body, Format::Markdown);
        let expected = editor.core.list_selection_identity(editor.view).unwrap();
        editor
            .core
            .handle_with_layout(
                editor.view,
                CoreEvent::SetAlert {
                    expected,
                    kind: Some(AlertKind::Note),
                },
            )
            .unwrap();
        assert_eq!(editor.source(), format!("> [!NOTE]\n> {body}"));
        assert_eq!(
            editor.document().projection().blocks()[0].containers[0]
                .container
                .alert,
            Some(AlertKind::Note)
        );
        check_survivors(&mut editor, body, body);
    }
}

#[test]
fn pasting_a_block_keeps_the_empty_body() {
    for prefix in ["", "> "] {
        let source = format!("{prefix}<span id='keep'></span>\n");
        let mut editor = Editor::open(&source, Format::Markdown);
        editor.type_keys("i");
        editor.paste_plain("## X\n");
        let saved = editor.source();
        assert!(saved.ends_with(&source), "{saved:?}");
        assert_eq!(
            editor.document().projection().blocks()[0].style.0,
            "Heading2",
            "{saved:?}"
        );
        assert_reopens_as_displayed(editor.document(), &saved);
        assert_exact_undo_redo(&mut editor, &source, &saved, &saved);
    }
}

#[test]
fn standalone_anchors_stay_on_their_original_side_of_fenced_code() {
    let anchor = "<span id='keep'></span>";
    for (left, right) in [(anchor, ""), ("", anchor)] {
        let src = format!("{left}abc{right}");
        for action in ["~~~", "Code Block"] {
            let mut editor = Editor::open(&src, Format::Markdown);
            edit(&mut editor, 0, action, &src);
            let saved = editor.source();
            let code = editor
                .document()
                .projection()
                .blocks()
                .iter()
                .find(|b| b.style.0 == "Code Block")
                .unwrap_or_else(|| panic!("{action} in {src:?}: {saved:?}"));
            assert_eq!(&editor.document().owned_text()[code.range.clone()], "abc");
            assert_eq!(
                editor.core.command_state(editor.view).unwrap().cursor(),
                code.range.start,
                "{action} in {src}"
            );
            assert!(
                saved.starts_with(left) && saved.ends_with(right),
                "{saved:?}"
            );
            assert_eq!(saved.matches(anchor).count(), 1);
            assert_eq!(
                context(editor.document(), code.range.start).0,
                [StyleApplication::Semantic(
                    viem_core::document::SemanticInlineStyle::Code
                )]
            );
            assert_reopens_as_displayed(editor.document(), &saved);
            assert_exact_undo_redo(&mut editor, &src, &saved, &saved);
        }
    }
}

#[test]
fn code_conversion_cannot_discard_an_anchor_on_a_nonempty_element() {
    let src = "<span id='keep'>abc</span>";
    let mut editor = Editor::open(src, Format::Markdown);
    let revision = editor.document().revision();
    let expected = editor.core.list_selection_identity(editor.view).unwrap();
    let event = CoreEvent::AssignNamedStyle {
        expected,
        style_sheet_revision: editor.document().projection().style_sheet().revision,
        namespace: StyleNamespace::Block,
        style: "Code Block".into(),
    };
    assert!(editor.core.handle(editor.view, event).is_err());
    assert_eq!(editor.document().revision(), revision);
    assert_eq!(editor.source(), src);
    assert!(!editor.document().history_status().can_undo);
    editor.type_keys("i~~~");
    assert_eq!(editor.document().owned_text(), "~~~abc");
    assert!(editor.source().contains("id='keep'"));
}

#[test]
fn split_html_in_markdown_cells_keeps_a_single_anchor_and_both_styles() {
    for (body, expected) in [
        (
            "<strong id='keep'>abc</strong>",
            "<strong id='keep'>a</strong>\n\n<strong>bc</strong>",
        ),
        (
            "<a href='x'>abc</a>",
            "<a href='x'>a</a>\n\n<a href='x'>bc</a>",
        ),
    ] {
        let wrap = |body: &str| format!("<table><tr><td>\n\n{body}\n\n</td></tr></table>");
        let source = wrap(body);
        let mut editor = Editor::open(&source, Format::Markdown);
        edit(&mut editor, 1, "Enter", &source);
        assert_eq!(editor.source(), wrap(expected));
        check_survivors(&mut editor, &source, &source);
    }
}

#[test]
fn splits_preserve_original_spelling_across_encodings_and_line_endings() {
    use viem_core::document::FileFormat;
    use viem_core::layout::MockTextMeasurementProvider;
    use viem_core::Core;
    for encoding in [
        Encoding::Utf8,
        Encoding::Utf16Le,
        Encoding::Utf16Be,
        Encoding::Latin1,
    ] {
        let encode = |s: &str| -> Vec<u8> {
            match encoding {
                Encoding::Utf8 => s.as_bytes().to_vec(),
                Encoding::Utf16Le => s.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                Encoding::Utf16Be => s.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                Encoding::Latin1 => s.chars().map(|ch| ch as u8).collect(),
            }
        };
        let bom = if encoding == Encoding::Latin1 {
            ""
        } else {
            "\u{feff}"
        };
        let original = encode(&format!("{bom}- <STRONG id='é'>abc</STRONG>\r\n\nnext"));
        let wanted = encode(&format!(
            "{bom}- <STRONG id='é'>a</STRONG>\r\n- <strong>bc</STRONG>\r\n\nnext"
        ));
        let open = |bytes| {
            Document::from_bytes_with_file_format(
                bytes,
                encoding,
                Format::Markdown,
                FileFormat::Dos,
            )
            .unwrap()
        };
        let mut core = Core::new(open(original.clone()));
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        let mut editor = Editor { core, view };
        edit(&mut editor, 1, "Enter", "encoded list split");
        assert_eq!(editor.document().source_bytes(), wanted, "{encoding:?}");
        assert_eq!(editor.document().owned_text(), open(wanted.clone()).owned_text());
        editor.key(Key::Escape);
        editor.undo();
        assert_eq!(editor.document().source_bytes(), original);
        editor.redo();
        assert_eq!(editor.document().source_bytes(), wanted);
    }
}

#[test]
fn splitting_reference_definition_text_keeps_the_dependent_link() {
    let src = "[a][ref]\n\n[ref]: https://example.com";
    for action in ["Enter", "Table"] {
        let mut editor = Editor::open(src, Format::Markdown);
        edit(&mut editor, 14, action, src);
        let saved = editor.source();
        assert_reopens_as_displayed(editor.document(), &saved);
        let reopened = Editor::open(&saved, Format::Markdown);
        for doc in [editor.document(), reopened.document()] {
            assert_eq!(
                doc.link_at(doc.text_point(0).unwrap()).unwrap().as_deref(),
                Some("https://example.com"),
                "{action}: {saved:?}"
            );
        }
        assert_exact_undo_redo(&mut editor, src, &saved, &saved);
    }
}

const EDGES: &[&str] = &[
    "abc",
    "**abc**",
    "_abc_",
    "~~abc~~",
    "`abc`",
    "[abc](d)",
    "<u>abc</u>",
    "<strong id='keep'>abc</strong>",
];
const CONTAINERS: &[&str] = &[
    "",
    "- ",
    "- q\n  - ",
    "> ",
    "- > ",
    "> - ",
    "- q\n\n  ",
    "> q\n>\n> ",
    "- [ ] ",
];

fn path(doc: &Document, at: usize) -> Vec<viem_core::document::ContainerKind> {
    doc.projection()
        .blocks()
        .iter()
        .find(|b| b.range.contains(&at))
        .unwrap()
        .containers
        .iter()
        .map(|m| m.container.kind)
        .collect()
}

// "# " after a GFM checkbox is literal item text, not a heading.
fn leaves() -> impl Iterator<Item = String> {
    CONTAINERS.iter().flat_map(|prefix| {
        std::iter::once(prefix.to_string())
            .chain((!prefix.contains("[ ]")).then(|| format!("{prefix}# ")))
    })
}

fn check_leaf_actions(prefix: &str, action: &str, at_end: bool) {
    for body in EDGES {
        let src = format!("{prefix}{body}");
        let mut e = Editor::open(&src, Format::Markdown);
        let original = Editor::open(&src, Format::Markdown);
        let d = original.document();
        let start = d.owned_text().find("abc").unwrap();
        let at = start + if at_end { 3 } else { 0 };
        let case = format!("{action} at {at} in {src:?}");
        edit(&mut e, at, action, &case);
        if matches!(action, "o" | "O") {
            e.type_keys("x");
        }
        let saved = e.source();
        let fresh = Editor::open(&saved, Format::Markdown);
        assert_reopens_as_displayed(e.document(), &case);
        for doc in [e.document(), fresh.document()] {
            let pos = doc
                .owned_text()
                .find("abc")
                .unwrap_or_else(|| panic!("{case}: {saved:?}"));
            assert_eq!(path(doc, pos), path(d, start), "{case}: {saved:?}");
            assert_eq!(context(doc, pos), context(d, start), "{case}: {saved:?}");
            let leaf = doc
                .projection()
                .blocks()
                .iter()
                .find(|b| b.range.contains(&pos))
                .unwrap();
            if prefix.contains('#') {
                assert_eq!(leaf.style.0, "Heading1", "{case}: {saved:?}");
            }
            if matches!(action, "o" | "O") {
                let x = doc
                    .owned_text()
                    .find('x')
                    .unwrap_or_else(|| panic!("{case}: {saved:?}"));
                assert_eq!(path(doc, x), path(d, start), "{case}: {saved:?}");
                assert_eq!(context(doc, x), (vec![], None), "{case}: {saved:?}");
                assert!(saved.contains(body), "{case}: {saved:?}");
            } else if action == "Table" {
                let t = &doc.projection().tables()[0];
                assert_eq!(t.range.start < pos, !at_end, "{case}: {saved:?}");
            } else {
                let mut expected = d.owned_text();
                expected.insert(at, '\n');
                assert_eq!(doc.owned_text(), expected, "{case}: {saved:?}");
                assert_eq!(
                    leaf.range.contains(&at),
                    action == "Hard",
                    "{case}: {saved:?}"
                );
            }
        }
        assert_exact_undo_redo(&mut e, &src, &saved, &case);
    }
}

#[test]
fn opening_above_and_below_retains_nested_owners_and_closes_inline_scopes() {
    for prefix in leaves() {
        for action in ["o", "O"] {
            check_leaf_actions(&prefix, action, false);
        }
    }
}

#[test]
fn enter_before_a_continuation_retains_its_item() {
    for action in ["Enter", "O"] {
        for body in EDGES {
            let src = format!("- q\n\n  {body}");
            let mut e = Editor::open(&src, Format::Markdown);
            edit(&mut e, 2, action, &src);
            let saved = e.source();
            assert_eq!(e.document().owned_text(), "q\n\nabc", "{action}: {saved:?}");
            assert!(
                saved.ends_with(&format!("\n  {body}")),
                "{action}: {saved:?}"
            );
            for b in &e.document().projection().blocks()[1..] {
                assert!(
                    matches!(
                        b.kind,
                        viem_core::document::BlockKind::ListItem {
                            item_start: false,
                            ..
                        }
                    ),
                    "{action}: {saved:?}"
                );
            }
            assert_reopens_as_displayed(e.document(), &src);
            assert_exact_undo_redo(&mut e, &src, &saved, &src);
        }
    }
}

#[test]
fn enter_keeps_the_surviving_leaf_in_its_container() {
    for prefix in leaves() {
        for end in [false, true] {
            check_leaf_actions(&prefix, "Enter", end);
        }
    }
}

#[test]
fn tables_beside_leaves_preserve_their_containers() {
    for prefix in leaves() {
        for end in [false, true] {
            check_leaf_actions(&prefix, "Table", end);
        }
    }
}

#[test]
fn hard_breaks_keep_heading_and_item_ownership() {
    for prefix in leaves() {
        for end in [false, true] {
            check_leaf_actions(&prefix, "Hard", end);
        }
    }
}

#[test]
fn linewise_put_preserves_exact_link_syntax() {
    for body in ["[abc](d)", "[**abc**](<d> 'label')", "[abc](./file.md)"] {
        for keys in ["yyP", "yyp"] {
            let mut e = Editor::open(body, Format::Markdown);
            e.type_keys(keys);
            let saved = e.source();
            assert_eq!(saved, format!("{body}\n\n{body}"), "{keys}");
            assert_reopens_as_displayed(e.document(), &saved);
            assert_exact_undo_redo(&mut e, body, &saved, keys);
        }
    }
}

#[test]
fn typing_and_inline_paste_work_at_both_edges_in_nested_containers() {
    for prefix in leaves() {
        for body in EDGES {
            let src = format!("{prefix}{body}");
            for end in [false, true] {
                for paste in [false, true] {
                    let mut e = Editor::open(&src, Format::Markdown);
                    let start = e.document().owned_text().find("abc").unwrap();
                    let at = start + if end { 3 } else { 0 };
                    let mut expected = e.document().owned_text();
                    let owner = path(e.document(), start);
                    let old = context(e.document(), start);
                    expected.insert(at, 'x');
                    e.type_keys("i");
                    e.place(at);
                    if paste {
                        e.paste_plain("x");
                    } else {
                        e.type_keys("x");
                    }
                    let saved = e.source();
                    let case = format!("paste={paste} at {at} in {src:?}: {saved:?}");
                    assert_eq!(e.document().owned_text(), expected, "{case}");
                    assert_eq!(path(e.document(), at), owner, "{case}");
                    assert_eq!(context(e.document(), start + 1), old, "{case}");
                    assert_reopens_as_displayed(e.document(), &case);
                    assert_exact_undo_redo(&mut e, &src, &saved, &case);
                }
            }
        }
    }
}

#[test]
fn row_copies_preserve_inline_semantics_in_nested_containers() {
    for prefix in leaves() {
        for body in EDGES.iter().filter(|b| !b.contains("id=")) {
            let src = format!("{prefix}{body}");
            for keys in ["yyP", "yyp", ":t.\n"] {
                let mut e = Editor::open(&src, Format::Markdown);
                let start = e.document().owned_text().find("abc").unwrap();
                let owner = path(e.document(), start);
                let old = context(e.document(), start);
                let expected = format!("{}\nabc", e.document().owned_text());
                e.place(start);
                e.type_keys(keys);
                let saved = e.source();
                let case = format!("{keys:?} in {src:?}: {saved:?}");
                assert_eq!(e.document().owned_text(), expected, "{case}");
                for at in [start, start + 4] {
                    assert_eq!(path(e.document(), at), owner, "{case}");
                    assert_eq!(context(e.document(), at), old, "{case}");
                }
                assert_reopens_as_displayed(e.document(), &case);
                assert_exact_undo_redo(&mut e, &src, &saved, &case);
            }
        }
    }
}

const FENCES: &[(&str, &str)] = &[
    ("", ""),
    ("- ", "  "),
    ("> ", "> "),
    ("- > ", "  > "),
    ("- q\n  - ", "    "),
];

#[test]
fn insertion_and_copy_inside_fences_keep_markers_literal() {
    for (opening, continuation) in FENCES {
        for body in EDGES {
            let src = format!("{opening}~~~\n{continuation}{body}\n{continuation}~~~");
            for (action, end) in [
                ("x", false),
                ("x", true),
                ("InlinePaste", false),
                ("InlinePaste", true),
                ("Enter", false),
                ("Enter", true),
                ("Hard", false),
                ("Hard", true),
                ("O", false),
                ("o", true),
                ("yyP", false),
                ("yyp", true),
                (":t.\n", true),
            ] {
                let mut e = Editor::open(&src, Format::Markdown);
                let start = e.document().owned_text().find(body).unwrap();
                let at = if end { start + body.len() } else { start };
                let owner = path(e.document(), start);
                let case = format!("{action:?} at {at} in {src:?}");
                let mut expected = e.document().owned_text();
                if matches!(action, "yyP" | "yyp" | ":t.\n") {
                    e.place(start);
                    e.type_keys(action);
                    expected.push_str(&format!("\n{body}"));
                } else {
                    edit(
                        &mut e,
                        if action == "o" { start } else { at },
                        action,
                        &case,
                    );
                    expected.insert(
                        at,
                        if matches!(action, "x" | "InlinePaste") {
                            'x'
                        } else {
                            '\n'
                        },
                    );
                }
                let saved = e.source();
                assert_eq!(e.document().owned_text(), expected, "{case}: {saved:?}");
                for (pos, _) in expected.match_indices(body) {
                    assert_eq!(path(e.document(), pos), owner, "{case}: {saved:?}");
                }
                assert_reopens_as_displayed(e.document(), &case);
                assert_exact_undo_redo(&mut e, &src, &saved, &case);
            }
        }
    }
}

#[test]
fn fenced_lines_keep_literal_markup_until_explicit_exit() {
    for (opening, continuation) in FENCES {
        for body in EDGES {
            let src = format!("{opening}~~~\n{continuation}{body}\n{continuation}~~~");
            let mut e = Editor::open(&src, Format::Markdown);
            let start = e.document().owned_text().find(body).unwrap();
            assert!(!e.document().can_insert_table(start..start));
            let mut outer = path(e.document(), start);
            assert_eq!(
                outer.pop(),
                Some(viem_core::document::ContainerKind::CodeBlock)
            );
            e.type_keys("i");
            e.place(start + body.len());
            for _ in 0..3 {
                e.key(Key::Enter);
            }
            e.type_keys("x");
            let saved = e.source();
            let x = start + body.len() + 1;
            assert_eq!(
                &e.document().owned_text()[start..],
                format!("{body}\nx"),
                "{src:?}: {saved:?}"
            );
            assert_eq!(path(e.document(), x), outer, "{src:?}: {saved:?}");
            assert_eq!(context(e.document(), x), (vec![], None), "{src:?}");
            assert!(saved.contains(body), "{src:?}: {saved:?}");
            assert_reopens_as_displayed(e.document(), &src);
            assert_exact_undo_redo(&mut e, &src, &saved, &src);
        }
    }
}

#[test]
fn cell_edge_insertions_keep_the_grid_and_the_other_cell() {
    for body in EDGES {
        let html = format!("<table><tr><td>\n\n{body}\n\n</td><td>z</td></tr><tr><td>y</td><td>w</td></tr></table>");
        for src in [format!("| {body} | z |\n| --- | --- |\n| y | w |"), html] {
            for (action, at) in [
                ("o", 0),
                ("O", 0),
                ("Enter", 0),
                ("Enter", 3),
                ("Hard", 0),
                ("Hard", 3),
                ("x", 0),
                ("x", 3),
                ("InlinePaste", 0),
                ("InlinePaste", 3),
            ] {
                let mut e = Editor::open(&src, Format::Markdown);
                let case = format!("{action} at {at} in {src:?}");
                let old = context(e.document(), 1);
                assert!(!e.document().can_insert_table(at..at));
                edit(&mut e, at, action, &case);
                let saved = e.source();
                let d = e.document();
                let table = &d.projection().tables()[0];
                let first = &table.rows[0].cells[0];
                let inserted = if matches!(action, "x" | "InlinePaste") {
                    "x"
                } else {
                    "\n"
                };
                let wanted = if at == 3 || action == "o" {
                    format!("abc{inserted}")
                } else {
                    format!("{inserted}abc")
                };
                assert_eq!(&d.owned_text()[first.range.clone()], wanted, "{case}: {saved:?}");
                assert_eq!(
                    &d.owned_text()[table.rows[0].cells[1].range.clone()],
                    "z",
                    "{case}: {saved:?}"
                );
                assert_eq!(
                    context(d, d.owned_text().find("abc").unwrap() + 1),
                    old,
                    "{case}: {saved:?}"
                );
                assert_reopens_as_displayed(d, &case);
                assert_exact_undo_redo(&mut e, &src, &saved, &case);
            }
        }
    }
}

#[test]
fn headerless_table_and_retained_body_belong_to_the_same_task() {
    let src = "- [x] **abc**";
    let mut editor = Editor::open(src, Format::Markdown);
    let owner = path(editor.document(), 0);
    edit(&mut editor, 0, "HTML", src);
    let saved = editor.source();
    let doc = editor.document();
    assert_eq!(doc.projection().blocks()[0].task_checkbox, Some(true));
    let table = &doc.projection().tables()[0];
    let item = |at| {
        doc.projection()
            .blocks()
            .iter()
            .find(|b| b.range.start <= at && at <= b.range.end)
            .unwrap()
            .containers
            .iter()
            .rev()
            .find(|m| m.container.kind == viem_core::document::ContainerKind::ListItem)
            .unwrap()
            .container
            .id
    };
    let at = doc.owned_text().find("abc").unwrap();
    assert_eq!(path(doc, at), owner, "{saved:?}");
    assert_eq!(item(0), item(table.range.start), "{saved:?}");
    assert_eq!(item(0), item(at), "{saved:?}");
    check_survivors(&mut editor, src, src);
}

#[test]
fn pasting_a_copied_paragraph_separator_keeps_the_destination_container() {
    use viem_core::command::clipboard::{
        ClipboardCommandContext, ClipboardGeneration, ClipboardSnapshot, ClipboardTarget,
    };
    for (src, at) in [
        ("> a\n>\n> b", 0),
        ("> a\n>\n> b", 2),
        ("- a\n\n  > q\n\n  ```\n  c\n  ```\n\n- b", 1),
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        let mut expected = e.document().owned_text();
        let original = expected
            .match_indices(['a', 'b', 'q', 'c'])
            .map(|(i, _)| (i, path(e.document(), i)))
            .collect::<Vec<_>>();
        e.type_keys("i");
        e.place(1);
        e.core
            .handle(
                e.view,
                CoreEvent::PlaceCursor {
                    document_revision: e.document().revision(),
                    text_offset: 2,
                    affinity: viem_core::document::BoundaryAffinity::Downstream,
                    extend_selection: true,
                },
            )
            .unwrap();
        let copied = e
            .core
            .handle(
                e.view,
                CoreEvent::InputWithClipboard {
                    input: InputEvent::Key(Key::CopySelection),
                    clipboard: ClipboardCommandContext::new()
                        .with_write(ClipboardTarget::Clipboard),
                },
            )
            .unwrap()
            .command
            .unwrap();
        let content = copied.clipboard_writes[0].content().clone();
        e.key(Key::Escape);
        e.type_keys("i");
        e.place(at);
        e.core
            .handle(
                e.view,
                CoreEvent::InputWithClipboard {
                    input: InputEvent::Key(Key::PasteClipboard),
                    clipboard: ClipboardCommandContext::new().with_read(ClipboardSnapshot::new(
                        ClipboardTarget::Clipboard,
                        ClipboardGeneration(1),
                        content,
                    )),
                },
            )
            .unwrap();
        expected.insert(at, '\n');
        let saved = e.source();
        assert_eq!(e.document().owned_text(), expected, "{saved:?}");
        for (pos, owner) in original {
            assert_eq!(
                path(e.document(), pos + usize::from(pos >= at)),
                owner,
                "{saved:?}"
            );
        }
        assert_reopens_as_displayed(e.document(), &saved);
        assert_exact_undo_redo(&mut e, src, &saved, &saved);
    }
}

fn split_matrix(action: &str, middle_only: bool) {
    for prefix in leaves().chain(
        [
            "1. ",
            "1. q\n\n   ",
            "> > ",
            "- - ",
            "> [!NOTE]\n> ",
            "> [!NOTE]\n> # ",
            "1. # ",
            "> > # ",
            "- - # ",
        ]
        .map(str::to_owned),
    ) {
        for body in EDGES.iter().copied().chain([
            "<span id='keep'></span>abc",
            "abc<span id='keep'></span>",
            "<u>a</u>bc",
            "<a href='d'>abc</a>",
            r"\*abc",
        ]) {
            let src = format!("{prefix}{body}");
            let original = Editor::open(&src, Format::Markdown);
            let before = original.document();
            let leaf = before.projection().blocks().last().unwrap();
            let start = leaf.range.start;
            let end = leaf.range.end;
            for at in [start, start + 1, end] {
                if middle_only && at != start + 1 {
                    continue;
                }
                let case = format!("{action}@{} {src:?}", at - start);
                if action == "Table" && body.starts_with('`') && at > start && at < end {
                    assert!(!before.can_insert_table(at..at), "{case}");
                    continue;
                }

                let mut e = Editor::open(&src, Format::Markdown);
                edit(&mut e, at, action, &case);
                let saved = e.source();
                let doc = e.document();
                let message = format!("{case} => {saved:?}");
                assert_reopens_as_displayed(doc, &message);
                assert_eq!(
                    saved.matches("id='keep'").count(),
                    src.matches("id='keep'").count(),
                    "{message}"
                );
                let old = before.owned_text();
                let new = doc.owned_text();
                assert!(
                    new.starts_with(&old[..at]) && new.ends_with(&old[at..]),
                    "{message} {new:?}"
                );
                let middle = &new[at..new.len() - (old.len() - at)];
                match action {
                    "Enter" | "Hard" => assert_eq!(middle, "\n", "{message}"),
                    "Table" => assert_eq!(doc.projection().tables().len(), 1, "{message}"),
                    "Comment" => assert_eq!(middle, "<!--  -->", "{message}"),
                    "Paste" if body.starts_with('`') && at > start && at < end => {
                        assert_eq!(middle, "## X\n", "{message}")
                    }
                    "Paste" => {
                        assert!(
                            middle.trim_matches('\n') == "X"
                                && doc.projection().blocks().iter().any(|b| b.style.0
                                    == "Heading2"
                                    && &new[b.range.clone()] == "X"),
                            "{message}"
                        )
                    }
                    _ => unreachable!(),
                }
                for i in start..end {
                    let j = i + if i >= at { middle.len() } else { 0 };
                    assert_eq!(context(doc, j), context(before, i), "{message}");
                    assert_eq!(path(doc, j), path(before, i), "{message}");
                    let retained = doc
                        .projection()
                        .blocks()
                        .iter()
                        .find(|b| b.range.contains(&j))
                        .unwrap();
                    assert_eq!(retained.style, leaf.style, "{message}");
                }
                if action == "Enter" && at == start && prefix.ends_with("# ") {
                    let blank = doc
                        .projection()
                        .blocks()
                        .iter()
                        .find(|b| b.range == (at..at))
                        .unwrap();
                    assert_eq!(blank.style, leaf.style, "{message}");
                    assert_eq!(
                        blank
                            .containers
                            .iter()
                            .map(|m| m.container.kind)
                            .collect::<Vec<_>>(),
                        path(before, start),
                        "{message}"
                    );
                    let retained = doc
                        .projection()
                        .blocks()
                        .iter()
                        .find(|b| b.range.start == at + 1)
                        .unwrap();
                    let item = leaf.containers.iter().rposition(|m| {
                        m.container.kind == viem_core::document::ContainerKind::ListItem
                    });
                    for (index, (left, right)) in blank
                        .containers
                        .iter()
                        .zip(retained.containers.iter())
                        .enumerate()
                    {
                        if left.container.kind == viem_core::document::ContainerKind::ListItem {
                            let sibling = matches!(
                                leaf.kind,
                                viem_core::document::BlockKind::ListItem {
                                    item_start: true,
                                    ..
                                }
                            ) && item == Some(index);
                            assert_eq!(
                                left.container.id != right.container.id,
                                sibling,
                                "{message}"
                            );
                        }
                    }
                }
                assert_exact_undo_redo(&mut e, &src, &saved, &message);
            }
        }
    }
}

#[test]
fn heading_start_split_round_trips_in_each_container() {
    for (src, split) in [
        ("# Title", "# \n\n# Title"),
        ("## Title ##", "## \n\n## Title ##"),
        ("Title\n=====", "# \n\nTitle\n====="),
        (
            "### <span id='keep'></span>Title",
            "### \n\n### <span id='keep'></span>Title",
        ),
        ("#### Title\r\n", "#### \r\n\r\n#### Title\r\n"),
        ("before\n##### Title", "before\n##### \n\n##### Title"),
        ("* ###### Title", "* ###### \n* ###### Title"),
        (
            "- # <span id='keep'></span>Title",
            "- # \n- # <span id='keep'></span>Title",
        ),
        (
            "> 9) # Title\n>    - child",
            "> 9) # \n> 10) # Title\n>     - child",
        ),
        ("- q\n\n  > # Title", "- q\n\n  > # \n  >\n  > # Title"),
        ("> # Title", "> # \n>\n> # Title"),
        ("> [!NOTE]\n> ## Title", "> [!NOTE]\n> ## \n>\n> ## Title"),
        ("- # Title", "- # \n- # Title"),
        ("> Title\n> =====", "> # \n>\n> Title\n> ====="),
        ("- Title\n  =====", "- # \n- Title\n  ====="),
        (
            "- q\n\n  Title\n  -----",
            "- q\n\n  ## \n\n  Title\n  -----",
        ),
        ("- q\n\n  # Title", "- q\n\n  # \n\n  # Title"),
        ("- q\n  - # Title", "- q\n  - # \n  - # Title"),
        ("- - # Title", "- - # \n  - # Title"),
        ("- > # Title", "- > # \n- > # Title"),
        ("> - # Title", "> - # \n> - # Title"),
        (
            "9. # Title\n\n   child\n10. end",
            "9. # \n10. # Title\n\n    child\n11. end",
        ),
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        let at = e.document().owned_text().find("Title").unwrap();
        edit(&mut e, at, "Enter", src);
        assert_eq!(e.source(), split, "{src:?}");
        assert_eq!(
            e.core.command_state(e.view).unwrap().cursor(),
            at + 1,
            "{src:?}"
        );
        assert_reopens_as_displayed(e.document(), src);
        e.key(Key::Backspace);
        assert_eq!(e.source(), src, "{src:?}");
        assert_eq!(
            e.core.command_state(e.view).unwrap().cursor(),
            at,
            "{src:?}"
        );

        let mut e = Editor::open(src, Format::Markdown);
        edit(&mut e, at, "Enter", src);
        assert_exact_undo_redo(&mut e, src, split, src);
        e.type_keys("i");
        e.place(at);
        e.type_keys("X");
        assert_eq!(e.source(), split.replacen("# ", "# X", 1), "{src:?}");
        assert_reopens_as_displayed(e.document(), src);
    }
}

#[test]
fn heading_start_split_in_replace_mode_restores_the_original_source() {
    for (src, expected) in [
        ("> # Title", "> # \n>\n> # Title"),
        ("- # Title", "- # \n- # Title"),
        ("- q\n\n  # Title", "- q\n\n  # \n\n  # Title"),
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        e.place_at("Title");
        e.type_keys("R");
        e.key(Key::Enter);
        assert_eq!(e.source(), expected, "{src:?}");
        e.key(Key::Backspace);
        assert_eq!(e.source(), src, "{src:?}");
    }
}

#[test]
fn heading_backspace_in_the_new_empty_heading_matches_a_reopened_document() {
    for src in ["# Title", "> # Title", "- # Title", "- q\n\n  # Title"] {
        let mut e = Editor::open(src, Format::Markdown);
        let at = e.document().owned_text().find("Title").unwrap();
        edit(&mut e, at, "Enter", src);
        let mut reopened = Editor::open(&e.source(), Format::Markdown);
        reopened.type_keys("i");
        for editor in [&mut e, &mut reopened] {
            editor.place(at);
            editor.key(Key::Backspace);
            assert_reopens_as_displayed(editor.document(), src);
        }
        assert_eq!(e.source(), reopened.source(), "{src:?}");
        assert_eq!(
            e.core.command_state(e.view).unwrap().cursor(),
            reopened.core.command_state(reopened.view).unwrap().cursor(),
            "{src:?}"
        );
    }
}

#[test]
fn heading_start_repeated_enter_leaves_only_named_picker_targets() {
    let mut e = Editor::open("# Title", Format::Markdown);
    edit(&mut e, 0, "Enter", "# Title");
    e.key(Key::Enter);
    assert_eq!(e.source(), "# \n\n# \n\n# Title");
    let list = e.document().link_headings().unwrap();
    assert_eq!(list.headings.len(), 1);
    assert_eq!(list.headings[0].destination, "#title");
    assert_eq!(list.headings[0].offset, 2);
}

#[test]
fn heading_enter_on_an_empty_heading_keeps_its_container_exit_rule() {
    for (src, expected) in [("# ", "# \n\n"), ("- # ", "# "), ("> # ", "> ")] {
        let mut e = Editor::open(src, Format::Markdown);
        edit(&mut e, 0, "Enter", src);
        assert_eq!(e.source(), expected, "{src:?}");
        assert_exact_undo_redo(&mut e, src, expected, src);
    }
}

#[test]
fn heading_open_above_and_below_still_create_prose() {
    for src in [
        "# Title",
        "> # Title",
        "- # Title",
        "- q\n\n  # Title",
        "> [!NOTE]\n> # Title",
    ] {
        for action in ["O", "o", "Enter"] {
            let mut e = Editor::open(src, Format::Markdown);
            let start = e.document().owned_text().find("Title").unwrap();
            let at = if action == "Enter" {
                start + "Title".len()
            } else {
                start
            };
            edit(&mut e, at, action, src);
            e.type_keys("X");
            let saved = e.source();
            let doc = e.document();
            let x = doc.owned_text().find('X').unwrap();
            let title = doc.owned_text().find("Title").unwrap();
            assert_eq!(x < title, action == "O", "{action} {saved:?}");
            let blocks = doc.projection().blocks();
            let paragraph = blocks.iter().find(|b| b.range.contains(&x)).unwrap();
            let heading = blocks.iter().find(|b| b.range.contains(&title)).unwrap();
            assert!(
                !paragraph.style.0.starts_with("Heading"),
                "{action} {saved:?}"
            );
            assert_eq!(heading.style.0, "Heading1", "{action} {saved:?}");
            assert_eq!(path(doc, x), path(doc, title), "{action} {saved:?}");
            assert_reopens_as_displayed(doc, &saved);
            assert_exact_undo_redo(&mut e, src, &saved, action);
        }
    }
}

#[test]
fn mid_heading_and_container_enter() {
    split_matrix("Enter", false);
}
#[test]
fn block_paste_at_paragraph_edges_and_middle() {
    split_matrix("Paste", false);
}
#[test]
fn mid_paragraph_table() {
    split_matrix("Table", true);
}
#[test]
fn mid_paragraph_hard_break() {
    split_matrix("Hard", true);
}
#[test]
fn mid_paragraph_comment() {
    split_matrix("Comment", true);
}

#[test]
fn typing_in_styled_paragraphs_reads_only_the_edit_neighborhood() {
    use viem_core::document::measure_document_work;
    for body in ["**abc**", "[abc](dest)", "- **abc**", "- [abc](dest)"] {
        let mut cost = None;
        for count in [100, 1200] {
            let padding = "unrelated *styled* prose\n\n".repeat(count);
            let source = format!("{padding}# Before\n\n{body}\n\n# After\n\n{padding}");
            let mut editor = Editor::open(&source, Format::Markdown);
            let at = editor.document().owned_text().find("abc").unwrap() + 1;
            let original = context(editor.document(), at);
            editor.type_keys("i");
            editor.place(at);
            let (_, work) = measure_document_work(|| editor.type_keys("x"));
            assert_eq!(work.full_projection_candidates, 0, "{body}: {work:?}");
            assert_eq!(work.source_full_materializations, 0, "{body}: {work:?}");
            assert_eq!(
                work.formatted_full_materialized_bytes, 0,
                "{body}: {work:?}"
            );
            assert!(work.source_decoded_bytes < 4096, "{body}: {work:?}");
            let local = (work.source_decoded_bytes, work.projected_formatted_bytes);
            if let Some(smaller) = cost {
                assert_eq!(local, smaller, "{body}: {work:?}");
            }
            cost = Some(local);
            assert_eq!(context(editor.document(), at), original);
            let saved = editor.source();
            assert_eq!(saved, source.replacen("abc", "axbc", 1));
            assert_reopens_as_displayed(editor.document(), body);
            assert_exact_undo_redo(&mut editor, &source, &saved, body);
        }
    }
}

#[test]
fn deleting_a_list_prefix_exposes_the_next_hidden_anchor() {
    let mut doc = Document::from_bytes(
        b"- abc<span id='keep'></span>def".to_vec(),
        Encoding::Utf8,
        Format::Markdown,
    )
    .unwrap();
    doc.replace(0..3, "").unwrap();
    assert_eq!(doc.source_bytes(), b"- <span id='keep'></span>def");
    assert_reopens_as_displayed(&doc, "new leading anchor");
}

#[test]
fn block_paste_on_a_continuation_preserves_item_identity() {
    for (label, indent) in [("- ", "  "), ("1. ", "   "), ("-\t", "\t")] {
        for body in ["<u>abc</u>", "**abc**", "[abc](d)", "`abc`"] {
            let source = format!("{label}q\n\n{indent}{body}");
            for put in [false, true] {
                let mut e = Editor::open(&source, Format::Markdown);
                let at = e.document().owned_text().find("abc").unwrap();
                if put {
                    e.place(at);
                    e.put_clipboard("\"+P", "## X\n");
                } else {
                    edit(&mut e, at, "Paste", &source);
                }
                let saved = e.source();
                assert_eq!(
                    saved,
                    format!("{label}q\n\n{indent}## X\n\n{indent}{body}"),
                    "put={put}"
                );
                let lists = e.document().projection().list_structure().lists;
                assert_eq!(lists.len(), 1);
                assert_eq!(lists[0].items.len(), 1);
                assert_reopens_as_displayed(e.document(), &saved);
                assert_exact_undo_redo(&mut e, &source, &saved, &saved);
            }
        }
    }
}

#[test]
fn a_complete_pasted_sequence_stays_with_the_list_continuation() {
    let src = "- q\n\n  **abc**";
    let mut e = Editor::open(src, Format::Markdown);
    e.type_keys("i");
    e.place(2);
    e.paste_plain("## X\n\nhello\n");
    let saved = e.source();
    assert_eq!(e.document().owned_text(), "q\nX\nhello\nabc", "{saved:?}");
    assert_eq!(e.document().projection().blocks()[1].style.0, "Heading2");
    assert_eq!(
        e.document().projection().list_structure().lists[0]
            .items
            .len(),
        1
    );
    assert_reopens_as_displayed(e.document(), &saved);
    assert_exact_undo_redo(&mut e, src, &saved, &saved);
}

#[test]
fn block_paste_is_literal_in_code_and_table_cells() {
    for body in EDGES {
        let fences = FENCES
            .iter()
            .map(|(open, cont)| format!("{open}~~~\n{cont}{body}\n{cont}~~~"));
        for src in fences.chain([
            format!("| {body} | z |\n| --- | --- |\n| y | w |"),
            format!("<table><tr><td>\n\n{body}\n\n</td><td>z</td></tr></table>"),
        ]) {
            for offset in [0, 1, 3] {
                let mut e = Editor::open(&src, Format::Markdown);
                let mut expected = e.document().owned_text();
                let at = expected.find("abc").unwrap() + offset;
                let owner = path(e.document(), at - offset);
                expected.insert_str(at, "## X\n\npara");
                e.type_keys("i");
                e.place(at);
                e.paste_plain("## X\n\npara");
                let saved = e.source();
                assert_eq!(e.document().owned_text(), expected, "{src:?} @ {at} => {saved:?}");
                assert_eq!(path(e.document(), at), owner, "{saved:?}");
                assert_reopens_as_displayed(e.document(), &saved);
                assert_exact_undo_redo(&mut e, &src, &saved, &saved);
            }
        }
    }
}

#[test]
fn matching_paste_prefix_is_not_part_of_a_retained_link() {
    let source = r#"[link](https://example.com "title")"#;
    let mut e = Editor::open(source, Format::Markdown);
    let label = context(e.document(), 0);
    e.type_keys("i");
    e.paste_plain("line one\nline two\n");
    let saved = e.source();
    assert_eq!(e.document().owned_text(), "line one line two\nlink");
    assert_eq!(context(e.document(), 0), (vec![], None));
    assert_eq!(
        context(e.document(), e.document().owned_text().find("link").unwrap()),
        label
    );
    assert!(saved.ends_with(source), "{saved:?}");
    assert_reopens_as_displayed(e.document(), &saved);
    assert_exact_undo_redo(&mut e, source, &saved, &saved);
}

#[test]
fn replacing_the_first_letter_with_a_break_keeps_the_list_body() {
    for src in [
        "> - list in quote\n> - b",
        "- [ ] task\n  - [x] nested done",
        "- item",
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        let owner = path(e.document(), 0);
        let mut expected = e.document().owned_text();
        expected.replace_range(0..1, "\n");
        e.type_keys("r\n");
        let saved = e.source();
        assert_eq!(e.document().owned_text(), expected, "{src:?} => {saved:?}");
        assert_eq!(path(e.document(), 1), owner, "{saved:?}");
        assert_reopens_as_displayed(e.document(), &saved);
        assert_exact_undo_redo(&mut e, src, &saved, &saved);
    }
}

#[test]
fn nested_task_paste_keeps_blocks_and_the_original_checkbox() {
    for prefix in ["1. - ", "- - ", "> 1. - ", "- parent\n  - "] {
        for task in ["[ ] ", "[X] "] {
            for body in ["abc", "**abc**", "<span id='keep'></span>abc"] {
                let source = format!("{prefix}{task}{body}");
                for put in [false, true] {
                    let mut e = Editor::open(&source, Format::Markdown);
                    let at = e.document().owned_text().find("abc").unwrap();
                    let owner = path(e.document(), at);
                    let old = context(e.document(), at);
                    if put {
                        e.place(at);
                        e.put_clipboard("\"+P", "## X\n\n- y");
                    } else {
                        e.type_keys("i");
                        e.place(at);
                        e.paste_plain("## X\n\n- y");
                    }
                    let saved = e.source();
                    let d = e.document();
                    assert_eq!(&d.owned_text()[at..], "X\ny\nabc", "{source:?} => {saved:?}");
                    let blocks = d.projection().blocks();
                    let last = blocks.len() - 1;
                    assert_eq!(blocks[last - 2].style.0, "Heading2", "{saved:?}");
                    assert_eq!(path(d, at), owner[..owner.len() - 2], "{saved:?}");
                    assert_eq!(path(d, at + 2), owner, "{saved:?}");
                    assert_eq!(path(d, at + 4), owner, "{saved:?}");
                    assert_eq!(
                        blocks[last].task_checkbox,
                        Some(task == "[X] "),
                        "{saved:?}"
                    );
                    assert_eq!(context(d, at + 4), old, "{saved:?}");
                    assert!(saved.ends_with(&format!("- {task}{body}")), "{saved:?}");
                    assert_reopens_as_displayed(d, &saved);
                    assert_exact_undo_redo(&mut e, &source, &saved, &saved);
                }
            }
        }
    }
}

#[test]
fn opening_before_a_marker_chain_cannot_create_a_thematic_break() {
    for prefix in ["- - - ", "* * * ", "- - - - ", "> - - - ", "- - - > "] {
        for body in ["abc", "**abc**"] {
            for action in ["Enter", "O"] {
                let src = format!("{prefix}{body}");
                let mut e = Editor::open(&src, Format::Markdown);
                let owner = path(e.document(), 0);
                edit(&mut e, 0, action, &src);
                let saved = e.source();
                let d = e.document();
                assert_eq!(d.owned_text(), "\nabc", "{src:?} => {saved:?}");
                let blocks = d.projection().blocks();
                assert!(!blocks[0].thematic_break, "{saved:?}");
                assert_eq!(blocks[0].style, blocks[1].style, "{saved:?}");
                assert_eq!(path(d, 1), owner, "{saved:?}");
                assert!(saved.ends_with(body), "{saved:?}");
                assert_reopens_as_displayed(d, &saved);
                assert_exact_undo_redo(&mut e, &src, &saved, &saved);
            }
        }
    }
}

#[test]
fn block_paste_stays_in_quotes_outside_the_first_list() {
    for (prefix, outer) in [
        ("> - > ", "> "),
        ("> - # ", "> "),
        ("> > - > ", "> > "),
        ("- > ", ""),
    ] {
        for payload in ["## X\n", "## X\n\n- y"] {
            let src = format!("{prefix}**abc**");
            let mut e = Editor::open(&src, Format::Markdown);
            let owner = path(e.document(), 0);
            e.type_keys("i");
            e.place(0);
            e.paste_plain(payload);
            let saved = e.source();
            let d = e.document();
            let expected = if payload.ends_with('y') {
                "X\ny\nabc"
            } else {
                "X\nabc"
            };
            assert_eq!(d.owned_text(), expected, "{saved:?}");
            assert_eq!(d.projection().blocks()[0].style.0, "Heading2", "{saved:?}");
            let quotes =
                vec![viem_core::document::ContainerKind::Quote; outer.matches('>').count()];
            assert_eq!(path(d, 0), quotes, "{saved:?}");
            if payload.ends_with('y') {
                assert!(path(d, 2).starts_with(&quotes), "{saved:?}");
                assert_eq!(path(d, 2).len(), quotes.len() + 2, "{saved:?}");
            }
            assert_eq!(path(d, expected.len() - 3), owner, "{saved:?}");
            assert!(saved.ends_with(&src), "{saved:?}");
            assert_reopens_as_displayed(d, &saved);
            assert_exact_undo_redo(&mut e, &src, &saved, &saved);
        }
    }
}

#[test]
fn terminal_table_leaves_a_typable_paragraph_in_its_own_container() {
    for prefix in ["- ", "- > ", "> - ", "> - > ", "- - ", "- [ ] "] {
        for action in ["Table", "HTML"] {
            let src = format!("{prefix}abc");
            let mut e = Editor::open(&src, Format::Markdown);
            edit(&mut e, 3, action, &src);
            let saved = e.source();
            let d = e.document();
            let blocks = d.projection().blocks();
            let last = blocks.last().unwrap();
            assert_eq!(last.range, d.text_len()..d.text_len(), "{saved:?}");
            let owners = |b: &viem_core::document::Block| {
                b.containers
                    .iter()
                    .map(|m| m.container.id)
                    .collect::<Vec<_>>()
            };
            assert_eq!(owners(last), owners(&blocks[0]), "{saved:?}");
            assert_eq!(
                last.range.start,
                d.projection().tables()[0].range.end + 1,
                "{saved:?}"
            );
            assert_reopens_as_displayed(d, &saved);
            assert_exact_undo_redo(&mut e, &src, &saved, &saved);
            let mut typed =
                Document::from_bytes(saved.into_bytes(), Encoding::Utf8, Format::Markdown).unwrap();
            typed.insert(typed.text_len(), "x").unwrap();
            let blocks = typed.projection().blocks();
            assert_eq!(
                owners(blocks.last().unwrap()),
                owners(&blocks[0]),
                "{src:?}"
            );
            assert_reopens_as_displayed(&typed, &src);
        }
    }
}

#[test]
fn literal_lines_insert_before_the_inner_marker_only() {
    for (prefix, continuation) in [("1. ", "   "), ("- ", "  "), ("> - ", ">   ")] {
        let src = format!("{prefix}- [X] abc");
        let mut d = Document::from_bytes(src.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
            .unwrap();
        let owner = path(&d, 0);
        d.insert(0, "x\ny\n").unwrap();
        let expected = format!("{prefix}- x\n{continuation}- y\n{continuation}- [X] abc");
        assert_eq!(d.source_bytes(), expected.as_bytes(), "{src:?}");
        assert_eq!(d.owned_text(), "x\ny\nabc");
        for at in [0, 2, 4] {
            assert_eq!(path(&d, at), owner, "{src:?}");
        }
        assert_reopens_as_displayed(&d, &src);
    }
}

#[test]
fn pasted_prose_before_a_child_task_does_not_fold_into_its_parent() {
    for join in ["\n", "\n\n"] {
        let src = format!("- [ ] task{join}  - [x] nested done\n- [X] upper");
        for (payload, visible) in [
            ("line one\nline two\n", "line one line two"),
            ("**md** | x\n\n- y", "md | x\ny"),
        ] {
            let mut e = Editor::open(&src, Format::Markdown);
            e.type_keys("i");
            e.place(5);
            e.paste_plain(payload);
            let saved = e.source();
            let d = e.document();
            assert_eq!(
                d.owned_text(),
                format!("task\n{visible}\nnested done\nupper"),
                "{saved:?}"
            );
            let blocks = d.projection().blocks();
            assert_eq!(
                blocks[0].containers.last().unwrap().container.id,
                blocks[1].containers.last().unwrap().container.id,
                "{saved:?}"
            );
            assert_eq!(
                blocks[blocks.len() - 2].task_checkbox,
                Some(true),
                "{saved:?}"
            );
            assert_reopens_as_displayed(d, &saved);
            assert_exact_undo_redo(&mut e, &src, &saved, &saved);
        }
    }
}

#[test]
fn block_paste_preserves_spaces_and_literal_carriage_returns_at_splits() {
    for (src, at, expected) in [
        (
            "- [ ] task\n  - [x] nested done\n- [X] upper",
            11,
            "task\nnested\nq\none\ntwo\n done\nupper",
        ),
        ("a\r\nb\nc\rd", 2, "a\r\nq\none\ntwo\n b c\rd"),
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        e.type_keys("i");
        e.place(at);
        e.paste_plain("> q\n\n1. one\n2. two\n");
        let saved = e.source();
        assert_eq!(e.document().owned_text(), expected, "{saved:?}");
        assert_reopens_as_displayed(e.document(), &saved);
        assert_exact_undo_redo(&mut e, src, &saved, &saved);
    }
}

#[test]
fn typing_after_a_terminal_table_retires_only_the_generated_span() {
    for prefix in ["- ", "- > ", "> - ", "1. > ", "- - - "] {
        for action in ["Table", "HTML"] {
            let src = format!("{prefix}<span></span>abc");
            let mut e = Editor::open(&src, Format::Markdown);
            edit(&mut e, 3, action, &src);
            e.key(Key::Escape);
            let empty = e.source();
            assert!(empty.ends_with("<span></span>"), "{empty:?}");
            e.type_keys("GAQ");
            e.key(Key::Escape);
            let filled = e.source();
            assert_eq!(
                filled,
                format!("{}Q", empty.strip_suffix("<span></span>").unwrap())
            );
            assert_reopens_as_displayed(e.document(), &filled);
            assert_exact_undo_redo(&mut e, &empty, &filled, &filled);
        }
    }
}

#[test]
fn typing_on_the_empty_side_of_a_list_split_retires_the_generated_span() {
    for prefix in ["- - - ", "* * * ", "> - - - ", "- > "] {
        for action in ["O", "Enter"] {
            let src = format!("{prefix}**abc**");
            let mut e = Editor::open(&src, Format::Markdown);
            edit(&mut e, 0, action, &src);
            let empty = e.source();
            assert!(
                empty.starts_with(&format!("{prefix}<span></span>")),
                "{empty:?}"
            );
            if action == "Enter" {
                e.place(0);
            }
            e.type_keys("Q");
            e.key(Key::Escape);
            let filled = e.source();
            assert_eq!(filled, empty.replacen("<span></span>", "Q", 1));
            assert_reopens_as_displayed(e.document(), &filled);
            let mut authored = Editor::open(&empty, Format::Markdown);
            authored.type_keys("iQ");
            assert!(authored.source().contains("<span></span>"), "{empty:?}");
        }
    }
}

#[test]
fn characterwise_put_before_list_text_keeps_the_retained_item_and_markup() {
    for (prefix, continued) in [
        ("- q\n\n  ", true),
        ("1. q\n\n   ", true),
        ("- q\n- ", false),
        ("- q\n  - ", false),
        ("> - q\n> - ", false),
    ] {
        for body in [
            "abc",
            "**abc**",
            "<u>abc</u>",
            "[abc](d)",
            "<span id='keep'></span>abc",
        ] {
            let src = format!("X\n\nY\n\n{prefix}{body}");
            for (keys, payload) in [("gg0vj\"ay", "X\nY"), ("gg0vjj\"ay", "X\nY\nq")] {
                let mut e = Editor::open(&src, Format::Markdown);
                let at = e.document().owned_text().rfind("abc").unwrap();
                let old = context(e.document(), at);
                let owner = path(e.document(), at);
                let mut visible = e.document().owned_text();
                visible.insert_str(at, payload);
                e.type_keys(keys);
                e.place(at);
                e.type_keys("\"aP");
                let saved = e.source();
                let d = e.document();
                assert_eq!(d.owned_text(), visible, "{src:?} {keys} -> {saved:?}");
                assert_eq!(path(d, at + payload.len()), owner, "{saved:?}");
                assert_eq!(context(d, at + payload.len()), old, "{saved:?}");
                assert!(saved.ends_with(body), "{saved:?}");
                if continued {
                    let blocks = d.projection().blocks();
                    let item = blocks[2].containers.last().unwrap().container.id;
                    assert!(
                        blocks[3..]
                            .iter()
                            .all(|b| b.containers.last().unwrap().container.id == item),
                        "{saved:?}"
                    );
                }
                assert_reopens_as_displayed(d, &saved);
                assert_exact_undo_redo(&mut e, &src, &saved, &saved);
            }
        }
    }
}

#[test]
fn a_generated_span_follows_other_edits_and_survives_undo_until_filled() {
    let src = "intro\n\n- - - abc";
    let mut e = Editor::open(src, Format::Markdown);
    edit(&mut e, 6, "O", src);
    e.key(Key::Escape);
    e.type_keys("ggIbefore ");
    e.key(Key::Escape);
    let empty = e.source();
    assert!(empty.contains("- - - <span></span>"), "{empty:?}");
    for ch in ["R", "S"] {
        e.place(e.document().owned_text().find("\n\n").unwrap() + 1);
        e.type_keys("i");
        e.type_keys(ch);
        e.key(Key::Escape);
        let filled = e.source();
        assert_eq!(filled, empty.replacen("<span></span>", ch, 1));
        assert_reopens_as_displayed(e.document(), &filled);
        e.type_keys("u");
        assert_eq!(e.source(), empty);
    }
}

#[test]
fn rich_paste_after_inline_code_keeps_the_closed_code_and_pasted_style() {
    let src = "a \x60b\x60 c \x60d\x60 e";
    let mut e = Editor::open(src, Format::Markdown);
    e.type_keys("i");
    e.place(7);
    let code = context(e.document(), 6);
    e.paste_plain("**md** | x\n\n- y");
    let saved = e.source();
    let d = e.document();
    assert_eq!(d.owned_text(), "a b c dmd | x\ny\n e", "{saved:?}");
    assert_eq!(context(d, 6), code);
    let bold = Editor::open("**md**", Format::Markdown);
    assert_eq!(context(d, 7), context(bold.document(), 0), "{saved:?}");
    assert_reopens_as_displayed(d, &saved);
    assert_exact_undo_redo(&mut e, src, &saved, &saved);
}

#[test]
fn multiline_payloads_use_the_paragraph_start_with_either_affinity() {
    use viem_core::document::{
        BoundaryAffinity, FormattedPayloadEdit, FormattedPayloadEditRequest, FormattedTextPayload,
    };
    for (src, expected) in [
        ("- q\n\n  abc", "- q\n\n  X\n\n  Yabc"),
        ("- q\n- **abc**", "- q\n- X\n- Y**abc**"),
        ("- q\n  - <u>abc</u>", "- q\n  - X\n  - Y<u>abc</u>"),
        ("> - q\n> - abc", "> - q\n> - X\n> - Yabc"),
    ] {
        for affinity in [BoundaryAffinity::Downstream, BoundaryAffinity::Upstream] {
            let mut d =
                Document::from_bytes(src.as_bytes().to_vec(), Encoding::Utf8, Format::Markdown)
                    .unwrap();
            let at = d.owned_text().find("abc").unwrap();
            let before = context(&d, at);
            let payload =
                FormattedTextPayload::new(&d.hard_line_snapshot(), "X\nY", vec![1]).unwrap();
            let edit = FormattedPayloadEdit::new(at..at, payload).with_boundary_affinity(affinity);
            let prepared = d
                .prepare_formatted_payload_request(FormattedPayloadEditRequest::new(
                    d.id(),
                    d.revision(),
                    vec![edit],
                ))
                .unwrap();
            d.commit_model_transaction(prepared).unwrap();
            assert_eq!(
                String::from_utf8(d.source_bytes()).unwrap(),
                expected,
                "{src:?} {affinity:?}"
            );
            assert_eq!(context(&d, at + 3), before, "{expected:?}");
            assert_reopens_as_displayed(&d, expected);
        }
    }
}

#[test]
fn rich_text_fills_a_generated_list_paragraph_without_leaving_markup() {
    let src = "- - - abc";
    let mut e = Editor::open(src, Format::Markdown);
    edit(&mut e, 0, "O", src);
    e.paste_plain("**Q**");
    let saved = e.source();
    assert_eq!(saved, "- - - **Q**\n    - abc");
    assert_reopens_as_displayed(e.document(), &saved);
}

#[test]
fn deleting_the_last_character_restores_a_reusable_list_paragraph() {
    for (action, src) in [
        ("O", "- q\n\n  abc"),
        ("O", "1. q\n\n   abc"),
        ("O", "- - - abc"),
        ("O", "* * * **abc**"),
        ("O", "> - - - abc"),
        ("O", "- > abc"),
        ("O", "> - > abc"),
        ("O", "- # abc"),
        ("o", "- # abc"),
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        let at = e.document().owned_text().find("abc").unwrap();
        edit(&mut e, at, action, src);
        let empty = e.source();
        assert!(empty.contains("<span></span>"), "{src:?} -> {empty:?}");
        e.type_keys("Q");
        assert_eq!(e.source(), empty.replace("<span></span>", "Q"));
        e.key(Key::Backspace);
        assert_eq!(e.source(), empty, "{src:?}");
        assert_reopens_as_displayed(e.document(), src);
        e.type_keys("R");
        e.key(Key::Escape);
        let filled = empty.replace("<span></span>", "R");
        assert_eq!(e.source(), filled, "{src:?}");
        assert_reopens_as_displayed(e.document(), src);
        assert_exact_undo_redo(&mut e, src, &filled, src);
    }
}

#[test]
fn deleting_and_retyping_after_a_table_keeps_the_paragraph_in_its_item() {
    for src in ["- abc", "> - abc", "- > abc", "1. > abc", "- - - abc"] {
        for action in ["Table", "HTML"] {
            let mut e = Editor::open(src, Format::Markdown);
            edit(&mut e, 3, action, src);
            e.key(Key::Escape);
            let empty = e.source();
            e.type_keys("GAQ");
            e.key(Key::Escape);
            let filled = e.source();
            e.type_keys("x");
            assert_eq!(e.source(), empty, "{src:?} {action}");
            assert_reopens_as_displayed(e.document(), src);
            assert_exact_undo_redo(&mut e, &filled, &empty, src);
            e.type_keys("GAR");
            assert_eq!(e.source(), empty.replace("<span></span>", "R"));
            assert_reopens_as_displayed(e.document(), src);
        }
    }
}

#[test]
fn a_block_paste_fills_a_generated_paragraph_in_its_container() {
    for (src, prefix) in [
        ("- q\n\n  abc", "  "),
        ("1. q\n\n   abc", "   "),
        ("- > abc", "  > "),
        ("> - > abc", ">   > "),
        ("- # abc", "  "),
        ("- - - abc", "      "),
        ("# abc", ""),
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        let at = e.document().owned_text().find("abc").unwrap();
        edit(&mut e, at, "O", src);
        let empty = e.source();
        e.paste_plain("P1\n\nP2\n");
        let saved = e.source();
        assert_eq!(
            saved,
            empty.replace("<span></span>", &format!("P1\n{prefix}\n{prefix}P2")),
            "{src:?}"
        );
        assert_reopens_as_displayed(e.document(), &saved);
        assert_exact_undo_redo(&mut e, &empty, &saved, &saved);
    }
}

#[test]
fn block_paste_replaces_the_paragraph_after_a_terminal_table() {
    for (src, prefix) in [("- abc", "  "), ("- > abc", "  > "), ("> - abc", ">   ")] {
        for action in ["Table", "HTML"] {
            let mut e = Editor::open(src, Format::Markdown);
            edit(&mut e, 3, action, src);
            e.key(Key::Escape);
            let empty = e.source();
            e.type_keys("GA");
            e.paste_plain("P1\n\nP2\n");
            let saved = e.source();
            assert_eq!(
                saved,
                empty.replace("<span></span>", &format!("P1\n{prefix}\n{prefix}P2")),
                "{src:?} {action}"
            );
            assert!(e.document().owned_text().ends_with("P1\nP2"), "{saved:?}");
            assert_reopens_as_displayed(e.document(), &saved);
            assert_exact_undo_redo(&mut e, &empty, &saved, &saved);
        }
    }
}

#[test]
fn a_multiline_paste_after_a_code_span_keeps_the_head_outside_code() {
    for (src, at) in [
        ("`abc`", 3),
        ("a `bc` d", 4),
        ("- `abc`", 3),
        ("> `abc`", 3),
    ] {
        for paste in ["x\n\ny", "x\n\ny\n"] {
            let mut e = Editor::open(src, Format::Markdown);
            let code = context(e.document(), at - 1);
            e.type_keys("i");
            e.place(at);
            e.paste_plain(paste);
            let saved = e.source();
            assert!(saved.contains("`x\n"), "{src:?} -> {saved:?}");
            assert_eq!(context(e.document(), at - 1), code);
            assert_eq!(context(e.document(), at), (vec![], None));
            assert_reopens_as_displayed(e.document(), &saved);
            assert_exact_undo_redo(&mut e, src, &saved, &saved);
        }
    }
}

#[test]
fn a_characterwise_put_before_an_item_heading_keeps_the_heading_on_its_text() {
    for (keys, result) in [
        ("gg0vj$\"ay", "- X\n\n  Y\n\n  # q"),
        ("gg0vj\"ay", "- X\n\n  # Yq"),
    ] {
        let src = "X\n\nY\n\n- # q\n\n  abc";
        let mut e = Editor::open(src, Format::Markdown);
        e.type_keys(keys);
        e.place(e.document().owned_text().find('q').unwrap());
        e.type_keys("\"aP");
        let saved = e.source();
        assert_eq!(saved, format!("X\n\nY\n\n{result}\n\n  abc"));
        assert_reopens_as_displayed(e.document(), &saved);
        assert_exact_undo_redo(&mut e, src, &saved, &saved);
    }
}

#[test]
fn emptying_a_paragraph_does_not_make_an_authored_span_disposable() {
    for src in ["- q\n\n  <span></span>Q", "- - - Q<span id='keep'></span>"] {
        let mut e = Editor::open(src, Format::Markdown);
        e.place(e.document().owned_text().find('Q').unwrap());
        e.type_keys("x");
        assert_eq!(e.source(), src.replace('Q', ""));
        e.type_keys("iR");
        assert_eq!(e.source().replace('R', ""), src.replace('Q', ""));
        assert_reopens_as_displayed(e.document(), src);
    }
}

#[test]
fn backspace_joins_a_restored_continuation_without_leaving_a_span() {
    for (src, joined) in [
        ("- q\n\n  abc", "- q"),
        ("1. q\n\n   abc", "1. q"),
        ("- q\n\n  **abc**", "- q"),
        ("- q\n\n  abc\n\n  zzz", "- q\n\n  zzz"),
        ("> - q\n>\n>   abc", "> - q"),
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        e.type_keys("i");
        e.place(e.document().owned_text().find("abc").unwrap() + 3);
        for _ in 0..3 {
            e.key(Key::Backspace);
        }
        assert!(e.source().contains("<span></span>"), "{src:?}");
        e.key(Key::Backspace);
        assert_eq!(e.source(), joined, "{src:?}");
        assert_reopens_as_displayed(e.document(), src);
        assert_exact_undo_redo(&mut e, src, joined, src);
    }
}

#[test]
fn opening_an_item_after_joining_an_empty_continuation_keeps_the_following_text() {
    let src = "- q\n\n  abc\n\n  zzz";
    let mut e = Editor::open(src, Format::Markdown);
    e.type_keys("i");
    e.place(5);
    for _ in 0..4 {
        e.key(Key::Backspace);
    }
    e.key(Key::Escape);
    e.type_keys("ggoZ");
    let saved = e.source();
    assert_eq!(saved, "- q\n- Z\n\n  zzz");
    assert_reopens_as_displayed(e.document(), src);
    assert_exact_undo_redo(&mut e, "- q\n\n  zzz", &saved, src);
}

#[test]
fn joining_in_either_direction_removes_only_generated_spans() {
    use crate::markdown_test_support::EncodedFixture;
    use viem_core::document::FileFormat;

    for (encoding, file_format) in [
        (Encoding::Utf8, FileFormat::Unix),
        (Encoding::Utf16Le, FileFormat::Dos),
        (Encoding::Utf16Be, FileFormat::Mac),
        (Encoding::Latin1, FileFormat::Dos),
    ] {
        let fixture = EncodedFixture {
            encoding,
            file_format,
            bom: encoding != Encoding::Latin1,
        };
        let mut d = fixture.open("- q\n\n  abc\n\n  zzz");
        d.delete(2..5).unwrap();
        let empty = "- q\n\n  <span></span>\n\n  zzz";
        let joined = fixture.bytes("- q\n\n  zzz");
        assert_eq!(d.source_bytes(), fixture.bytes(empty));
        d.delete(2..3).unwrap();
        fixture.assert_history(&mut d, &fixture.bytes(empty), &joined);
        assert!(d.undo());
        d.delete(1..2).unwrap();
        fixture.assert_history(&mut d, &fixture.bytes(empty), &joined);

        let mut authored = fixture.open(empty);
        authored.delete(1..2).unwrap();
        assert_eq!(
            authored.source_bytes(),
            fixture.bytes("- q<span></span>\n\n  zzz")
        );
    }
}

#[test]
fn deleting_the_whole_document_does_not_restore_a_list_body() {
    for src in ["- > abc", "- - - abc", "* * * **abc**", "> - > abc"] {
        let mut e = Editor::open(src, Format::Markdown);
        e.type_keys("0v$d");
        assert_eq!(e.source(), "", "{src:?}");
        assert_reopens_as_displayed(e.document(), src);
        assert_exact_undo_redo(&mut e, src, "", src);
        e.type_keys("iZ");
        assert_eq!(e.source(), "Z", "{src:?}");
    }
}

fn open_empty_sibling(e: &mut Editor, at: usize, action: &str, src: &str) {
    if action == "o" {
        e.place(at - 1);
        e.type_keys("o");
        return;
    }
    edit(e, at, "Enter", src);
    match action {
        "Enter" => {}
        "type and erase" => {
            e.type_keys("Z");
            e.key(Key::Backspace);
        }
        "revisit" => {
            e.key(Key::Escape);
            e.type_keys("i");
        }
        _ => unreachable!(),
    }
}

#[test]
fn backspace_transfers_descendants_of_an_empty_item_to_its_previous_sibling() {
    for src in [
        "- q\n\n  abc",
        "1. q\n\n   abc",
        "- q\n\n  abc\n\n  zzz",
        "- q\n\n  abc\n  - child",
        "- q\n  - r\n\n    abc",
        "- q\n\n  ```\n  c\n  ```",
        "> - q\n>\n>   abc",
        "- q\n\n  abc\n- t",
        "- outer\n  - q\n\n    **abc**",
        "- first\n\n  q\n\n  abc",
        "9. q\n\n   abc\n10. t",
        "- [x] q\n\n  abc",
        "- q\n  - r",
        "9. q\n   - r",
        "- [ ] q\n\n  abc",
        "- **q**\n\n  abc",
        "- q\r\n\r\n  abc",
        "9. q\n\n   abc",
        "- q\n\n  - r",
    ] {
        for action in ["Enter", "o", "type and erase", "revisit"] {
            let mut e = Editor::open(src, Format::Markdown);
            let at = e.document().owned_text().find('q').unwrap() + 1;
            let before = e.document().owned_text();
            open_empty_sibling(&mut e, at, action, src);
            let split = e.source();
            let case = format!("{action} on {src:?} produced {split:?}");
            assert_ne!(split, src, "{case}");
            assert_reopens_as_displayed(e.document(), &split);
            e.core
                .handle_with_layout(e.view, CoreEvent::Input(InputEvent::Key(Key::Backspace)))
                .unwrap_or_else(|error| panic!("{case}: {error:?}"));
            assert_eq!(e.source(), src, "{case}");
            assert_eq!(e.document().owned_text(), before, "{src:?}");
            assert_eq!(
                e.core.command_state(e.view).unwrap().cursor(),
                at,
                "{src:?}"
            );
            assert_reopens_as_displayed(e.document(), &case);
            if action == "revisit" {
                assert_exact_undo_redo(&mut e, &split, src, &case);
            }
        }
    }
}

#[test]
fn backspace_transfers_existing_children_and_preserves_authored_anchors() {
    for (src, joined) in [
        ("- q\n- \n  - r", "- q\n  - r"),
        (
            "- q\n- <span id='keep'></span>\n\n  abc",
            "- q<span id='keep'></span>\n\n  abc",
        ),
    ] {
        let mut e = Editor::open(src, Format::Markdown);
        e.type_keys("i");
        e.place(2);
        e.key(Key::Backspace);
        assert_eq!(e.source(), joined, "{src:?}");
        assert_reopens_as_displayed(e.document(), src);
        assert_exact_undo_redo(&mut e, src, joined, src);
    }
}

#[test]
fn backspace_on_a_childless_empty_item_still_lifts_it() {
    for (src, expected) in [("- q", "q\n"), ("- q\n- t", "q\n\nt")] {
        for action in ["Enter", "o", "type and erase", "revisit"] {
            let mut e = Editor::open(src, Format::Markdown);
            open_empty_sibling(&mut e, 1, action, src);
            e.key(Key::Backspace);
            assert_eq!(e.document().owned_text(), expected, "{action} {src:?}");
            let empty = &e.document().projection().blocks()[1];
            assert!(empty.range.is_empty());
            assert_eq!(empty.style.0, "Paragraph");
            assert_reopens_as_displayed(e.document(), src);
        }
    }
}

#[test]
fn enter_resizes_transferred_continuations_with_the_ordered_marker() {
    let src = "9. q\n\n   abc\n10. t";
    let mut e = Editor::open(src, Format::Markdown);
    edit(&mut e, 1, "Enter", src);
    e.type_keys("Z");
    let saved = e.source();
    assert_eq!(saved, "9. q\n10. Z\n\n    abc\n11. t");
    assert_reopens_as_displayed(e.document(), &saved);
    assert_exact_undo_redo(&mut e, src, &saved, src);
}

#[test]
fn visual_row_join_includes_the_emptied_continuation() {
    for (src, joined) in [
        ("- q\n\n  abc", "- q"),
        ("- q\n\n  abc\n\n  zzz", "- q\n\n  zzz"),
        ("> - q\n>\n>   abc", "> - q"),
    ] {
        for keys in ["kJ", "kgJ"] {
            let mut e = Editor::open(src, Format::Markdown);
            e.place_at("abc");
            e.type_keys("0d$");
            let empty = e.source();
            assert!(empty.contains("<span></span>"), "{empty:?}");
            for key in keys.chars() {
                e.core
                    .handle_with_layout(e.view, CoreEvent::Input(InputEvent::key(key)))
                    .unwrap();
            }
            assert_eq!(e.source(), joined, "{src:?} {keys}");
            assert_reopens_as_displayed(e.document(), src);
            assert_exact_undo_redo(&mut e, &empty, joined, src);
        }
    }
}

/// Markdown separators cannot split a passive HTML element, so Enter and
/// line opens add a break inside it in every container, as at the top level.
#[test]
fn passive_html_blocks_take_breaks_inside_the_element_in_every_container() {
    for prefix in ["", "> ", "- ", "> - ", "- > ", "1. "] {
        for (open, close) in [("<h2>", "</h2>"), ("<p>", "</p>")] {
            let src = format!("{prefix}{open}Title{close}");
            let start = Editor::open(&src, Format::Markdown).document().projection().blocks()[0].range.start;
            for (name, at, keys, body) in [
                ("Enter at start", start, None, "<br>ZTitle"),
                ("Enter inside", start + 2, None, "Ti<br>Ztle"),
                ("Enter at end", start + 5, None, "Title<br>Z"),
                ("O", start, Some("OZ"), "Z<br>Title"),
                ("o", start, Some("oZ"), "Title<br>Z"),
            ] {
                let case = format!("{name} in {src:?}");
                let mut editor = Editor::open(&src, Format::Markdown);
                let original = editor.document().projection().blocks()[0].clone();
                match keys {
                    Some(keys) => {
                        editor.place(at);
                        editor.type_keys(keys);
                    }
                    None => {
                        editor.type_keys("i");
                        editor.place(at);
                        editor.key(Key::Enter);
                        editor.type_keys("Z");
                    }
                }
                let saved = editor.source();
                assert_eq!(saved, format!("{prefix}{open}{body}{close}"), "{case}");
                let blocks = editor.document().projection().blocks();
                assert_eq!(blocks.len(), 1, "{case}");
                assert_eq!(blocks[0].style, original.style, "{case}");
                assert!(
                    blocks[0].containers.iter().map(|m| m.container.kind)
                        .eq(original.containers.iter().map(|m| m.container.kind)),
                    "{case}"
                );
                assert_reopens_as_displayed(editor.document(), &case);
                assert_exact_undo_redo(&mut editor, &src, &saved, &case);
            }
        }
    }
}

/// An ATX heading may interrupt item prose on the following row. A paragraph
/// opened or pasted before it needs a blank row, or it would continue the
/// prose lazily. Blocks that interrupt prose themselves need no blank row.
#[test]
fn paragraphs_inserted_before_a_block_that_interrupts_item_prose_stay_separate() {
    for (src, opened, pasted, heading) in [
        ("- q\n  # Title", "- q\n\n  Z\n\n  # Title", "- q\n\n  p\n\n  # Title", "- q\n  ## X\n\n  # Title"),
        ("1. q\n   # Title", "1. q\n\n   Z\n\n   # Title", "1. q\n\n   p\n\n   # Title", "1. q\n   ## X\n\n   # Title"),
        ("> - q\n>   # Title", "> - q\n>\n>   Z\n>\n>   # Title", "> - q\n>\n>   p\n>\n>   # Title",
            "> - q\n>   ## X\n>\n>   # Title"),
        ("- q\n  - r\n    # Title", "- q\n  - r\n\n    Z\n\n    # Title", "- q\n  - r\n\n    p\n\n    # Title",
            "- q\n  - r\n    ## X\n\n    # Title"),
        // A heading above ends at its own row, so nothing continues lazily.
        ("- q\n  # A\n  # Title", "- q\n  # A\n  Z\n\n  # Title", "- q\n  # A\n  p\n\n  # Title",
            "- q\n  # A\n  ## X\n\n  # Title"),
    ] {
        let at = Editor::open(src, Format::Markdown).document().owned_text().find("Title").unwrap();
        for (name, expected) in [("O", opened), ("paste", pasted), ("heading paste", heading)] {
            let case = format!("{name} before the heading in {src:?}");
            let mut editor = Editor::open(src, Format::Markdown);
            editor.place(at);
            match name {
                "O" => editor.type_keys("OZ"),
                _ => {
                    editor.type_keys("i");
                    editor.place(at);
                    editor.paste_plain(if name == "paste" { "p\n" } else { "## X\n" });
                }
            }
            let saved = editor.source();
            assert_eq!(saved, expected, "{case}");
            let title = editor.document().projection().blocks().last().unwrap().clone();
            assert_eq!(title.style.0, "Heading1", "{case}");
            assert_reopens_as_displayed(editor.document(), &case);
            assert_exact_undo_redo(&mut editor, src, &saved, &case);
        }
        // Several pasted paragraphs keep their own boundaries in the item.
        let mut editor = Editor::open(src, Format::Markdown);
        editor.type_keys("i");
        editor.place(at);
        editor.paste_plain("p\n\nq\n");
        let text = editor.document().owned_text();
        let shown = Editor::open(src, Format::Markdown).document().owned_text();
        assert_eq!(text, shown.replacen("Title", "p\nq\nTitle", 1), "multiple paragraphs in {src:?}");
        let owner = |editor: &Editor, needle: &str| {
            let at = editor.document().owned_text().rfind(needle).unwrap();
            editor.document().projection().blocks().iter().find(|b| b.range.contains(&at)).unwrap()
                .containers.iter().map(|m| m.container.id).collect::<Vec<_>>()
        };
        assert_eq!(owner(&editor, "p"), owner(&editor, "Title"), "multiple paragraphs in {src:?}");
        let saved = editor.source();
        assert_reopens_as_displayed(editor.document(), src);
        assert_exact_undo_redo(&mut editor, src, &saved, src);
    }
}
