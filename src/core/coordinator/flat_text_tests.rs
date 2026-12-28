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
    use Effect::*;
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Effect {
        /// The source changes.
        Edit,
        /// Only the cursor moves.
        Move,
        /// The unnamed register changes and the source doesn't.
        Yank,
        /// Nothing observable changes.
        Same,
    }
    let source = "Some *words* here, and (more) text. Second sentence.\n\n".repeat(2_000);
    // Setup keys, the command and its effect in Markdown and in Code. Puts
    // first yank a word so that they insert nonempty characterwise text.
    let commands = [
        ("", "v\x1b", Same, Same),
        ("", "vlld", Edit, Edit),
        ("", "Vjd", Edit, Edit),
        ("", "viwd", Edit, Edit),
        ("", "vipd", Edit, Edit),
        ("yiw", "vjp", Edit, Edit),
        ("yiw", "Vjp", Edit, Edit),
        ("", "vjJ", Edit, Edit),
        // Markdown shifts only list items; leaving Visual returns the cursor.
        ("", "vj>", Move, Edit),
        ("", "\x16jld", Edit, Edit),
        ("", "Vj~", Edit, Edit),
        ("", "diw", Edit, Edit),
        ("", "daw", Edit, Edit),
        ("", "ciwx\x1b", Edit, Edit),
        ("", "yiw", Yank, Yank),
        ("", "di(", Edit, Edit),
        ("", "da(", Edit, Edit),
        ("", "dis", Edit, Edit),
        ("", "dip", Edit, Edit),
        ("", "yip", Yank, Yank),
        ("", "fe", Move, Move),
        ("", "t.", Move, Move),
        ("", "Fo", Move, Move),
        ("", "dt.", Edit, Edit),
        ("", "df.", Edit, Edit),
        ("", "H", Move, Move),
        ("", "M", Move, Move),
        ("", "L", Move, Move),
        ("", "d}", Edit, Edit),
        ("", "ccx\x1b", Edit, Edit),
        ("", "Sx\x1b", Edit, Edit),
        ("", "==", Move, Move),
        ("", "guu", Edit, Edit),
        ("", "gUU", Edit, Edit),
        ("", "g~~", Edit, Edit),
        ("", ":5,10j\n", Edit, Edit),
        ("", ":sort\n", Edit, Edit),
    ];
    let mut failures = Vec::new();
    for format in [Format::Markdown, Format::Code] {
        for (setup, command, markdown, code) in commands {
            let expected = if format == Format::Markdown {
                markdown
            } else {
                code
            };
            let document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
            let mut core = Core::new(document);
            let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
            let mut press = |core: &mut Core<_>, keys: &str| {
                for character in keys.chars() {
                    let key = match character {
                        '\n' => Key::Enter,
                        '\x1b' => Key::Escape,
                        '\x16' => Key::Ctrl('v'),
                        character => Key::Char(character),
                    };
                    let outcome = core
                        .handle(view, CoreEvent::Input(InputEvent::Key(key)))
                        .unwrap_or_else(|error| panic!("{format:?} {command:?}: {error:?}"));
                    let status = outcome.command.map(|output| output.status);
                    // The coordinator extends layout and retries a command
                    // that needs more of it.
                    if !matches!(
                        status,
                        None | Some(
                            CommandStatus::Complete
                                | CommandStatus::Pending
                                | CommandStatus::NeedsMoreLayout(_)
                        )
                    ) && !(key == Key::Escape && status == Some(CommandStatus::Cancelled))
                    {
                        failures.push(format!("{format:?} {setup}{command:?}: {status:?}"));
                    }
                }
            };
            press(&mut core, "50jw");
            press(&mut core, setup);
            let opened = core.document.projection().clone();
            let before = core.document.source_bytes();
            let cursor = core.views[&view].commands.cursor();
            let register = core.views[&view]
                .commands
                .register('"')
                .map(|value| value.text.clone());
            press(&mut core, command);
            core.layout(view).unwrap();
            let effect = if core.document.source_bytes() != before {
                Edit
            } else if core.views[&view]
                .commands
                .register('"')
                .map(|value| value.text.clone())
                != register
            {
                Yank
            } else if core.views[&view].commands.cursor() != cursor {
                Move
            } else {
                Same
            };
            if effect != expected {
                failures.push(format!(
                    "{format:?} {command:?}: {effect:?}, not {expected:?}"
                ));
            }
            if opened.compatibility_text_is_materialized()
                || core
                    .document
                    .projection()
                    .compatibility_text_is_materialized()
            {
                failures.push(format!("{format:?} {command:?} flattened a snapshot"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
