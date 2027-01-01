use super::*;

#[test]
fn insert_delete_motions_keep_large_literal_snapshots_unmaterialized() {
    for format in [Format::PlainText, Format::Code] {
        let prefix = "unchanged line\n".repeat(2_000);
        let mut document = Document::from_bytes(
            format!("{prefix}word !!  ").into_bytes(),
            Encoding::Utf8,
            format,
        )
        .unwrap();
        let work = crate::document::WorkMeasurement::start();
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, prefix.len()));
        keys(&mut commands, &mut document, "A");
        assert_eq!(
            key(&mut commands, &mut document, Key::Ctrl('w')).status,
            CommandStatus::Complete
        );
        assert_eq!(
            document
                .projection()
                .text_tree()
                .slice(prefix.len()..document.projection().text_tree().byte_len())
                .unwrap(),
            "word "
        );
        keys(&mut commands, &mut document, "typed");
        assert_eq!(
            key(&mut commands, &mut document, Key::Ctrl('u')).status,
            CommandStatus::Complete
        );
        key(&mut commands, &mut document, Key::Escape);
        assert_eq!(
            document
                .projection()
                .text_tree()
                .slice(prefix.len()..document.projection().text_tree().byte_len())
                .unwrap(),
            "word "
        );
        work.assert_no_text_flattening();
        keys(&mut commands, &mut document, "u");
        assert_eq!(
            document.source_bytes(),
            format!("{prefix}word !!  ").into_bytes()
        );
    }
}

#[test]
fn insert_session_is_one_undo_unit_and_redo_restores_it() {
    let mut document = Document::new("world");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "i");
    commands
        .handle(&mut document, InputEvent::text("hé"))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "héworld");
    assert_eq!(commands.mode(), Mode::Normal);

    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "world");
    key(&mut commands, &mut document, Key::Ctrl('r'));
    assert_eq!(document.owned_text(), "héworld");
}

#[test]
fn typing_caret_follows_a_grapheme_joined_to_unchanged_suffix() {
    for (original, mode, input, expected, caret) in [
        ("\u{301}", 'i', "🇨🇦", "🇨🇦\u{301}", "🇨🇦\u{301}".len()),
        ("\u{301}tail", 'i', "e", "e\u{301}tail", "e\u{301}".len()),
        ("🇨🇦", 'i', "🇫", "🇫🇨🇦", "🇫🇨".len()),
        ("x🇨🇦", 'R', "🇫", "🇫🇨🇦", "🇫🇨".len()),
    ] {
        let mut document = Document::new(original);
        let mut commands = CommandInterpreter::new();
        key(&mut commands, &mut document, Key::Char(mode));
        commands
            .handle(&mut document, InputEvent::text(input))
            .unwrap();
        assert_eq!(document.owned_text(), expected);
        assert_eq!(commands.cursor(), caret, "{original:?} {mode} {input:?}");
        assert!(document.text_point(commands.cursor()).is_ok());
        key(&mut commands, &mut document, Key::Escape);
        keys(&mut commands, &mut document, "u");
        assert_eq!(document.owned_text(), original);
        key(&mut commands, &mut document, Key::Ctrl('r'));
        assert_eq!(document.owned_text(), expected);
        assert!(document.text_point(commands.cursor()).is_ok());
    }
}

#[test]
fn replace_mode_replaces_graphemes_without_splitting_them() {
    let mut document = Document::new("a\u{301}bc");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "R");
    commands
        .handle(&mut document, InputEvent::text("XY"))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "XYc");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "a\u{301}bc");
}

#[test]
fn replace_backspace_removes_text_appended_past_end_of_line() {
    let mut document = Document::new("a");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "R");
    commands
        .handle(&mut document, InputEvent::text("XYZ"))
        .unwrap();
    assert_eq!(document.owned_text(), "XYZ");

    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(document.owned_text(), "XY");
    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(document.owned_text(), "X");
    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(document.owned_text(), "a");
}

#[test]
fn replace_backspace_and_overwrite_remain_one_undo_unit() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "R");
    commands
        .handle(&mut document, InputEvent::text("XY"))
        .unwrap();
    key(&mut commands, &mut document, Key::Backspace);
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "Xbc");

    assert!(document.undo());
    assert_eq!(document.owned_text(), "abc");
    assert!(!document.undo());
}

