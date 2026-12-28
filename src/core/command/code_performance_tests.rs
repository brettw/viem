use super::*;
use crate::document::{Encoding, Format};

fn event(commands: &mut CommandInterpreter, document: &mut Document, event: InputEvent) {
    let previous = document.projection().clone();
    let output = commands.handle(document, event.clone()).unwrap();
    assert!(
        !matches!(output.status, CommandStatus::Error(_)),
        "{event:?}: {:?}",
        output.status
    );
    assert!(
        !previous.compatibility_text_is_materialized(),
        "{event:?} flattened its input snapshot"
    );
    assert!(
        !document.projection().compatibility_text_is_materialized(),
        "{event:?} flattened its result snapshot"
    );
}

#[test]
fn ordinary_code_edits_do_not_flatten_at_start_middle_or_end() {
    let bytes = b"first word\n  second word\nlast word\n".repeat(1_000);
    for at in [0, bytes.len() / 2, bytes.len() - 3] {
        let mut document =
            Document::from_bytes(bytes.clone(), Encoding::Utf8, Format::Code).unwrap();
        // A fresh revision has no compatibility flat string, even if opening
        // reused a contiguous decode buffer as an optimization.
        document.replace(0..0, " ").unwrap();
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, at));
        for input in [
            InputEvent::key('i'),
            InputEvent::text("x"),
            InputEvent::Key(Key::Backspace),
            InputEvent::Key(Key::Delete),
            InputEvent::Key(Key::Enter),
            InputEvent::Key(Key::Escape),
            InputEvent::key('x'),
            InputEvent::key('J'),
            InputEvent::key('o'),
            InputEvent::text("new"),
            InputEvent::Key(Key::Escape),
            InputEvent::key('O'),
            InputEvent::Key(Key::Escape),
            InputEvent::key('d'),
            InputEvent::key('d'),
            InputEvent::key('G'),
            InputEvent::key('g'),
            InputEvent::key('g'),
        ] {
            event(&mut commands, &mut document, input);
        }
    }
}

#[test]
fn joining_a_giant_code_line_only_reads_its_edges() {
    let text = format!("{}\n  tail\nnext", "x".repeat(2 * 1024 * 1024));
    let mut document =
        Document::from_bytes(text.into_bytes(), Encoding::Utf8, Format::Code).unwrap();
    document.replace(0..0, "a").unwrap();
    let mut commands = CommandInterpreter::new();
    event(&mut commands, &mut document, InputEvent::key('J'));
    assert_eq!(document.hard_line_snapshot().line_count(), 2);
    assert_eq!(
        document
            .hard_line_snapshot()
            .slice_utf8(2 * 1024 * 1024..2 * 1024 * 1024 + 6)
            .unwrap(),
        "x tail"
    );
}

#[test]
fn first_nonblank_keeps_the_whitespace_combining_grapheme_whole() {
    let document = Document::new(" \u{301} word");
    assert_eq!(
        first_nonblank_document(&document, &document.hard_line_snapshot(), 0),
        0
    );
}

#[test]
fn normal_cursor_floors_stale_byte_ordinals_without_flattening() {
    let mut text = "ae\u{301}🙂x\n".repeat(1024);
    let mut document =
        Document::from_bytes(text.as_bytes().to_vec(), Encoding::Utf8, Format::Code).unwrap();
    document.replace(0..0, "q").unwrap();
    text.insert(0, 'q');
    let lines = document.hard_line_snapshot();
    for offset in (0..64).chain([text.len(), text.len() + 1, usize::MAX]) {
        let expected = if offset >= text.len() {
            text.len() - 2 // final visible `x`, before the file terminator
        } else {
            normalize_normal_cursor_snapshot(&lines, text::floor_grapheme_boundary(&text, offset))
        };
        assert_eq!(
            normalize_normal_cursor_document(&document, &lines, offset),
            expected,
            "cursor byte {offset}",
        );
    }
    assert!(!document.projection().compatibility_text_is_materialized());
}

