use super::*;

#[test]
fn search_commands_keep_large_projection_text_unmaterialized() {
    let mut document = Document::new(format!("needle {}needle!", "row\n".repeat(20_000)));
    let work = crate::document::WorkMeasurement::start();
    document.delete(80_013..80_014).unwrap();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "/needle");
    assert_eq!(
        key(&mut commands, &mut document, Key::Enter).status,
        CommandStatus::Complete
    );
    assert_eq!(commands.cursor(), 80_007);
    keys(&mut commands, &mut document, "#");
    assert_eq!(commands.cursor(), 0);
    keys(&mut commands, &mut document, "n");
    assert_eq!(commands.cursor(), 80_007);
    work.assert_no_text_flattening();
}

#[test]
fn bounded_search_keyword_preserves_unicode_and_rejects_oversized_words() {
    let text = format!("{} αa\u{301}_é𐐀 😀 xyz", " ".repeat(20_000));
    let mut document = Document::new(format!("{text}!"));
    let work = crate::document::WorkMeasurement::start();
    document.delete(text.len()..text.len() + 1).unwrap();
    for (offset, _) in text.grapheme_indices(true).skip(19_999) {
        let expected =
            search_commands::keyword_range(&text, offset).map(|range| text[range].to_string());
        assert_eq!(search_keyword(&document, offset).unwrap(), expected);
    }
    work.assert_no_text_flattening();
    let mut oversized = Document::new(format!("{}!", "a".repeat(100_000)));
    let work = crate::document::WorkMeasurement::start();
    oversized.delete(100_000..100_001).unwrap();
    for offset in [0, 50_000, 99_999] {
        assert!(matches!(
            search_keyword(&oversized, offset),
            Err(search_regex::RegexError::RegexResourceLimit(
                "pattern length"
            ))
        ));
    }
    work.assert_no_text_flattening();
    for (base, oversized_word) in [("a", true), ("😀", false)] {
        let text = format!("{base}{}b", "\u{301}".repeat(30_000));
        let document = Document::new(text.clone());
        let result = search_keyword(&document, text.len() - 1);
        if oversized_word {
            assert!(matches!(
                result,
                Err(search_regex::RegexError::RegexResourceLimit(
                    "pattern length"
                ))
            ));
        } else {
            assert_eq!(result.unwrap().as_deref(), Some("b"));
        }
    }
}

#[test]
fn invalid_operator_search_regex_changes_no_edit_state() {
    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();
    commands.registers.delete(
        None,
        RegisterValue::characterwise("seed"),
        DeletionClass::Small,
    );
    let revision = document.revision();

    keys(&mut commands, &mut document, "d/[");
    let invalid = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(invalid.status, CommandStatus::Error(_)));
    assert_eq!(commands.mode(), Mode::Normal);
    assert_eq!(document.owned_text(), "one two");
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.register('-').unwrap().text, "seed");
    assert!(commands.register('1').is_none());
    assert!(commands.last_search.is_none());
    assert!(commands.jumps.is_empty());
    assert!(!document.undo());
}

#[test]
fn counted_operator_search_is_exclusive_repeatable_and_one_undo_unit() {
    let original = "cat xx cat yy cat";
    let mut document = Document::new(original);
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "d2/cat");
    let output = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "cat");
    assert_eq!(commands.register('1').unwrap().text, "cat xx cat yy ");
    assert_eq!(commands.register('-').unwrap().text, "cat xx cat yy ");
    assert_eq!(
        commands.last_search,
        Some((SearchDirection::Forward, "cat".to_owned()))
    );
    assert_eq!(commands.search_history, vec!["cat"]);
    assert_eq!(commands.jumps, vec![0, 0]);
    assert!(document.undo());
    assert_eq!(document.owned_text(), original);
    assert!(!document.undo());

    keys(&mut commands, &mut document, ".");
    assert_eq!(document.owned_text(), "cat");
    assert!(document.undo(), "dot replay is a separate undo unit");
    assert_eq!(document.owned_text(), original);
}

