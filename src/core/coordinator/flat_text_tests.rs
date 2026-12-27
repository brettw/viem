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