#[test]
fn normal_cursor_floor_matches_flat_grapheme_segmentation_without_flattening() {
    // Combining marks, ZWJ emoji, regional-indicator pairs and a literal CR
    // before a hard break all straddle the tree's chunk-local lookups.
    let text = "a\u{301}\u{302}b 👩\u{200d}👩\u{200d}👧 🇯🇵🇺🇸🇫\r\nx\n".repeat(512);
    let document =
        Document::from_bytes(text.as_bytes().to_vec(), Encoding::Utf8, Format::PlainText).unwrap();
    let lines = document.hard_line_snapshot();
    let logical = lines.text_length();
    let flat = document.projection().text_tree().slice(0..logical).unwrap();
    for offset in (0..200).chain(logical - 200..=logical + 1) {
        // EOF is its own boundary, but flat grapheme starts never include it.
        let floor = if offset >= logical {
            logical
        } else {
            text::floor_grapheme_boundary(&flat, offset)
        };
        assert_eq!(
            lines.floor_text_grapheme_boundary(offset),
            floor,
            "byte {offset}"
        );
        assert_eq!(
            normalize_normal_cursor(&lines, offset),
            normalize_normal_cursor_snapshot(&lines, floor),
            "byte {offset}",
        );
    }
    assert!(!document.projection().compatibility_text_is_materialized());
}