#[test]
fn operator_search_change_and_insert_share_one_undo_unit() {
    let original = "cat x cat";
    let mut document = Document::new(original);
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "c/cat");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(commands.mode(), Mode::Insert);
    keys(&mut commands, &mut document, "X");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "Xcat");
    assert!(document.undo());
    assert_eq!(document.owned_text(), original);
    assert!(!document.undo(), "change plus insertion is one undo unit");
}

#[test]
fn operator_repeat_search_honors_direction_and_counts() {
    let mut document = Document::new("cat xx cat yy cat");
    let mut commands = CommandInterpreter::new();
    commands.last_search = Some((SearchDirection::Forward, "cat".to_owned()));

    keys(&mut commands, &mut document, "d2n");
    assert_eq!(document.owned_text(), "cat");
    assert_eq!(commands.register('1').unwrap().text, "cat xx cat yy ");

    let mut document = Document::new("cat xx cat yy cat");
    let mut commands = CommandInterpreter::new();
    commands.last_search = Some((SearchDirection::Forward, "cat".to_owned()));
    assert!(commands.set_cursor(&document, 14));
    keys(&mut commands, &mut document, "dN");
    assert_eq!(document.owned_text(), "cat xx cat");
    assert_eq!(commands.register('1').unwrap().text, "cat yy ");
    assert_eq!(commands.jumps, vec![7, 7]);
}

#[test]
fn operator_star_searches_support_whole_word_and_substring_variants() {
    for (command, original, expected, captured) in [
        ("d*", "cat xx cat yy", "cat yy", "cat xx "),
        ("dg*", "cat scatter cat", "catter cat", "cat s"),
    ] {
        let mut document = Document::new(original);
        let mut commands = CommandInterpreter::new();
        keys(&mut commands, &mut document, command);
        assert_eq!(document.owned_text(), expected, "{command}");
        assert_eq!(commands.register('1').unwrap().text, captured, "{command}");
        assert_eq!(commands.register('-').unwrap().text, captured, "{command}");
        assert_eq!(commands.jumps, vec![0, 0], "{command}");
    }

    for command in ["d#", "dg#"] {
        let mut document = Document::new("cat scatter cat");
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, 12));
        keys(&mut commands, &mut document, command);
        assert_ne!(document.owned_text(), "cat scatter cat", "{command}");
        assert!(commands.register('1').is_some(), "{command}");
        assert!(commands.register('-').is_some(), "{command}");
        assert_eq!(commands.jumps.len(), 2, "{command}");
    }
}

#[test]
fn forward_search_to_column_zero_uses_vim_exclusive_motion_rules() {
    let original = "  aaa\nbbb\n  ccc";
    let mut document = Document::new(original);
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 2));
    keys(&mut commands, &mut document, "d/  ccc");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "  ccc");
    assert_eq!(commands.register('1').unwrap().text, "  aaa\nbbb\n");
    assert_eq!(commands.register('1').unwrap().kind, RegisterKind::Linewise);

    let mut document = Document::new(original);
    let mut commands = CommandInterpreter::new();
    assert!(commands.set_cursor(&document, 3));
    keys(&mut commands, &mut document, "d/  ccc");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "  a\n  ccc");
    assert_eq!(commands.register('1').unwrap().text, "aa\nbbb");
    assert_eq!(
        commands.register('1').unwrap().kind,
        RegisterKind::Characterwise
    );
}

#[test]
fn operator_search_never_splits_extended_graphemes() {
    let mut document = Document::new("a\u{301}😀 xx a\u{301}😀");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "d/😀");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "😀 xx a\u{301}😀");
    assert_eq!(commands.register('1').unwrap().text, "a\u{301}");
    assert!(is_grapheme_boundary(
        &document.owned_text(),
        commands.cursor()
    ));
}