#[test]
fn replace_restoration_is_invalidated_by_cursor_motion_and_delete() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "R");
    commands
        .handle(&mut document, InputEvent::text("X"))
        .unwrap();
    key(&mut commands, &mut document, Key::Left);
    key(&mut commands, &mut document, Key::Right);
    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(
        document.owned_text(),
        "Xbc",
        "outside the restoration frontier Backspace moves without deleting"
    );

    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "R");
    commands
        .handle(&mut document, InputEvent::text("X"))
        .unwrap();
    key(&mut commands, &mut document, Key::Delete);
    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(
        document.owned_text(),
        "Xc",
        "Delete ends the restore frontier; Backspace cannot undo or delete its prefix"
    );
}

#[test]
fn replace_newline_does_not_consume_text_and_ends_restore_frontier() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "R");
    commands
        .handle(&mut document, InputEvent::text("X"))
        .unwrap();
    key(&mut commands, &mut document, Key::Enter);
    assert_eq!(document.owned_text(), "X\nbc");
    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(document.owned_text(), "Xbc");
    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(
        document.owned_text(),
        "Xbc",
        "the pre-newline a is not restored or deleted"
    );
}

#[test]
fn insert_enter_continues_lists_and_empty_item_ends_list_in_one_undo_group() {
    for format in [Format::PlainText, Format::Markdown] {
        for source in ["- first", "3. first"] {
            let mut document =
                Document::from_bytes(source.as_bytes().to_vec(), Encoding::Utf8, format).unwrap();
            let mut commands = CommandInterpreter::new();
            keys(&mut commands, &mut document, "A");
            key(&mut commands, &mut document, Key::Enter);
            assert_eq!(
                document.owned_text(),
                if format == Format::Markdown {
                    "first\n"
                } else if source.starts_with('-') {
                    "- first\n- "
                } else {
                    "3. first\n4. "
                }
            );
            commands
                .handle(&mut document, InputEvent::text("second"))
                .unwrap();
            key(&mut commands, &mut document, Key::Enter);
            key(&mut commands, &mut document, Key::Enter);
            assert_eq!(
                document.owned_text(),
                if format == Format::Markdown {
                    "first\nsecond\n"
                } else if source.starts_with('-') {
                    "- first\n- second\n"
                } else {
                    "3. first\n4. second\n"
                }
            );
            key(&mut commands, &mut document, Key::Escape);
            keys(&mut commands, &mut document, "u");
            assert_eq!(document.source_bytes(), source.as_bytes());
            key(&mut commands, &mut document, Key::Ctrl('r'));
            assert!(document.owned_text().ends_with("second\n"));
        }
    }
}

#[test]
fn failed_latin1_replace_event_preserves_the_existing_restore_journal() {
    use crate::document::{Encoding, Format};

    let mut document =
        Document::from_bytes(b"ab".to_vec(), Encoding::Latin1, Format::PlainText).unwrap();
    let mut commands = CommandInterpreter::new();
    keys(&mut commands, &mut document, "R");
    commands
        .handle(&mut document, InputEvent::text("X"))
        .unwrap();
    assert_eq!(document.owned_text(), "Xb");

    let result = commands.handle(&mut document, InputEvent::text("😀"));
    assert!(matches!(
        result,
        Err(DocumentError::UnrepresentableCharacter {
            encoding: Encoding::Latin1,
            ..
        })
    ));
    assert_eq!(document.owned_text(), "Xb");
    assert_eq!(commands.cursor(), 1);

    key(&mut commands, &mut document, Key::Backspace);
    assert_eq!(
        document.owned_text(),
        "ab",
        "the successful entry remains restorable"
    );
}

#[test]
fn open_above_and_below_join_the_insert_to_its_undo_unit() {
    let mut document = Document::new("middle");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "Otop");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "top\nmiddle");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "middle");

    keys(&mut commands, &mut document, "obottom");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "middle\nbottom\n");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "middle");
}