#[test]
fn line_helpers_match_flat_line_segmentation_across_leaf_edges() {
    use unicode_segmentation::UnicodeSegmentation;
    // Each line puts a multi-scalar cluster across a 4 KiB leaf edge; the
    // last ends in a literal CR that UAX #29 joins with the following LF.
    let lines_text = [
        format!("{}👩\u{200d}👧", "a".repeat(4092)),
        format!("{}  \u{3000}e\u{301} 🇯🇵🇺🇸 x \t", " ".repeat(4090)),
        format!("  y{}👩\u{200d}👩\u{200d}👦\r", "b".repeat(4093)),
        String::new(),
        " \t ".to_owned(),
        // Regional-indicator pairs straddle several leaf edges, so f/t must
        // keep the pairing parity from the line start.
        format!("a{}🇯z{}", "🇯🇵".repeat(1500), "🇺🇸".repeat(3)),
        // Clusters longer than a leaf: combining marks, then emoji ZWJ and
        // Indic conjunct chains whose marks reach back across leaf edges, each
        // with a variant whose rule does not join.
        format!("a{}b \u{301}c", "\u{301}".repeat(5000)),
        format!(
            "🙂{}x",
            format!("{}\u{200d}🙂", "\u{301}".repeat(1500)).repeat(3)
        ),
        format!(
            ".{}\u{200d}🙂{}\u{200d}🙂",
            "\u{301}".repeat(2500),
            "\u{301}".repeat(2500)
        ),
        format!(
            "क{}y",
            format!("{}\u{94d}क", "\u{301}".repeat(1500)).repeat(3)
        ),
        format!("क{}क", "\u{301}".repeat(5000)),
    ];
    let text = lines_text.join("\n");
    let document =
        Document::from_bytes(text.as_bytes().to_vec(), Encoding::Utf8, Format::PlainText).unwrap();
    let lines = document.hard_line_snapshot();
    let mut start = 0;
    for line in &lines_text {
        let starts: Vec<_> = line
            .grapheme_indices(true)
            .map(|(at, g)| (start + at, g))
            .collect();
        let blank = |grapheme: &str| grapheme.chars().all(char::is_whitespace);
        assert_eq!(
            first_non_blank(&lines, start),
            starts
                .iter()
                .find(|(_, g)| !blank(g))
                .map_or(start, |(at, _)| *at)
        );
        assert_eq!(
            last_non_blank(&lines, start),
            starts
                .iter()
                .rev()
                .find(|(_, g)| !blank(g))
                .map_or(start, |(at, _)| *at)
        );
        assert_eq!(
            last_grapheme_on_line(&lines, start),
            starts.last().map_or(start, |(at, _)| *at)
        );
        for (column, (at, _)) in starts.iter().enumerate() {
            assert_eq!(grapheme_column(&lines, *at), column, "{start}+{column}");
            assert_eq!(position_at_column(&lines, start, column), *at);
            // f/F/t/T over the flat line's graphemes, at the line's ends, near
            // leaf edges and at sampled positions, for each distinct needle.
            let near_leaf_edge = (at.saturating_sub(8)) / 4096 != (at + 16) / 4096;
            if column % 211 != 0 && column > 2 && column + 3 < starts.len() && !near_leaf_edge {
                continue;
            }
            let mut needles: Vec<&str> = starts.iter().map(|(_, g)| *g).collect();
            needles.sort_unstable();
            needles.dedup();
            for needle in &needles {
                for (forward, till, count) in [
                    (true, false, 1),
                    (true, true, 1),
                    (true, false, 2),
                    (false, false, 1),
                    (false, true, 1),
                    (false, false, 2),
                ] {
                    let matches = |(_, g): &&(usize, &str)| g == needle;
                    let found = if forward {
                        starts[column + 1..].iter().filter(matches).nth(count - 1)
                    } else {
                        starts[..column].iter().rev().filter(matches).nth(count - 1)
                    };
                    let expected = found.and_then(|(found, _)| {
                        let index = starts.iter().position(|(at, _)| at == found)?;
                        match (till, forward) {
                            (false, _) => Some(*found),
                            (true, true) => starts.get(index.checked_sub(1)?).map(|item| item.0),
                            (true, false) => starts.get(index + 1).map(|item| item.0),
                        }
                    });
                    assert_eq!(
                        text::find_character(&lines, *at, needle, forward, till, count),
                        expected,
                        "{at} {needle:?} {forward} {till} {count}"
                    );
                }
            }
        }
        assert_eq!(
            position_at_column(&lines, start, starts.len() + 3),
            starts.last().map_or(start, |(at, _)| *at)
        );
        start += line.len() + 1;
    }
    // Whole-text advancement follows the flat segmentation, so CR LF is one
    // step and clusters straddling leaves are never split.
    let flat: Vec<_> = text.grapheme_indices(true).map(|(at, _)| at).collect();
    for (index, at) in flat.iter().enumerate() {
        let next = flat.get(index + 1).copied().unwrap_or(text.len());
        if index % 257 == 0 || next - at > 1 {
            assert_eq!(advance_graphemes(&lines, *at, 1), next, "{at}");
            let far = flat.get(index + 7).copied().unwrap_or(text.len());
            assert_eq!(advance_graphemes(&lines, *at, 7), far, "{at} + 7");
        }
    }
    assert!(!document.projection().compatibility_text_is_materialized());
}