#[test]
fn operator_search_reverse_projects_through_markdown() {
    use crate::document::{Encoding, Format};

    let mut document = Document::from_bytes(
        b"**bold** cat cat".to_vec(),
        Encoding::Utf8,
        Format::Markdown,
    )
    .unwrap();
    let mut commands = CommandInterpreter::new();
    assert_eq!(document.owned_text(), "bold cat cat");
    assert!(commands.set_cursor(&document, 5));

    keys(&mut commands, &mut document, "d/cat");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "bold cat");
    assert_eq!(document.source_bytes(), b"**bold** cat".to_vec());
    assert_eq!(commands.register('1').unwrap().text, "cat ");
    assert!(document.undo());
    assert_eq!(document.source_bytes(), b"**bold** cat cat".to_vec());
}

#[test]
fn latin1_operator_search_failure_restores_command_and_document_state() {
    use crate::document::{Encoding, Format};

    let mut document =
        Document::from_bytes(vec![0xff, b' ', b'x'], Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    let revision = document.revision();
    let source = document.source_bytes();

    keys(&mut commands, &mut document, "gU/x");
    let result = commands.handle(&mut document, InputEvent::Key(Key::Enter));
    assert!(matches!(
        result,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.owned_text(), "ÿ x");
    assert_eq!(document.source_bytes(), source);
    assert_eq!(document.revision(), revision);
    assert_eq!(commands.mode(), Mode::CommandLine);
    assert_eq!(commands.command_line(), Some("x"));
    assert!(commands.last_search.is_none());
    assert!(commands.search_history.is_empty());
    assert!(commands.jumps.is_empty());
    assert!(!document.undo());

    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(commands.mode(), Mode::Normal);
}

#[test]
fn forward_backward_and_repeat_search_wrap() {
    let mut document = Document::new("foo bar foo baz");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "/foo");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(commands.cursor(), 8);
    keys(&mut commands, &mut document, "N");
    assert_eq!(commands.cursor(), 0);
    keys(&mut commands, &mut document, "n");
    assert_eq!(commands.cursor(), 8);

    keys(&mut commands, &mut document, "?bar");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(commands.cursor(), 4);
}

#[test]
fn invalid_search_is_non_destructive() {
    let mut document = Document::new("unchanged");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "/[");
    let output = key(&mut commands, &mut document, Key::Enter);

    assert!(matches!(output.status, CommandStatus::Error(_)));
    assert_eq!(document.owned_text(), "unchanged");
    assert_eq!(commands.mode(), Mode::Normal);
}

#[test]
fn character_find_till_repeat_and_reverse_are_grapheme_safe() {
    let mut document = Document::new("aβcβd");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "fβ");
    assert_eq!(commands.cursor(), 1);
    keys(&mut commands, &mut document, ";");
    assert_eq!(commands.cursor(), 4);
    keys(&mut commands, &mut document, ",");
    assert_eq!(commands.cursor(), 1);

    keys(&mut commands, &mut document, "0dtβ");
    assert_eq!(document.owned_text(), "βcβd");
    assert!(is_grapheme_boundary(
        &document.owned_text(),
        commands.cursor()
    ));
}

