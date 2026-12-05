//! Indentation editing inside Markdown Preview code blocks matches a Code
//! view of the same lines: autoindent, soft tabs, Ctrl-T/Ctrl-D and retained
//! indentation for linewise changes.
use viem_core::command::{InputEvent, Key, LineMode};
use viem_core::document::{BoundaryAffinity, Encoding, Format, HistoryNavigationRequest};
use viem_core::layout::MockTextMeasurementProvider;
use viem_core::{Core, CoreEvent, Document, ViewId};

type Editor = Core<MockTextMeasurementProvider>;

fn open(source: &str, format: Format) -> (Editor, ViewId) {
    let mut core = Core::new(Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap());
    let view = core.add_view(MockTextMeasurementProvider::new(), 140., 1000.);
    (core, view)
}

fn source(core: &Editor) -> String {
    String::from_utf8(core.document().source_bytes().to_vec()).unwrap()
}

/// `<` names a special key: `<CR>`, `<Tab>`, `<BS>`, `<Esc>`, `<C-t>`, `<C-d>`.
fn press(core: &mut Editor, view: ViewId, keys: &str) {
    let mut rest = keys;
    while let Some(character) = rest.chars().next() {
        let (key, length) = if character == '<' {
            let end = rest.find('>').unwrap() + 1;
            let key = match &rest[..end] {
                "<CR>" => Key::Enter,
                "<Tab>" => Key::Tab,
                "<BS>" => Key::Backspace,
                "<Esc>" => Key::Escape,
                "<C-t>" => Key::Ctrl('t'),
                "<C-d>" => Key::Ctrl('d'),
                other => panic!("unknown key {other}"),
            };
            (key, end)
        } else {
            (Key::Char(character), character.len_utf8())
        };
        core.handle_with_layout(view, CoreEvent::Input(InputEvent::Key(key))).unwrap();
        rest = &rest[length..];
    }
}

fn run(source_text: &str, format: Format, target: &str, keys: &str) -> Editor {
    run_with(source_text, format, LineMode::Visual, target, keys).0
}

fn run_with(source_text: &str, format: Format, mode: LineMode, target: &str, keys: &str) -> (Editor, ViewId) {
    let (mut core, view) = open(source_text, format);
    if format == Format::Markdown {
        core.handle(view, CoreEvent::SetLineMode(mode)).unwrap();
    }
    let at = core.document().text().find(target).unwrap();
    core.handle(view, CoreEvent::PlaceCursor { document_revision: core.document().revision(),
        text_offset: at, affinity: BoundaryAffinity::Downstream, extend_selection: false }).unwrap();
    press(&mut core, view, keys);
    (core, view)
}

const CASES: &[(&str, &str, &str)] = &[
    // Autoindent on Enter, o and O.
    ("  ab", "ab", "A<CR>x<Esc>"),
    ("  ab", "ab", "ox<Esc>"),
    ("  ab", "ab", "Ox<Esc>"),
    ("  ab  cd", "cd", "i<CR><Esc>"),
    ("  ab cd", " cd", "r<CR>"),
    ("  ab", "ab", "i<CR>x<Esc>"),
    // Soft tabs with the default expandtab, softtabstop and smarttab.
    ("ab", "ab", "i<Tab><Esc>"),
    ("ab", "b", "i<Tab><Esc>"),
    ("    ab", "ab", "i<BS><Esc>"),
    // Insert Ctrl-T and Ctrl-D.
    ("ab", "ab", "A<C-t><Esc>"),
    ("    ab", "ab", "A<C-d><Esc>"),
    // Linewise changes keep the line's indentation.
    ("  ab\ncd", "ab", "ccx<Esc>"),
    ("  ab\ncd", "ab", "Sx<Esc>"),
];

