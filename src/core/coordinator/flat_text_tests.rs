//! Measure temporary whole-text copies as well as checking command effects.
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
        let work = crate::document::WorkMeasurement::start();
        let document =
            Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        assert!(
            core.document.projection().text_len() > crate::document::FORMATTED_TEXT_BUFFER_BYTES
        );
        work.assert_no_text_flattening();
        for (command, edits) in commands {
            let work = crate::document::WorkMeasurement::start();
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
            work.assert_no_text_flattening();
        }
    }
}

#[test]
fn typing_on_a_changed_code_line_reprojects_locally_and_undoes_with_the_change() {
    let line = "unrelated text\r\n";
    let tail = line.repeat(crate::document::FORMATTED_TEXT_BUFFER_BYTES.div_ceil(line.len()));
    let original = format!("before\r\nold\r\n{tail}");
    let expected = format!("before\r\né\r\n{tail}");
    for change in ["jcc", "jS"] {
        let document =
            Document::from_bytes(original.as_bytes().to_vec(), Encoding::Utf8, Format::Code)
                .unwrap();
        let mut core = Core::new(document);
        let view = core.add_view(MockTextMeasurementProvider::new(), 600., 400.);
        for key in change.chars() {
            core.handle(view, CoreEvent::Input(InputEvent::key(key)))
                .unwrap();
        }
        assert_eq!(
            core.document.source_bytes(),
            format!("before\r\n\r\n{tail}").as_bytes()
        );
        let (_, work) = crate::document::measure_document_work(|| {
            core.handle(view, CoreEvent::Input(InputEvent::text("é")))
                .unwrap()
        });
        assert_eq!(work.full_projection_candidates, 0, "{change}: {work:?}");
        assert_eq!(work.whole_text_copied_bytes(), 0, "{change}: {work:?}");
        assert_eq!(core.views[&view].commands.cursor(), "before\né".len());
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Escape)))
            .unwrap();
        assert_eq!(core.document.source_bytes(), expected.as_bytes());
        core.handle(view, CoreEvent::Input(InputEvent::key('u')))
            .unwrap();
        assert_eq!(core.document.source_bytes(), original.as_bytes());
        core.handle(view, CoreEvent::Input(InputEvent::Key(Key::Ctrl('r'))))
            .unwrap();
        assert_eq!(core.document.source_bytes(), expected.as_bytes());
    }
}

#[test]
fn common_motions_text_objects_and_visual_commands_bound_whole_text_copies() {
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
            let input_len = core.document.text_len();
            let before = core.document.source_bytes();
            let cursor = core.views[&view].commands.cursor();
            let register = core.views[&view]
                .commands
                .register('"')
                .map(|value| value.text.clone());
            let work = crate::document::WorkMeasurement::start();
            press(&mut core, command);
            core.layout(view).unwrap();
            let work = work.finish();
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
            let output_len = core.document.text_len();
            let limit = match (format, command) {
                // Flat text-object resolution scans the input once. Preview
                // resolves paragraphs from its block index instead.
                (_, "viwd" | "diw" | "daw" | "ciwx\x1b" | "yiw" | "di(" | "da(" | "dis")
                | (Format::Code, "vipd" | "dip" | "yip") => input_len,
                // Complete reprojection compares the old and new text.
                (Format::Markdown, ":5,10j\n" | ":sort\n") => input_len + output_len,
                _ => 0,
            };
            // Code sort builds its verification buffer from one full-range slice.
            let range_limit = match (format, command) {
                (Format::Code, ":sort\n") => input_len,
                _ => 0,
            };
            let flat = work.formatted_compatibility_materialized_bytes;
            let ranges = work.formatted_full_range_copied_bytes;
            if flat > limit || ranges > range_limit {
                failures.push(format!(
                    "{format:?} {command:?} copied {flat}/{limit} flat bytes and {ranges}/{range_limit} full-range bytes"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