#[test]
fn search_jump_variants_record_one_origin_and_failures_record_nothing() {
    let fixtures = [
        ("*", 0, 12, None),
        ("#", 12, 0, None),
        ("g*", 0, 5, None),
        ("g#", 12, 5, None),
        (
            "n",
            0,
            5,
            Some((SearchDirection::Forward, "cat".to_owned())),
        ),
        (
            "N",
            12,
            5,
            Some((SearchDirection::Forward, "cat".to_owned())),
        ),
    ];
    for (command, start, target, last_search) in fixtures {
        let mut document = Document::new("cat scatter cat");
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, start));
        commands.last_search = last_search;

        keys(&mut commands, &mut document, command);
        assert_eq!(commands.cursor(), target, "{command}");
        assert_eq!(commands.jumps, vec![start, target], "{command}");
    }

    for (leader, start, target) in [('/', 0, 5), ('?', 12, 5)] {
        let mut document = Document::new("cat scatter cat");
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, start));
        key(&mut commands, &mut document, Key::Char(leader));
        commands
            .handle(&mut document, InputEvent::text("cat"))
            .unwrap();
        key(&mut commands, &mut document, Key::Enter);
        assert_eq!(commands.cursor(), target, "{leader}");
        assert_eq!(commands.jumps, vec![start, target], "{leader}");
    }

    let mut document = Document::new("one line");
    let mut commands = CommandInterpreter::new();
    for command in ["G", "gg", "%", "`z"] {
        let output = keys(&mut commands, &mut document, command);
        assert!(
            !output.cursor_moved,
            "failed or no-op jump {command} unexpectedly moved"
        );
        assert!(commands.jumps.is_empty(), "{command}");
    }
    keys(&mut commands, &mut document, "/missing");
    let missing = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(missing.status, CommandStatus::SearchNotFound);
    assert!(commands.jumps.is_empty());
}

#[test]
fn star_search_observes_whole_word_while_gstar_allows_substrings() {
    let mut document = Document::new("cat scatter cat");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "*");
    assert_eq!(commands.cursor(), 12);
    keys(&mut commands, &mut document, "0g*");
    assert_eq!(commands.cursor(), 5);
    assert!(commands.set_cursor(&document, 12));
    keys(&mut commands, &mut document, "g#");
    assert_eq!(commands.cursor(), 5);
}

#[test]
fn search_and_ex_command_lines_keep_independent_histories() {
    let mut document = Document::new("one two one");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "/one");
    key(&mut commands, &mut document, Key::Enter);
    keys(&mut commands, &mut document, ":set wrap");
    key(&mut commands, &mut document, Key::Enter);

    keys(&mut commands, &mut document, "/");
    key(&mut commands, &mut document, Key::Up);
    assert_eq!(commands.command_line(), Some("one"));
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, ":");
    key(&mut commands, &mut document, Key::Up);
    assert_eq!(commands.command_line(), Some("set wrap"));
}

#[test]
fn search_rejects_vim_only_atoms_in_both_directions() {
    for pattern in [r"one\+", r"\(one\)", r"one\zs"] {
        for command in ['/', '?'] {
            let mut document = Document::new("one one");
            let mut commands = CommandInterpreter::new();
            key(&mut commands, &mut document, Key::Char(command));
            commands
                .handle(&mut document, InputEvent::Text(pattern.to_owned()))
                .unwrap();
            let output = key(&mut commands, &mut document, Key::Enter);
            assert!(
                matches!(output.status, CommandStatus::Error(ref error) if error.contains("UnsupportedRegexAtom")),
                "{command}{pattern} returned {:?}",
                output.status
            );
            assert_eq!(commands.cursor(), 0);
            assert!(commands.last_search.is_none());
            assert_eq!(document.owned_text(), "one one");
        }
    }
}

#[test]
fn visual_search_and_g_search_retain_the_directed_selection() {
    let mut document = Document::new("one two one");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vl/one");
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    assert_eq!(commands.visual_anchor(), Some(0));
    assert_eq!(commands.cursor(), 8);

    keys(&mut commands, &mut document, "g#");
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    assert_eq!(commands.visual_anchor(), Some(0));
    assert_eq!(commands.cursor(), 0);

    keys(&mut commands, &mut document, "/");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    assert_eq!(commands.visual_anchor(), Some(0));
}

#[test]
fn standalone_search_counts_cover_direction_wrap_visual_and_maximum_count() {
    let mut document = Document::new("a x a x a");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "2/a");
    let output = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(commands.cursor(), 8);

    keys(&mut commands, &mut document, "2?a");
    let output = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(commands.cursor(), 0);

    keys(&mut commands, &mut document, "3/a");
    let output = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(commands.cursor(), 0, "the third match wraps to the origin");

    keys(&mut commands, &mut document, "v2/a");
    let output = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(commands.mode(), Mode::VisualCharacter);
    assert_eq!(commands.visual_anchor(), Some(0));
    assert_eq!(commands.cursor(), 8);

    let mut document = Document::new("a a");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, &format!("{}/a", usize::MAX));
    let output = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(output.status, CommandStatus::Complete);
    assert_eq!(commands.cursor(), 2);
}

