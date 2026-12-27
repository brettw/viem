//! Opening and ordinary editing of a large document keep every snapshot,
//! including the ones history retains, backed only by the persistent text
//! tree: no command copies the formatted text into a flat string.
use super::*;
use crate::command::{InputEvent, Key};
use crate::layout::MockTextMeasurementProvider;

#[test]
fn opening_and_line_edits_keep_large_snapshots_tree_backed() {
    // Larger than one shared text buffer, where a flat copy is a second copy.
    let source = "Some *words* here\n\n".repeat(5_000);
    // `ddu` and `jjk` end where they began; the rest edit.
    let commands = [
        ("dj", true),
        ("dd", true),
        ("3dd", true),
        ("D", true),
        ("yyp", true),
        ("cwxyz\x1b", true),
        ("x", true),
        ("ddu", false),
        ("jjk", false),
    ];
    for format in [Format::Markdown, Format::Code] {
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        assert!(
            core.document.projection().text_len() > crate::document::FORMATTED_TEXT_BUFFER_BYTES
        );
        assert!(
            !core
                .document
                .projection()
                .compatibility_text_is_materialized(),
            "{format:?}: opening"
        );
        for (command, edits) in commands {
            let previous = core.document.projection().clone();
            let before = core.document.source_bytes();
            for character in command.chars() {
                let key = match character {
                    '\n' => Key::Enter,
                    '\x1b' => Key::Escape,
                    character => Key::Char(character),
                };
                core.handle(view, CoreEvent::Input(InputEvent::Key(key)))
                    .unwrap_or_else(|error| panic!("{format:?} {command:?}: {error:?}"));
            }
            assert_eq!(
                core.document.source_bytes() != before,
                edits,
                "{format:?} {command:?}"
            );
            assert!(
                !previous.compatibility_text_is_materialized(),
                "{format:?} {command:?} flattened its input snapshot"
            );
            assert!(
                !core
                    .document
                    .projection()
                    .compatibility_text_is_materialized(),
                "{format:?} {command:?} flattened its result snapshot"
            );
        }
    }
}

#[test]
fn common_motions_text_objects_and_visual_commands_keep_snapshots_tree_backed() {
    let source = "Some *words* here, and (more) text. Second sentence.\n\n".repeat(2_000);
    let commands = [
        "v\x1b", "vlld", "Vjd", "viwd", "vipd", "vjp", "Vjp", "vjJ", "vj>", "\x16jld", "Vj~",
        "diw", "daw", "ciwx\x1b", "yiw", "di(", "da(", "dis", "dip", "yip", "fe", "tx", "dt.",
        "df.", "H", "M", "L", "d}", "ccx\x1b", "Sx\x1b", "==", "guu", "gUU", "g~~", ":5,10j\n",
        ":sort\n",
    ];
    let mut flattened = Vec::new();
    for format in [Format::Markdown, Format::Code] {
        for command in commands {
            let document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
            let mut core = Core::new(document);
            let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
            for key in "50jw".chars() {
                core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Char(key))))
                    .unwrap();
            }
            let opened = core.document.projection().clone();
            for character in command.chars() {
                let key = match character {
                    '\n' => Key::Enter,
                    '\x1b' => Key::Escape,
                    '\x16' => Key::Ctrl('v'),
                    character => Key::Char(character),
                };
                core.handle(view, CoreEvent::Input(InputEvent::Key(key)))
                    .unwrap_or_else(|error| panic!("{format:?} {command:?}: {error:?}"));
            }
            core.layout(view).unwrap();
            if opened.compatibility_text_is_materialized()
                || core
                    .document
                    .projection()
                    .compatibility_text_is_materialized()
            {
                flattened.push(format!("{format:?} {command:?}"));
            }
        }
    }
    assert!(flattened.is_empty(), "flattened a snapshot: {flattened:?}");
}