#[test]
fn documented_jump_motions_round_trip_through_ctrl_o_and_ctrl_i() {
    for (text, start, command, target) in [
        ("a\nb\nc", 0, "G", 4),
        ("a\nb\nc", 4, "gg", 0),
        ("a\nb\nc\nd", 0, "50%", 2),
        ("(x)", 0, "%", 2),
        ("One. Two.", 0, ")", 5),
        ("One. Two.", 5, "(", 0),
        ("a\n\nb", 0, "}", 2),
        ("a\n\nb", 3, "{", 2),
    ] {
        let mut document = Document::new(text);
        let mut commands = CommandInterpreter::new();
        assert!(commands.set_cursor(&document, start));

        keys(&mut commands, &mut document, command);
        assert_eq!(commands.cursor(), target, "{command}");
        assert_eq!(commands.jumps, vec![start, target], "{command}");

        let older = key(&mut commands, &mut document, Key::Ctrl('o'));
        assert_eq!(older.status, CommandStatus::Complete, "{command}");
        assert_eq!(commands.cursor(), start, "{command}");
        let newer = key(&mut commands, &mut document, Key::Ctrl('i'));
        assert_eq!(newer.status, CommandStatus::Complete, "{command}");
        assert_eq!(commands.cursor(), target, "{command}");
    }
}

#[test]
fn gp_leaves_the_cursor_after_characterwise_inserted_text() {
    let mut document = Document::new("abc");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "yllgp");
    assert_eq!(document.owned_text(), "abac");
    assert_eq!(commands.cursor(), 3);
}

#[test]
fn insert_ctrl_w_and_ctrl_u_are_grapheme_safe_and_share_the_session_undo() {
    let mut document = Document::new("base");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "A one a\u{301}bc");
    key(&mut commands, &mut document, Key::Ctrl('w'));
    assert_eq!(document.owned_text(), "base one ");
    key(&mut commands, &mut document, Key::Ctrl('u'));
    assert_eq!(document.owned_text(), "base");
    keys(&mut commands, &mut document, "done");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "basedone");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "base");
}

#[test]
fn insert_ctrl_o_waits_for_one_complete_normal_command_and_splits_undo() {
    let mut document = Document::new("one two");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "i");
    key(&mut commands, &mut document, Key::Ctrl('o'));
    assert_eq!(commands.mode(), Mode::Normal);
    keys(&mut commands, &mut document, "d");
    assert_eq!(commands.mode(), Mode::Normal);
    keys(&mut commands, &mut document, "w");
    assert_eq!(commands.mode(), Mode::Insert);
    assert_eq!(document.owned_text(), "two");
    keys(&mut commands, &mut document, "new ");
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "new two");

    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "two");
    keys(&mut commands, &mut document, "u");
    assert_eq!(document.owned_text(), "one two");
}

#[test]
fn configured_hard_tab_is_ordinary_insert_and_replace_text_in_the_current_undo_unit() {
    let mut document = Document::new("ab");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            expandtab: false,
            softtabstop: 0,
            smarttab: false,
            ..Default::default()
        })
        .unwrap();
    key(&mut commands, &mut document, Key::Char('i'));
    key(&mut commands, &mut document, Key::Tab);
    commands
        .handle(&mut document, InputEvent::text("X"))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "\tXab");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "ab");
    assert!(!document.undo());

    let mut document = Document::new("ab");
    let mut commands = CommandInterpreter::new();
    commands
        .set_indentation_defaults(crate::document::IndentationOptions {
            expandtab: false,
            softtabstop: 0,
            smarttab: false,
            ..Default::default()
        })
        .unwrap();
    key(&mut commands, &mut document, Key::Char('R'));
    key(&mut commands, &mut document, Key::Tab);
    commands
        .handle(&mut document, InputEvent::text("X"))
        .unwrap();
    key(&mut commands, &mut document, Key::Escape);
    assert_eq!(document.owned_text(), "\tX");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "ab");
    assert!(!document.undo());
}

#[test]
fn accepted_insert_delete_at_eof_replays_at_the_destination() {
    let mut document = Document::new("abcd");
    let mut commands = CommandInterpreter::new();

    keys(&mut commands, &mut document, "$a");
    let deletion = key(&mut commands, &mut document, Key::Delete);
    assert!(!deletion.document_changed, "Delete is accepted at EOF");
    key(&mut commands, &mut document, Key::Escape);
    keys(&mut commands, &mut document, "0.");
    assert_eq!(document.owned_text(), "acd");
    assert!(document.undo());
    assert_eq!(document.owned_text(), "abcd");
    assert!(!document.undo(), "the EOF no-op created no history node");
}