#[test]
fn preview_code_block_indentation_matches_a_code_view() {
    for &(code, target, keys) in CASES {
        let literal = run(&format!("{code}\n"), Format::Code, target, keys);
        assert_ne!(source(&literal), format!("{code}\n"), "{keys}: the Code case must change {code:?}");
        for mode in [LineMode::Visual, LineMode::PhysicalSource] {
            let fenced = format!("```\n{code}\n```");
            let (mut preview, view) = run_with(&fenced, Format::Markdown, mode, target, keys);
            assert_eq!(source(&preview), format!("```\n{}```", source(&literal)), "{keys} {mode:?}: {code:?}");
            preview.handle(view, CoreEvent::NavigateHistory(HistoryNavigationRequest::Undo)).unwrap();
            assert_eq!(source(&preview), fenced, "{keys} {mode:?}: one undo unit");
        }
    }
}

#[test]
fn preview_code_indentation_keeps_the_owning_list_or_quote() {
    for (markdown, target, keys, expected) in [
        ("- a\n\n  ```\n    code\n  ```", "code", "A<CR>x<Esc>", "- a\n\n  ```\n    code\n    x\n  ```"),
        ("- a\n\n  ```\n    code\n  ```", "code", "ox<Esc>", "- a\n\n  ```\n    code\n    x\n  ```"),
        ("> ```\n>   code\n> ```", "code", "A<CR>x<Esc>", "> ```\n>   code\n>   x\n> ```"),
        ("> ```\n>   code\n> ```", "co", "i<CR>x<Esc>", "> ```\n>   \n>   xcode\n> ```"),
        ("> ```\n>   code\n> ```", "code", "Ox<Esc>", "> ```\n>   x\n>   code\n> ```"),
        ("> ```\n>   code\n> ```", "code", "ccx<Esc>", "> ```\n>   x\n> ```"),
        ("> ```\n>   code\n> ```", "code", "A<C-t><Esc>", "> ```\n>     code\n> ```"),
        ("> ```\n> code\n> ```", "code", "i<Tab><Esc>", "> ```\n>   code\n> ```"),
        ("---\n  a: 1\n---\nbody", "a:", "A<CR>x<Esc>", "---\n  a: 1\n  x\n---\nbody"),
    ] {
        assert_eq!(source(&run(markdown, Format::Markdown, target, keys)), expected, "{keys}: {markdown:?}");
    }
    let (physical, _) = run_with("- a\n\n  ```\n    code\n  ```", Format::Markdown, LineMode::PhysicalSource, "code", "ccx<Esc>");
    assert_eq!(source(&physical), "- a\n\n  ```\n    x\n  ```");
}

#[test]
fn autoindented_blank_code_lines_still_exit_after_two_blank_lines() {
    for (markdown, keys, expected) in [
        ("```\n  ab\n```\n", "A<CR><CR>x<Esc>", "```\n  ab\n\n  x\n```\n"),
        ("```\n  ab\n```\n", "A<CR><CR><CR>x<Esc>", "```\n  ab\n```\n\nx\n"),
        ("> ```\n>   ab\n> ```\n", "A<CR><CR>x<Esc>", "> ```\n>   ab\n> \n>   x\n> ```\n"),
    ] {
        assert_eq!(source(&run(markdown, Format::Markdown, "ab", keys)), expected, "{keys}: {markdown:?}");
    }
    let quoted = run("> ```\n>   ab\n> ```\n", Format::Markdown, "ab", "A<CR><CR><CR>x<Esc>");
    assert!(source(&quoted).starts_with("> ```\n>   ab\n> ```\n>\n> x"), "{:?}", source(&quoted));
}

#[test]
fn repeating_a_quoted_code_enter_indents_once() {
    let (mut core, view) = run_with("> ```\n>   ab\n> ```", Format::Markdown, LineMode::Visual, "ab", "A<CR>x<Esc>");
    press(&mut core, view, ".");
    assert_eq!(source(&core), "> ```\n>   ab\n>   x\n>   x\n> ```");
}

#[test]
fn prose_indentation_keys_are_unchanged_outside_code() {
    assert_eq!(source(&run("prose ab", Format::Markdown, "ab", "i<Tab><Esc>")), "prose \tab");
    assert_eq!(source(&run("  ab", Format::PlainText, "ab", "A<CR>x<Esc>")), "  ab\n  x\n");
    assert_eq!(source(&run("para\n\nmore", Format::Markdown, "more", "A<C-t><Esc>")), "para\n\nmore");
}