#[test]
fn till_repetition_counts_reverse_operator_and_visual_follow_vim() {
    let mut document = Document::new("abacadaba");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "ta");
    assert_eq!(commands.cursor(), 1);
    keys(&mut commands, &mut document, ";");
    assert_eq!(commands.cursor(), 3);
    keys(&mut commands, &mut document, ";");
    assert_eq!(commands.cursor(), 5);
    keys(&mut commands, &mut document, ",");
    assert_eq!(commands.cursor(), 3);

    assert!(commands.set_cursor(&document, 0));
    keys(&mut commands, &mut document, "ta2;");
    assert_eq!(
        commands.cursor(),
        3,
        "the adjacent match is part of the count"
    );
    assert!(commands.set_cursor(&document, 0));
    keys(&mut commands, &mut document, "ta3;");
    assert_eq!(commands.cursor(), 5);

    let mut document = Document::new("abacadaba");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "tad;");
    assert_eq!(document.owned_text(), "aadaba");
    assert_eq!(commands.register('-').unwrap().text, "bac");

    let mut document = Document::new("abacadaba");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "vta;d");
    assert_eq!(document.owned_text(), "adaba");
}

#[test]
fn failed_new_find_replaces_the_repeat_target_in_normal_and_operator_forms() {
    let mut document = Document::new("abacadaba");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "fa");
    assert_eq!(commands.cursor(), 2);
    let failed = keys(&mut commands, &mut document, "fz");
    assert_eq!(failed.status, CommandStatus::SearchNotFound);
    let repeated = keys(&mut commands, &mut document, ";");
    assert_eq!(repeated.status, CommandStatus::SearchNotFound);
    assert_eq!(commands.cursor(), 2);

    assert!(commands.set_cursor(&document, 0));
    let failed = keys(&mut commands, &mut document, "dfz");
    assert_eq!(failed.status, CommandStatus::SearchNotFound);
    assert_eq!(document.owned_text(), "abacadaba");
    let repeated = keys(&mut commands, &mut document, ";");
    assert_eq!(repeated.status, CommandStatus::SearchNotFound);
    assert_eq!(commands.cursor(), 0);
}

#[test]
fn successful_ex_substitute_publishes_search_state_after_commit_only() {
    let mut document = Document::new("foo foo foo foo");
    let mut commands = CommandInterpreter::new();
    commands.last_search = Some((SearchDirection::Backward, "older".into()));

    keys(&mut commands, &mut document, ":s/foo/X/");
    let substituted = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(substituted.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "X foo foo foo");
    assert_eq!(
        commands.last_search,
        Some((SearchDirection::Backward, "foo".into()))
    );

    keys(&mut commands, &mut document, ":~");
    let repeated = key(&mut commands, &mut document, Key::Enter);
    assert_eq!(repeated.status, CommandStatus::Complete);
    assert_eq!(document.owned_text(), "X X foo foo");

    assert!(commands.set_cursor(&document, 0));
    keys(&mut commands, &mut document, "n");
    assert_eq!(
        commands.cursor(),
        document.owned_text().rfind("foo").unwrap()
    );
    keys(&mut commands, &mut document, "N");
    assert_eq!(
        commands.cursor(),
        document.owned_text().find("foo").unwrap()
    );

    let saved_search = commands.last_search.clone();
    keys(&mut commands, &mut document, ":s/missing/nope/");
    let failed = key(&mut commands, &mut document, Key::Enter);
    assert!(matches!(failed.status, CommandStatus::ExError(_)));
    assert_eq!(commands.last_search, saved_search);
}