#[test]
fn line_scans_segment_a_cluster_spanning_many_leaves_once() {
    // Segmentation restarted at the cluster's start for every leaf would
    // segment it again per leaf, quadratically in its length.
    let lines_text = [
        format!("a{}", "\u{301}".repeat(32768)),
        format!(
            "🙂{}",
            format!("{}\u{200d}🙂", "\u{301}".repeat(8192)).repeat(4)
        ),
        format!(
            "क{}",
            format!("{}\u{94d}क", "\u{301}".repeat(8192)).repeat(4)
        ),
    ];
    for cluster in &lines_text {
        // A sentinel after the cluster gives backward searches a cursor
        // whose search range is the whole cluster.
        let line = format!("{cluster}w");
        let sentinel = cluster.len();
        let text = format!("{line}\nb");
        let document =
            Document::from_bytes(text.into_bytes(), Encoding::Utf8, Format::Code).unwrap();
        let lines = document.hard_line_snapshot();
        let (length, end) = (line.len(), lines.text_length());
        let measure = |operation: &dyn Fn()| {
            let ((), work) = crate::document::measure_document_work(operation);
            assert_eq!(work.formatted_compatibility_materialized_bytes, 0);
            (
                work.command_grapheme_scan_bytes,
                work.grapheme_context_bytes,
            )
        };
        let linear = |name: &str, (scanned, context): (usize, usize)| {
            assert!(
                scanned >= cluster.len(),
                "{name}: scanned only {scanned} of {}",
                cluster.len()
            );
            assert!(
                scanned <= 2 * length,
                "{name}: scanned {scanned} > 2 × {length}"
            );
            assert!(
                context <= 4 * length,
                "{name}: context {context} > 4 × {length}"
            );
        };
        for till in [false, true] {
            linear(
                "f",
                measure(&|| assert_eq!(text::find_character(&lines, 0, "z", true, till, 1), None)),
            );
            linear(
                "F",
                measure(&|| {
                    assert_eq!(
                        text::find_character(&lines, sentinel, "z", false, till, 1),
                        None
                    )
                }),
            );
        }
        linear(
            "column",
            measure(&|| assert_eq!(grapheme_column(&lines, sentinel), 1)),
        );
        linear(
            "advance",
            measure(&|| assert_eq!(advance_graphemes(&lines, 0, 9), end)),
        );
        // `j` from the first column and `^` never segment the long cluster.
        assert_eq!(
            measure(&|| {
                assert_eq!(grapheme_column(&lines, 0), 0);
                assert_eq!(position_at_column(&lines, length + 1, 0), length + 1);
                assert_eq!(position_at_column(&lines, 0, 0), 0);
                assert_eq!(first_non_blank(&lines, 0), 0);
            }),
            (0, 0)
        );
    }
}

#[test]
fn delete_to_line_end_removes_a_joined_emoji_split_across_leaves() {
    let text = format!("{}👩\u{200d}👧\nnext\n", "a".repeat(4092));
    let mut document =
        Document::from_bytes(text.into_bytes(), Encoding::Utf8, Format::Code).unwrap();
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 0));
    event(&mut commands, &mut document, InputEvent::key('D'));
    assert_eq!(document.source_bytes(), b"\nnext\n");
}

#[test]
fn ex_join_and_delete_keep_code_snapshots_unflattened() {
    let mut document = Document::from_bytes(
        b"one\n  two\nthree\n".repeat(3000),
        Encoding::Utf8,
        Format::Code,
    )
    .unwrap();
    document.replace(0..0, "x").unwrap();
    for command in [":1join", ":2delete"] {
        let previous = document.projection().clone();
        ex_execute::execute_ex(
            &mut document,
            &mut ex_execute::ExExecutionState::default(),
            &ex_execute::ExExecutionContext::default(),
            &ex::parse_ex(command).unwrap(),
            &(),
        )
        .unwrap();
        assert!(
            !previous.compatibility_text_is_materialized(),
            "{command} flattened input"
        );
        assert!(
            !document.projection().compatibility_text_is_materialized(),
            "{command} flattened result"
        );
    }
}

#[test]
fn sentence_and_pair_commands_counts_registers_and_repeat_keep_snapshots_unflattened() {
    for command in [")", "2)", "(", "%", "y%", "d%", "d)", "2d)", "c%"] {
        let prefix = "unrelated line\n".repeat(1_000);
        let text = format!(
            "{prefix}(one [two]). Next. Last.\n{}",
            "unrelated line\n".repeat(1_000)
        );
        let mut document =
            Document::from_bytes(text.into_bytes(), Encoding::Utf8, Format::Code).unwrap();
        document.replace(0..0, "X").unwrap();
        let original = document.source_bytes();
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, prefix.len() + 1));
        for character in command.chars() {
            event(&mut commands, &mut document, InputEvent::key(character));
        }
        if command == "c%" {
            event(
                &mut commands,
                &mut document,
                InputEvent::text("replacement"),
            );
            event(&mut commands, &mut document, InputEvent::Key(Key::Escape));
        }
        if document.source_bytes() != original {
            let changed = document.source_bytes();
            event(&mut commands, &mut document, InputEvent::key('u'));
            assert_eq!(document.source_bytes(), original);
            event(
                &mut commands,
                &mut document,
                InputEvent::Key(Key::Ctrl('r')),
            );
            assert_eq!(document.source_bytes(), changed);
            event(&mut commands, &mut document, InputEvent::key('.'));
        }
    }
}

#[test]
fn local_case_commands_keep_snapshots_unflattened_and_restore_exact_source() {
    for command in ["~", "3~", "gUl", "gU)", "guu", "g~~"] {
        let prefix = "unrelated line\n".repeat(1_000);
        let mut document = Document::from_bytes(
            format!(
                "{prefix}aßİe\u{301}. Next sentence.\n{}",
                "unrelated line\n".repeat(1_000)
            )
            .into_bytes(),
            Encoding::Utf8,
            Format::Code,
        )
        .unwrap();
        document.replace(0..0, "X").unwrap();
        let original = document.source_bytes();
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, prefix.len() + 1));
        for character in command.chars() {
            event(&mut commands, &mut document, InputEvent::key(character));
        }
        assert_ne!(document.source_bytes(), original, "{command}");
        let changed = document.source_bytes();
        event(&mut commands, &mut document, InputEvent::key('u'));
        assert_eq!(document.source_bytes(), original);
        event(
            &mut commands,
            &mut document,
            InputEvent::Key(Key::Ctrl('r')),
        );
        assert_eq!(document.source_bytes(), changed);
    }
}

#[test]
fn visual_put_that_joins_a_combining_mark_keeps_the_last_inserted_grapheme() {
    // The put text starts with a combining mark that joins the character
    // before the selection, so the inserted bytes end inside the new text's
    // final scalar once mapped back to the joined grapheme's start.
    let source = "\u{301}é\nax";
    let mut document =
        Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, Format::Code).unwrap();
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 0));
    for key in "y$j0lvp".chars() {
        event(&mut commands, &mut document, InputEvent::key(key));
    }
    let line = source.find('\n').unwrap() + 1;
    assert_eq!(document.source_bytes(), "\u{301}é\na\u{301}é".as_bytes());
    assert_eq!(commands.cursor(), line + "a\u{301}".len());
    for key in "gvy".chars() {
        event(&mut commands, &mut document, InputEvent::key(key));
    }
    assert_eq!(commands.register('"').unwrap().text, "a\u{301}é");
    event(&mut commands, &mut document, InputEvent::key('u'));
    assert_eq!(document.source_bytes(), source.as_bytes());
}

#[test]
fn long_unsuccessful_line_scans_stay_linear_over_regional_indicators() {
    // Each regional-indicator boundary depends on the whole run before it, so
    // resolving boundaries one lookup at a time would rescan the run.
    let context_bytes = |indicators: usize| {
        let text = "🇯".repeat(indicators);
        let document =
            Document::from_bytes(text.into_bytes(), Encoding::Utf8, Format::Code).unwrap();
        let lines = document.hard_line_snapshot();
        let end = lines.text_length();
        let last = lines.previous_text_grapheme_boundary(end).unwrap();
        let ((), work) = crate::document::measure_document_work(|| {
            for till in [false, true] {
                assert_eq!(text::find_character(&lines, 0, "z", true, till, 1), None);
                assert_eq!(
                    text::find_character(&lines, last, "z", false, till, 1),
                    None
                );
            }
            assert_eq!(grapheme_column(&lines, last), indicators / 2 - 1);
            assert_eq!(position_at_column(&lines, 0, indicators), last);
            assert_eq!(first_non_blank(&lines, last), 0);
        });
        assert_eq!(work.formatted_compatibility_materialized_bytes, 0);
        (end, work.grapheme_context_bytes)
    };
    for indicators in [4096, 16384] {
        let (length, context) = context_bytes(indicators);
        assert!(
            context <= 4 * length,
            "{indicators}: {context} > 4 × {length}"
        );
    }
}
